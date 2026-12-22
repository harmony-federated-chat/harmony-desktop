// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The camera and the screen through xdg-desktop-portal (the Camera and ScreenCast portals, via
//! ashpd) and the PipeWire streams the portal hands out. Works the same inside the Flatpak
//! sandbox (the portals are the only way in there) and outside it.
//!
//! Each capture runs a PipeWire main loop on a thread of its own; frames arrive in shared
//! memory (no DMA-BUF), in one of the raw formats asked for, and are converted to I420.

use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ashpd::desktop::PersistMode;
use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
use pipewire as pw;
use pw::spa;
use pw::spa::param::video::VideoFormat;

use crate::backend::{
    AudioSink, BoxFuture, CameraBackend, Device, EndSignal, MediaError, ScreenBackend,
    ScreenOptions, ScreenSource, Stream, VideoSink,
};
use crate::frame::VideoFrame;
use crate::throttle::{Throttle, Verdict};

/// The Camera portal.
#[derive(Default)]
pub struct PortalCamera;

/// The ScreenCast portal.
#[derive(Default)]
pub struct PortalScreen;

fn denied(e: impl std::fmt::Display) -> MediaError {
    MediaError::Denied(e.to_string())
}

/// The camera portal's PipeWire remote (asks for access once per app).
async fn camera_remote() -> Result<OwnedFd, MediaError> {
    ashpd::desktop::camera::request()
        .await
        .map_err(denied)?
        .ok_or_else(|| MediaError::NoDevice("no camera".into()))
}

/// How long the registry walk waits for the daemon.
const WALK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether a core error ends the connection: one on the core itself, or a broken pipe. The
/// others name one object (`id`) and leave the rest working.
#[must_use]
pub fn is_fatal_core_error(id: u32, res: i32) -> bool {
    const EPIPE: i32 = 32;
    id == pw::core::PW_ID_CORE || res == -EPIPE
}

/// Whether a stream's state change is the capture ending by itself, and why: the stream failed,
/// or fell back to unconnected after it had been connected (the node went away: the window was
/// closed, the camera unplugged, "Stop sharing" in the desktop's indicator). `stopping` is our
/// own stop, which is no end. The first `Unconnected` (before the connect) is no end either.
#[must_use]
pub fn stream_end(
    old: &pw::stream::StreamState,
    new: &pw::stream::StreamState,
    stopping: bool,
    what: &str,
) -> Option<String> {
    use pw::stream::StreamState as S;
    if stopping {
        return None;
    }
    match new {
        S::Error(why) => Some(format!("{what} failed: {why}")),
        S::Unconnected if !matches!(old, S::Unconnected) => Some(format!("{what} ended.")),
        _ => None,
    }
}

/// Tells the engine a capture ended by itself (the first reason stays). Nothing for our own
/// stop. True if this call set it.
pub fn report_end(ended: &EndSignal, stopping: &AtomicBool, reason: String) -> bool {
    if stopping.load(Ordering::SeqCst) {
        return false;
    }
    let mut slot = ended.lock().unwrap();
    if slot.is_some() {
        return false;
    }
    *slot = Some(reason);
    true
}

