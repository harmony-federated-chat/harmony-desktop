// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The listener's thread: the seats' data devices, and the drag that is over the window.
//!
//! A `text/uri-list` is read as soon as the drag enters, because only its content tells whether
//! it holds files; the drag is accepted after that. A portal key is read after the drop: it holds
//! files for certain, and asking for them with it may end the transfer.

use std::io::{ErrorKind, PipeReader, Read};
use std::mem;
use std::os::fd::AsFd;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child,
};

use crate::offer::{self, Kind};
use crate::{Dropped, Event};

/// The clipboard's data device must exist before ours. Some compositors (Mutter, Weston) tell
/// only the newest of a client about a drag, and in KWin the last one asked decides whether the
/// drop is taken. The clipboard starts together with this thread and needs two round trips.
const BIND_AFTER: Duration = Duration::from_millis(500);
/// At most one position per this long: each one makes the app look where the pointer is.
const MOTION_EVERY: Duration = Duration::from_millis(40);
/// A source that has not sent its data by then never will.
const READ_FOR: Duration = Duration::from_secs(5);
/// More than any list of files that can be attached.
const READ_MAX: usize = 1024 * 1024;

/// Listens until `woken` is closed or the compositor is gone.
pub fn run(
    connection: Connection,
    surface: usize,
    sandboxed: bool,
    woken: &PipeReader,
    send: impl FnMut(Event) + Send + 'static,
) {
    let mut queue = connection.new_event_queue::<State>();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    let mut state = State {
        surface,
        sandboxed,
        handle,
        manager: None,
        seats: vec![],
        bind_at: Some(Instant::now() + BIND_AFTER),
        drag: None,
        moved: false,
        last_over: None,
        send: Box::new(send),
    };
    if serve(&connection, &mut queue, &mut state, woken).is_ok() {
        state.release();
        let _ = connection.flush();
    } else {
        // The compositor is gone and winit is about to close the connection, perhaps right now.
        // Letting go of our objects would use it, so they are left to the end of the process.
        if state.drag.as_ref().is_some_and(|d| d.accepted) {
            (state.send)(Event::Left);
        }
        mem::forget((state, queue, connection));
    }
}

fn serve(
    connection: &Connection,
    queue: &mut EventQueue<State>,
    state: &mut State,
    woken: &PipeReader,
) -> Result<(), WaylandError> {
    let gone = || WaylandError::Io(ErrorKind::BrokenPipe.into());
    loop {
        if queue.dispatch_pending(state).is_err() {
            return Err(gone());
        }
        let wait = state.work(Instant::now());
        would_block_is_fine(connection.flush())?;
        // `None`: another event came in meanwhile.
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let (display, wake, data) = {
            let from = guard.connection_fd();
            let mut fds = vec![
                PollFd::from_borrowed_fd(from, PollFlags::IN),
                PollFd::new(woken, PollFlags::IN),
            ];
            if let Some(reading) = state.reading() {
                fds.push(PollFd::new(&reading.pipe, PollFlags::IN));
            }
            let timeout = wait.and_then(|w| Timespec::try_from(w).ok());
            match poll(&mut fds, timeout.as_ref()) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(WaylandError::Io(e.into())),
            }
            (
                fds[0].revents(),
                !fds[1].revents().is_empty(),
                fds.get(2).is_some_and(|f| !f.revents().is_empty()),
            )
        };
        if wake {
            return Ok(());
        }
        if display.is_empty() {
            drop(guard);
        } else {
            would_block_is_fine(guard.read().map(|_| ()))?;
            // Closed, with nothing left to read: `read` need not say so, and this would spin.
            if !display.contains(PollFlags::IN) {
                return Err(gone());
            }
        }
        if data {
            state.read();
        }
    }
}

fn would_block_is_fine(r: Result<(), WaylandError>) -> Result<(), WaylandError> {
    match r {
        Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => Ok(()),
        r => r,
    }
}

struct State {
    /// The window's surface; drags over others (the frame) are not ours.
    surface: usize,
    sandboxed: bool,
    handle: QueueHandle<Self>,
    manager: Option<WlDataDeviceManager>,
    seats: Vec<Seat>,
    /// When data devices are bound; `None` once they may be.
    bind_at: Option<Instant>,
    drag: Option<Drag>,
    /// The pointer moved since the last [`Event::Over`].
    moved: bool,
    last_over: Option<Instant>,
    send: Box<dyn FnMut(Event) + Send>,
}

struct Seat {
    name: u32,
    seat: WlSeat,
    device: Option<WlDataDevice>,
}

