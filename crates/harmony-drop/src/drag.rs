// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The listener's thread: the seats' data devices, the drag that is over the window, and the
//! clipboard's contents while they are pasted (see [`crate::paste`]).
//!
//! A `text/uri-list` is read as soon as the drag enters, because only its content tells whether
//! it holds files; the drag is accepted after that. A portal key is read after the drop: it holds
//! files for certain, and asking for them with it may end the transfer.

use std::io::{ErrorKind, PipeReader, Read};
use std::mem;
use std::os::fd::AsFd;
use std::sync::{Mutex, PoisonError, mpsc};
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
use crate::paste::{Paste, Request};
use crate::{Dropped, Event};

/// The clipboard's data device must exist before ours. Some compositors (Mutter, Weston) tell
/// only the newest of a client about a drag, and in KWin the last one asked decides whether the
/// drop is taken. The clipboard starts together with this thread and needs two round trips.
const BIND_AFTER: Duration = Duration::from_millis(500);
/// At most one position per this long: each one makes the app look where the pointer is.
const MOTION_EVERY: Duration = Duration::from_millis(40);
/// A source that has not sent its data by then never will.
const READ_FOR: Duration = Duration::from_secs(5);
/// However steadily it sends, it is given up after this long.
const READ_FOR_ALL: Duration = Duration::from_secs(60);
/// More than any list of files that can be attached.
pub const LIST_MAX: usize = 1024 * 1024;

/// Listens until `woken` is closed (a byte in it says that `requests` has something) or the compositor is gone.
pub fn run(
    connection: Connection,
    surface: usize,
    sandboxed: bool,
    woken: &PipeReader,
    requests: mpsc::Receiver<Request>,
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
        selection: None,
        requests,
        paste: None,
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
            let (drag, paste) = (state.reading(), state.pasting());
            fds.extend(
                [drag, paste]
                    .into_iter()
                    .flatten()
                    .map(|r| PollFd::new(&r.pipe, PollFlags::IN)),
            );
            let timeout = wait.and_then(|w| Timespec::try_from(w).ok());
            match poll(&mut fds, timeout.as_ref()) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(WaylandError::Io(e.into())),
            }
            let woken = |i: usize| fds.get(i).is_some_and(|f| !f.revents().is_empty());
            let after = 2 + usize::from(drag.is_some());
            (
                fds[0].revents(),
                woken(1),
                (drag.is_some() && woken(2), paste.is_some() && woken(after)),
            )
        };
        // The end of the pipe is the end of the listener.
        if wake && !matches!((&*woken).read(&mut [0; 64]), Ok(1..)) {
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
        if data.0 {
            state.read();
        }
        if data.1 {
            state.read_paste();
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
    /// What is on the clipboard. Read only when it is pasted.
    selection: Option<WlDataOffer>,
    requests: mpsc::Receiver<Request>,
    paste: Option<Paste>,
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

/// Data on its way from another program.
pub struct Reading {
    pipe: PipeReader,
    data: Vec<u8>,
    max: usize,
    until: Instant,
    end: Instant,
}

/// What [`Reading::read`] came to.
pub enum Progress {
    More,
    Done(Vec<u8>),
    TooLarge,
    Failed,
}

impl Reading {
    /// Asks for an offer's data. The other program writes into a pipe, at its own pace.
    pub fn start(offer: &WlDataOffer, mime: &str, max: usize) -> Option<Self> {
        let (pipe, writer) = std::io::pipe().ok()?;
        offer.receive(mime.to_owned(), writer.as_fd());
        let now = Instant::now();
        Some(Self {
            pipe,
            data: vec![],
            max,
            until: now + READ_FOR,
            end: now + READ_FOR_ALL,
        })
    }

    /// Takes in what was written. Called when the pipe has something, so it does not wait.
    pub fn read(&mut self) -> Progress {
        let mut buf = [0; 64 * 1024];
        match self.pipe.read(&mut buf) {
            Ok(0) => Progress::Done(mem::take(&mut self.data)),
            Ok(n) if self.data.len() + n > self.max => Progress::TooLarge,
            Ok(n) => {
                self.data.extend_from_slice(&buf[..n]);
                self.until = self.end.min(Instant::now() + READ_FOR);
                Progress::More
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => Progress::More,
            Err(_) => Progress::Failed,
        }
    }
}

impl Drag {
    fn ask(&mut self) {
        self.reading = Reading::start(&self.offer, self.kind.mime(), LIST_MAX);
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
        self.work_paste(now);
        let next_over = self.last_over.map(|t| t + MOTION_EVERY);
        if self.moved && next_over.is_none_or(|t| t <= now) {
            self.over(now);
        }
        [
            self.bind_at,
            self.reading().map(|r| r.until),
            self.pasting().map(|r| r.until),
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

    fn pasting(&self) -> Option<&Reading> {
        self.paste.as_ref().map(Paste::reading)
    }

    /// Starts the next paste that was asked for, and gives up one that takes too long.
    fn work_paste(&mut self, now: Instant) {
        if self.pasting().is_some_and(|r| r.until <= now)
            && let Some(paste) = self.paste.take()
        {
            paste.fail();
        }
        while self.paste.is_none()
            && let Ok(request) = self.requests.try_recv()
        {
            let types = self.selection.as_ref().map(types_of).unwrap_or_default();
            let steps = offer::steps(&types, self.sandboxed);
            self.paste = Paste::start(request, steps, self.selection.as_ref());
        }
    }

    fn read_paste(&mut self) {
        self.paste = self
            .paste
            .take()
            .and_then(|p| p.read(self.selection.as_ref()));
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
        let kind = offer::choose(&types_of(&offer), self.sandboxed);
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
        let data = match reading.read() {
            Progress::More => return,
            Progress::Done(data) => data,
            Progress::TooLarge | Progress::Failed => return self.read_failed(),
        };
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
                drag.files = offer::key(&data).map(Dropped::Portal);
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
        if let Some(offer) = self.selection.take() {
            offer.destroy();
        }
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
            wl_data_device::Event::Selection { id } => {
                if let Some(old) = mem::replace(&mut state.selection, id) {
                    old.destroy();
                }
            }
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

fn types_of(offer: &WlDataOffer) -> Vec<String> {
    offer.data::<Types>().map_or_else(Vec::new, |t| {
        t.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    })
}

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