/// The video sources on a PipeWire remote: a registry walk until the daemon has answered every
/// request (the portal's remote shows only the cameras the app may use). The id is the node id.
fn video_sources(fd: OwnedFd) -> Result<Vec<Device>, MediaError> {
    let failed = |e: pw::Error| MediaError::Failed(e.to_string());
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(failed)?;
    let context = pw::context::ContextRc::new(&mainloop, None).map_err(failed)?;
    let core = context.connect_fd_rc(fd, None).map_err(failed)?;
    let registry = core.get_registry_rc().map_err(failed)?;
    let found = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Device>::new()));
    let f = found.clone();
    let _registry = registry
        .add_listener_local()
        .global(move |obj| {
            let Some(props) = obj.props else { return };
            if obj.type_ != pw::types::ObjectType::Node
                || props.get("media.class") != Some("Video/Source")
            {
                return;
            }
            let name = props
                .get("node.description")
                .or_else(|| props.get("node.nick"))
                .or_else(|| props.get("node.name"))
                .unwrap_or("Camera");
            f.borrow_mut().push(Device {
                id: obj.id.to_string(),
                name: name.to_owned(),
            });
        })
        .register();
    // `done` answers the sync once all the globals before it were announced.
    let pending = core.sync(0).map_err(failed)?;
    let ml = mainloop.clone();
    let ml_error = mainloop.clone();
    let error = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
    let e = error.clone();
    let _core = core
        .add_listener_local()
        .done(move |id, seq| {
            if id == pw::core::PW_ID_CORE && seq == pending {
                ml.quit();
            }
        })
        // A dead remote never answers the sync: end the walk instead of waiting for it. An error
        // about one object (a node that went away) is not the end of the walk.
        .error(move |id, _, res, message| {
            if is_fatal_core_error(id, res) {
                *e.borrow_mut() = Some(format!("{message} ({res})"));
                ml_error.quit();
            }
        })
        .register();
    // A remote that neither answers nor errors ends the walk too.
    let timed_out = std::rc::Rc::new(std::cell::Cell::new(false));
    let (t, ml_timer) = (timed_out.clone(), mainloop.clone());
    let timer = mainloop.loop_().add_timer(move |_| {
        t.set(true);
        ml_timer.quit();
    });
    timer.update_timer(Some(WALK_TIMEOUT), None);
    mainloop.run();
    if let Some(e) = error.borrow().clone() {
        return Err(MediaError::Failed(e));
    }
    if timed_out.get() {
        return Err(MediaError::Failed("PipeWire did not answer".into()));
    }
    let list = found.borrow().clone();
    Ok(list)
}

impl CameraBackend for PortalCamera {
    fn list(&self) -> BoxFuture<'static, Result<Vec<Device>, MediaError>> {
        Box::pin(async move {
            let fd = camera_remote().await?;
            tokio::task::spawn_blocking(move || video_sources(fd))
                .await
                .map_err(|e| MediaError::Failed(e.to_string()))?
        })
    }

    fn open(
        &self,
        device: Option<String>,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>> {
        Box::pin(async move {
            // Asks for access (once per app), then opens the camera's PipeWire remote.
            let fd = camera_remote().await?;
            let node = match device {
                // `None`: whatever the session manager links.
                None => None,
                Some(id) => {
                    let wanted: u32 = id
                        .parse()
                        .map_err(|_| MediaError::NoDevice(format!("no camera {id}")))?;
                    // The walk gets a remote (a socket and PipeWire client) of its own: a dup of
                    // `fd` would be the same client session, which the capture then reuses.
                    let probe = camera_remote().await?;
                    let sources = tokio::task::spawn_blocking(move || video_sources(probe))
                        .await
                        .map_err(|e| MediaError::Failed(e.to_string()))??;
                    if !sources.iter().any(|d| d.id == id) {
                        return Err(MediaError::NoDevice(format!("no camera {id}")));
                    }
                    Some(wanted)
                }
            };
            let ended = EndSignal::default();
            let stopping = Arc::new(AtomicBool::new(false));
            let capture = capture(fd, node, "Camera", 30, sink, &ended, &stopping)?;
            Ok(Stream::with_end(capture, ended))
        })
    }
}