impl Seat {
    fn release(self) {
        if let Some(device) = self.device
            && device.version() >= wl_data_device::REQ_RELEASE_SINCE
        {
            device.release();
        }
        if self.seat.version() >= wl_seat::REQ_RELEASE_SINCE {
            self.seat.release();
        }
    }
}

/// The drag over the window, from entering until it left or its data is read.
struct Drag {
    offer: WlDataOffer,
    serial: u32,
    kind: Kind,
    x: f32,
    y: f32,
    reading: Option<Reading>,
    /// Known from a list before the drop.
    files: Option<Dropped>,
    /// The compositor was told that the files are wanted, and the app that they are here.
    accepted: bool,
    /// The action the compositor chose; finishing without one is a protocol error.
    action: bool,
    dropped: bool,
}

struct Reading {
    pipe: PipeReader,
    data: Vec<u8>,
    until: Instant,
}

impl Drag {
    /// Asks the source for the data. It writes into a pipe, at its own pace.
    fn ask(&mut self) {
        let Ok((pipe, writer)) = std::io::pipe() else {
            return;
        };
        self.offer
            .receive(self.kind.mime().to_owned(), writer.as_fd());
        self.reading = Some(Reading {
            pipe,
            data: vec![],
            until: Instant::now() + READ_FOR,
        });
    }

    fn accept(&mut self) {
        self.accepted = true;
        self.offer
            .accept(self.serial, Some(self.kind.mime().to_owned()));
        if self.offer.version() >= wl_data_offer::REQ_SET_ACTIONS_SINCE {
            self.offer.set_actions(DndAction::Copy, DndAction::Copy);
        }
    }
}

fn refuse(offer: &WlDataOffer, serial: u32) {
    offer.accept(serial, None);
    if offer.version() >= wl_data_offer::REQ_SET_ACTIONS_SINCE {
        offer.set_actions(DndAction::empty(), DndAction::empty());
    }
}

impl State {
    /// Does what is due, and returns how long until the next thing is.
    fn work(&mut self, now: Instant) -> Option<Duration> {
        if self.bind_at.is_some_and(|at| at <= now) {
            self.bind_at = None;
        }
        self.bind();
        if self.reading().is_some_and(|r| r.until <= now) {
            self.read_failed();
        }
        let next_over = self.last_over.map(|t| t + MOTION_EVERY);
        if self.moved && next_over.is_none_or(|t| t <= now) {
            self.over(now);
        }
        [
            self.bind_at,
            self.reading().map(|r| r.until),
            next_over.filter(|_| self.moved),
        ]
        .into_iter()
        .flatten()
        .min()
        .map(|t| t.saturating_duration_since(now))
    }

    /// A data device for each seat that has none.
    fn bind(&mut self) {
        if let (None, Some(manager)) = (self.bind_at, &self.manager) {
            for s in self.seats.iter_mut().filter(|s| s.device.is_none()) {
                s.device = Some(manager.get_data_device(&s.seat, &self.handle, ()));
            }
        }
    }

    fn reading(&self) -> Option<&Reading> {
        self.drag.as_ref()?.reading.as_ref()
    }

    fn over(&mut self, now: Instant) {
        self.moved = false;
        if let Some(d) = self.drag.as_ref().filter(|d| d.accepted && !d.dropped) {
            self.last_over = Some(now);
            let (x, y) = (d.x, d.y);
            (self.send)(Event::Over { x, y });
        }
    }

    fn entered(&mut self, serial: u32, surface: usize, at: (f32, f32), offer: WlDataOffer) {
        self.left();
        let kind = {
            let types = offer
                .data::<Types>()
                .map(|t| t.0.lock().unwrap_or_else(PoisonError::into_inner));
            types.and_then(|t| offer::choose(&t, self.sandboxed))
        };
        let Some(kind) = kind.filter(|_| surface == self.surface) else {
            refuse(&offer, serial);
            offer.destroy();
            return;
        };
        let mut drag = Drag {
            offer,
            serial,
            kind,
            x: at.0,
            y: at.1,
            reading: None,
            files: None,
            accepted: false,
            action: false,
            dropped: false,
        };
        match kind {
            Kind::UriList => drag.ask(),
            Kind::Portal => drag.accept(),
        }
        self.drag = Some(drag);
        self.over(Instant::now());
    }

    /// The drag is over without a drop. A dropped one stays until its data is read.
    fn left(&mut self) {
        if let Some(drag) = self.drag.take() {
            drag.offer.destroy();
            if drag.accepted {
                (self.send)(Event::Left);
            }
        }
        self.moved = false;
        self.last_over = None;
    }