impl ScreenBackend for PortalScreen {
    fn open(
        &self,
        options: ScreenOptions,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>> {
        Box::pin(async move {
            let proxy = Screencast::new().await.map_err(denied)?;
            let session = proxy.create_session().await.map_err(denied)?;
            let cursor = if options.cursor {
                CursorMode::Embedded
            } else {
                CursorMode::Hidden
            };
            let types = match options.source {
                ScreenSource::Monitor => SourceType::Monitor.into(),
                ScreenSource::Window => SourceType::Window.into(),
                ScreenSource::Any => SourceType::Monitor | SourceType::Window,
            };
            proxy
                .select_sources(&session, cursor, types, false, None, PersistMode::DoNot)
                .await
                .map_err(denied)?;
            // The system's picker; cancelling it ends here.
            let streams = proxy
                .start(&session, None)
                .await
                .and_then(|r| r.response())
                .map_err(denied)?;
            let node = streams
                .streams()
                .first()
                .ok_or_else(|| MediaError::Denied("nothing chosen".into()))?
                .pipe_wire_node_id();
            let fd = proxy
                .open_pipe_wire_remote(&session)
                .await
                .map_err(denied)?;
            let ended = EndSignal::default();
            let stopping = Arc::new(AtomicBool::new(false));
            let stream = capture(
                fd,
                Some(node),
                "Screen",
                options.fps,
                sink,
                &ended,
                &stopping,
            )?;
            // The system can end the session by itself (the desktop's own "Stop sharing").
            let watcher = match session.receive_closed().await {
                Ok(closed) => {
                    let (e, s) = (ended.clone(), stopping.clone());
                    Some(tokio::spawn(async move {
                        use ashpd::zbus::export::futures_core::Stream as _;
                        let mut closed = Box::pin(closed);
                        let item = std::future::poll_fn(|cx| closed.as_mut().poll_next(cx)).await;
                        if item.is_some() {
                            report_end(&e, &s, "The screen share was ended by the system.".into());
                        }
                    }))
                }
                Err(_) => None,
            };
            // The portal session ends with the share.
            Ok(Stream::with_end(
                (stream, SessionGuard(Some(session), stopping, watcher)),
                ended,
            ))
        })
    }

    fn open_audio(&self, sink: AudioSink) -> Result<Stream, MediaError> {
        super::system_audio::open(sink)
    }
}

/// Closes the ScreenCast session when the share stops.
struct SessionGuard(
    Option<ashpd::desktop::Session<'static, Screencast<'static>>>,
    Arc<AtomicBool>,
    Option<tokio::task::JoinHandle<()>>,
);

impl Drop for SessionGuard {
    fn drop(&mut self) {
        // Our own close is no end.
        self.1.store(true, Ordering::SeqCst);
        if let Some(w) = self.2.take() {
            w.abort();
        }
        if let Some(s) = self.0.take()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            rt.spawn(async move {
                let _ = s.close().await;
            });
        }
    }
}

/// Stops the capture thread's main loop and joins it.
struct Capture {
    quit: Option<pw::channel::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Set before the stop: the stream's state changes from here on are our own doing.
    stopping: Arc<AtomicBool>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        if let Some(q) = self.quit.take() {
            let _ = q.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Starts a PipeWire capture stream on `fd` (the portal's remote), connected to `node` (or
/// whatever the session manager links for the role), converting frames to I420 for `sink`.
fn capture(
    fd: OwnedFd,
    node: Option<u32>,
    role: &'static str,
    fps: u32,
    sink: VideoSink,
    ended: &EndSignal,
    stopping: &Arc<AtomicBool>,
) -> Result<Capture, MediaError> {
    let (quit_tx, quit_rx) = pw::channel::channel::<()>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), MediaError>>();
    let end = (ended.clone(), stopping.clone());
    let thread = std::thread::spawn(move || {
        let r = run(fd, node, role, fps, &sink, quit_rx, &ready_tx, &end);
        if let Err(e) = r {
            let _ = ready_tx.send(Err(MediaError::Failed(e.to_string())));
        }
    });
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Capture {
            quit: Some(quit_tx),
            thread: Some(thread),
            stopping: stopping.clone(),
        }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(MediaError::Failed("capture thread died".into())),
    }
}

/// The capture thread: main loop, stream, format negotiation, frames.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_lines)]
fn run(
    fd: OwnedFd,
    node: Option<u32>,
    role: &str,
    fps: u32,
    sink: &VideoSink,
    quit: pw::channel::Receiver<()>,
    ready: &std::sync::mpsc::Sender<Result<(), MediaError>>,
    end: &(EndSignal, Arc<AtomicBool>),
) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_fd_rc(fd, None)?;
    let ml = mainloop.clone();
    let _quit = quit.attach(mainloop.loop_(), move |()| ml.quit());
    let what = if role == "Camera" {
        "The camera"
    } else {
        "The screen share"
    };
    // A dead remote ends the capture: no frame will come any more.
    let (ended, stopping) = end.clone();
    let _core = core
        .add_listener_local()
        .error(move |id, _, res, message| {
            if is_fatal_core_error(id, res) {
                report_end(
                    &ended,
                    &stopping,
                    format!("{what} lost PipeWire: {message}"),
                );
            }
        })
        .register();
    let stream = pw::stream::StreamBox::new(
        &core,
        "harmony-capture",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => role,
        },
    )?;
    // A frame that comes faster than the rate is kept as raw bytes (a memcpy) and converted when
    // due, so the last change before the picture stands still is never lost.
    let throttle = {
        let sink = sink.clone();
        Throttle::new(
            fps,
            |raw: RawFrame| {
                let planes: Vec<(&[u8], i32)> =
                    raw.planes.iter().map(|(b, s)| (b.as_slice(), *s)).collect();
                // A panic must not unwind out of the thread unannounced either.
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    to_i420_planes(raw.format, &planes, raw.width, raw.height)
                }))
                .unwrap_or(None)
            },
            // Nor may the sink's.
            move |frame| {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink(frame)));
            },
        )
    };
    let _listener = stream
        .add_local_listener_with_user_data(spa::param::video::VideoInfoRaw::default())
        .state_changed({
            let (ended, stopping) = end.clone();
            move |_, _, old, new| {
                if let Some(why) = stream_end(&old, &new, stopping.load(Ordering::SeqCst), what) {
                    report_end(&ended, &stopping, why);
                }
            }
        })
        .param_changed(|_, format, id, param| {
            let Some(param) = param else { return };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            if let Ok((
                spa::param::format::MediaType::Video,
                spa::param::format::MediaSubtype::Raw,
            )) = spa::param::format_utils::parse_format(param)
            {
                let _ = format.parse(param);
            }
        })
        .process(move |stream, format| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let (w, h) = (format.size().width, format.size().height);
            let video_format = format.format();
            let now = std::time::Instant::now();
            // A panic must not unwind out of this C callback (it would abort the process).
            let converted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // The buffer first: one that cannot be read costs the kept frame and the time
                // slot nothing (the verdict only asks).
                let mut planes = Vec::new();
                for data in buffer.datas_mut() {
                    let (size, offset, stride) = {
                        let c = data.chunk();
                        (c.size() as usize, c.offset() as usize, c.stride())
                    };
                    let bytes = data.data()?.get(offset..offset.checked_add(size)?)?;
                    planes.push((bytes, stride));
                }
                match throttle.verdict(now) {
                    Verdict::Later(ticket) => {
                        throttle.keep(
                            ticket,
                            RawFrame {
                                format: video_format,
                                width: w,
                                height: h,
                                planes: planes.iter().map(|(b, s)| (b.to_vec(), *s)).collect(),
                            },
                        );
                        None
                    }
                    Verdict::Now(ticket) => {
                        to_i420_planes(video_format, &planes, w, h).map(|f| (ticket, f))
                    }
                }
            }));
            if let Ok(Some((ticket, frame))) = converted {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    throttle.deliver_now(ticket, now, frame);
                }));
            }
        })
        .register()?;
    let values = format_pod(fps);
    let mut params = [spa::pod::Pod::from_bytes(&values).expect("a valid pod")];
    stream.connect(
        spa::utils::Direction::Input,
        node,
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    let _ = ready.send(Ok(()));
    mainloop.run();
    Ok(())
}

/// The frame rate asked for as the default (the compositor fixates it): 30 or 60, 30 for
/// anything else.
#[must_use]
pub fn requested_fps(fps: u32) -> u32 {
    if fps == 60 { 60 } else { 30 }
}

pub use crate::throttle::FrameLimiter;

/// A frame kept as it came from the stream until it is due.
struct RawFrame {
    format: VideoFormat,
    width: u32,
    height: u32,
    planes: Vec<(Vec<u8>, i32)>,
}

/// The formats asked for: raw RGB-ish or YUV frames of any size.
fn format_pod(fps: u32) -> Vec<u8> {
    use spa::param::format::{FormatProperties, MediaSubtype, MediaType};
    let obj = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        spa::pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::RGBx,
            VideoFormat::BGRA,
            VideoFormat::RGBA,
            VideoFormat::I420,
            VideoFormat::YUY2,
        ),
        spa::pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            spa::utils::Rectangle {
                width: 1280,
                height: 720
            },
            spa::utils::Rectangle {
                width: 2,
                height: 2
            },
            spa::utils::Rectangle {
                width: 7680,
                height: 4320
            }
        ),
        spa::pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction {
                num: requested_fps(fps),
                denom: 1
            },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction { num: 60, denom: 1 }
        ),
    );
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )
    .expect("the format pod serialises")
    .0
    .into_inner()
}