    fn dropped(&mut self) {
        let Some(drag) = self.drag.as_mut().filter(|d| d.accepted) else {
            return self.left();
        };
        drag.dropped = true;
        match drag.kind {
            Kind::UriList => self.finish(),
            Kind::Portal => {
                drag.ask();
                if drag.reading.is_none() {
                    self.left();
                }
            }
        }
    }

    /// Takes in what the source wrote. Called when the pipe has something, so it does not wait.
    fn read(&mut self) {
        let Some(drag) = &mut self.drag else { return };
        let Some(reading) = &mut drag.reading else {
            return;
        };
        let mut buf = [0; 16 * 1024];
        match reading.pipe.read(&mut buf) {
            Ok(0) => {}
            Ok(n) if reading.data.len() + n <= READ_MAX => {
                reading.data.extend_from_slice(&buf[..n]);
                return;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => return,
            _ => return self.read_failed(),
        }
        let data = mem::take(&mut reading.data);
        drag.reading = None;
        match drag.kind {
            Kind::UriList => {
                let files = offer::files(&data);
                if files.is_empty() {
                    refuse(&drag.offer, drag.serial);
                } else {
                    drag.files = Some(Dropped::Files(files));
                    drag.accept();
                    self.over(Instant::now());
                }
            }
            Kind::Portal => {
                // Some toolkits end the key with a NUL.
                let key = String::from_utf8_lossy(&data);
                let key = key.trim_matches(|c: char| c == '\0' || c.is_whitespace());
                if !key.is_empty() {
                    drag.files = Some(Dropped::Portal(key.to_owned()));
                }
                self.finish();
            }
        }
    }

    fn read_failed(&mut self) {
        match &mut self.drag {
            Some(drag) if drag.dropped => self.left(),
            Some(drag) => {
                drag.reading = None;
                refuse(&drag.offer, drag.serial);
            }
            None => {}
        }
    }

    /// The drop is done: tells the source, and hands the files to the app.
    fn finish(&mut self) {
        let Some(drag) = &mut self.drag else { return };
        let Some(what) = drag.files.take() else {
            return self.left();
        };
        let (x, y) = (drag.x, drag.y);
        if drag.action && drag.offer.version() >= wl_data_offer::REQ_FINISH_SINCE {
            drag.offer.finish();
        }
        drag.offer.destroy();
        self.drag = None;
        self.moved = false;
        self.last_over = None;
        (self.send)(Event::Dropped { x, y, what });
    }

    fn release(&mut self) {
        self.left();
        for seat in self.seats.drain(..) {
            seat.release();
        }
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                if interface == WlSeat::interface().name {
                    state.seats.push(Seat {
                        name,
                        seat: registry.bind(name, version.min(5), handle, ()),
                        device: None,
                    });
                } else if interface == WlDataDeviceManager::interface().name {
                    state.manager = Some(registry.bind(name, version.min(3), handle, ()));
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(i) = state.seats.iter().position(|s| s.name == name) {
                    state.seats.remove(i).release();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    #[allow(clippy::cast_possible_truncation)] // positions in a window
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::Enter {
                serial,
                surface,
                x,
                y,
                id: Some(offer),
            } => state.entered(
                serial,
                surface.id().as_ptr() as usize,
                (x as f32, y as f32),
                offer,
            ),
            wl_data_device::Event::Motion { x, y, .. } => {
                if let Some(d) = state.drag.as_mut().filter(|d| !d.dropped) {
                    (d.x, d.y) = (x as f32, y as f32);
                    state.moved = d.accepted;
                }
            }
            wl_data_device::Event::Leave if state.drag.as_ref().is_some_and(|d| !d.dropped) => {
                state.left();
            }
            wl_data_device::Event::Drop => state.dropped(),
            // The clipboard, which is not ours.
            wl_data_device::Event::Selection { id: Some(offer) } => offer.destroy(),
            _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Types::default())
    ]);
}

/// The types an offer has announced.
#[derive(Default)]
struct Types(Mutex<Vec<String>>);

impl Dispatch<WlDataOffer, Types> for State {
    fn event(
        state: &mut Self,
        offer: &WlDataOffer,
        event: wl_data_offer::Event,
        types: &Types,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => {
                let mut types = types.0.lock().unwrap_or_else(PoisonError::into_inner);
                types.push(mime_type);
            }
            wl_data_offer::Event::Action { dnd_action } => {
                if let Some(d) = state.drag.as_mut().filter(|d| d.offer == *offer) {
                    d.action = matches!(dnd_action, WEnum::Value(a) if a == DndAction::Copy);
                }
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ignore WlDataDeviceManager);