/// Converts one PipeWire frame in one buffer to I420 (BT.601, studio range), cropping odd sizes
/// to even.
#[must_use]
pub fn to_i420(
    format: VideoFormat,
    data: &[u8],
    stride: i32,
    w: u32,
    h: u32,
) -> Option<VideoFrame> {
    to_i420_planes(format, &[(data, stride)], w, h)
}

/// Converts one PipeWire frame, given as its buffers (`spa_data`s) with their strides, to I420.
/// Planar I420 comes either in one buffer (Y, U, V one after another, chroma stride half the
/// luma stride) or in three. `w` and `h` are the picture's size, not the cropped one.
#[must_use]
#[allow(clippy::many_single_char_names, clippy::too_many_lines)]
pub fn to_i420_planes(
    format: VideoFormat,
    planes: &[(&[u8], i32)],
    w: u32,
    h: u32,
) -> Option<VideoFrame> {
    let (ew, eh) = (w & !1, h & !1);
    if ew == 0 || eh == 0 {
        return None;
    }
    let mut out = VideoFrame::filled(ew, eh, 0);
    let (src_w, src_h) = (w as usize, h as usize);
    let (w, h) = (ew as usize, eh as usize);
    let stride_of = |s: i32, default: usize| match usize::try_from(s) {
        Ok(s) if s > 0 => s,
        _ => default,
    };
    let (&(data, stride), rest) = planes.split_first()?;
    if format == VideoFormat::I420 {
        let ys = stride_of(stride, src_w);
        // Rows of the three planes: (bytes, stride).
        let (y, u, v);
        if let [(ub, us), (vb, vs), ..] = rest {
            let cs = src_w.div_ceil(2);
            (y, u, v) = (
                (data, ys),
                (*ub, stride_of(*us, cs)),
                (*vb, stride_of(*vs, cs)),
            );
        } else {
            let cs = ys.div_ceil(2);
            let (yb, chroma) = data.split_at_checked(ys.checked_mul(src_h)?)?;
            let plane = cs.checked_mul(src_h.div_ceil(2))?;
            let (ub, vb) = chroma.split_at_checked(plane)?;
            (y, u, v) = ((yb, ys), (ub, cs), (vb, cs));
        }
        let ok = |(b, s): (&[u8], usize), cols: usize, rows: usize| {
            s >= cols && b.len() >= s * (rows - 1) + cols
        };
        if !ok(y, w, h) || !ok(u, w / 2, h / 2) || !ok(v, w / 2, h / 2) {
            return None;
        }
        for r in 0..h {
            out.y[r * w..][..w].copy_from_slice(&y.0[r * y.1..][..w]);
        }
        for r in 0..h / 2 {
            out.u[r * w / 2..][..w / 2].copy_from_slice(&u.0[r * u.1..][..w / 2]);
            out.v[r * w / 2..][..w / 2].copy_from_slice(&v.0[r * v.1..][..w / 2]);
        }
        return Some(out);
    }
    // Byte offsets of R, G, B in a pixel, and the pixel size.
    let (ri, gi, bi, px) = match format {
        VideoFormat::BGRx | VideoFormat::BGRA => (2, 1, 0, 4),
        VideoFormat::RGBx | VideoFormat::RGBA => (0, 1, 2, 4),
        VideoFormat::YUY2 => (0, 0, 0, 2),
        _ => return None,
    };
    let s = stride_of(stride, w * px);
    if s < w * px || data.len() < s * (h - 1) + w * px {
        return None;
    }
    if format == VideoFormat::YUY2 {
        for r in 0..h {
            let row = &data[r * s..];
            for c in 0..w {
                out.y[r * w + c] = row[c * 2];
            }
            if r % 2 == 0 {
                for c in 0..w / 2 {
                    out.u[r / 2 * w / 2 + c] = row[c * 4 + 1];
                    out.v[r / 2 * w / 2 + c] = row[c * 4 + 3];
                }
            }
        }
        return Some(out);
    }
    let rgb = |r: usize, c: usize| {
        let p = &data[r * s + c * px..];
        (i32::from(p[ri]), i32::from(p[gi]), i32::from(p[bi]))
    };
    for r in 0..h {
        for c in 0..w {
            let (cr, cg, cb) = rgb(r, c);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let y = (((66 * cr + 129 * cg + 25 * cb + 128) >> 8) + 16) as u8;
            out.y[r * w + c] = y;
        }
    }
    for r in (0..h).step_by(2) {
        for c in (0..w).step_by(2) {
            let mut sum = (0, 0, 0);
            for (dr, dc) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let (a, b, d) = rgb(r + dr, c + dc);
                sum = (sum.0 + a, sum.1 + b, sum.2 + d);
            }
            let (cr, cg, cb) = (sum.0 / 4, sum.1 / 4, sum.2 / 4);
            let i = r / 2 * (w / 2) + c / 2;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                out.u[i] = (((-38 * cr - 74 * cg + 112 * cb + 128) >> 8) + 128) as u8;
                out.v[i] = (((112 * cr - 94 * cg - 18 * cb + 128) >> 8) + 128) as u8;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use spa::pod::{ChoiceValue, Value, deserialize::PodDeserializer};
    use spa::utils::ChoiceEnum;

    /// The default of the VideoFramerate choice in the format pod.
    fn default_fps(fps: u32) -> u32 {
        let bytes = format_pod(fps);
        let (_, Value::Object(obj)) = PodDeserializer::deserialize_any_from(&bytes).unwrap() else {
            panic!("an object");
        };
        let p = obj
            .properties
            .iter()
            .find(|p| p.key == spa::param::format::FormatProperties::VideoFramerate.as_raw())
            .unwrap();
        let Value::Choice(ChoiceValue::Fraction(c)) = &p.value else {
            panic!("a fraction choice");
        };
        let ChoiceEnum::Range { default, .. } = &c.1 else {
            panic!("a range");
        };
        default.num
    }

    #[test]
    fn the_format_pod_asks_for_the_requested_frame_rate() {
        assert_eq!(default_fps(60), 60);
        assert_eq!(default_fps(30), 30);
    }
}

#[cfg(test)]
mod walk_tests {
    use super::*;
    use pw::stream::StreamState as S;

    #[test]
    fn only_errors_of_the_core_or_a_broken_pipe_end_the_walk() {
        assert!(is_fatal_core_error(pw::core::PW_ID_CORE, -5));
        assert!(is_fatal_core_error(77, -32));
        assert!(!is_fatal_core_error(77, -2));
    }

    #[test]
    fn a_stream_that_fails_or_unconnects_after_it_was_connected_has_ended() {
        let end = |old, new, stopping| stream_end(&old, &new, stopping, "The camera");
        assert!(
            end(S::Streaming, S::Error("gone".into()), false)
                .unwrap()
                .contains("gone")
        );
        assert!(end(S::Streaming, S::Unconnected, false).is_some());
        assert!(end(S::Paused, S::Unconnected, false).is_some());
        // The way up, and a stream that just pauses or resumes, are no end.
        assert_eq!(end(S::Unconnected, S::Connecting, false), None);
        assert_eq!(end(S::Connecting, S::Paused, false), None);
        assert_eq!(end(S::Paused, S::Streaming, false), None);
        assert_eq!(end(S::Streaming, S::Paused, false), None);
        // Unconnected to unconnected (before the connect) is none either.
        assert_eq!(end(S::Unconnected, S::Unconnected, false), None);
    }

    #[test]
    fn our_own_stop_is_no_end() {
        assert_eq!(
            stream_end(&S::Streaming, &S::Unconnected, true, "The camera"),
            None
        );
        let ended = EndSignal::default();
        let stopping = AtomicBool::new(true);
        assert!(!report_end(&ended, &stopping, "x".into()));
        assert_eq!(*ended.lock().unwrap(), None);
    }

    #[test]
    fn the_first_reason_stays() {
        let ended = EndSignal::default();
        let stopping = AtomicBool::new(false);
        assert!(report_end(&ended, &stopping, "first".into()));
        assert!(!report_end(&ended, &stopping, "second".into()));
        assert_eq!(ended.lock().unwrap().as_deref(), Some("first"));
    }
}
