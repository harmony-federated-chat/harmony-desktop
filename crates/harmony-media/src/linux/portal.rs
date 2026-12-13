// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The camera and the screen through xdg-desktop-portal (the Camera and ScreenCast portals, via
//! ashpd) and the PipeWire streams the portal hands out. Works the same inside the Flatpak
//! sandbox (the portals are the only way in there) and outside it.
//!
//! Each capture runs a PipeWire main loop on a thread of its own; frames arrive in shared
//! memory (no DMA-BUF), in one of the raw formats asked for, and are converted to I420.

use std::os::fd::OwnedFd;

use ashpd::desktop::PersistMode;
use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
use pipewire as pw;
use pw::spa;
use pw::spa::param::video::VideoFormat;

use crate::backend::{
    AudioSink, BoxFuture, CameraBackend, Device, MediaError, ScreenBackend, ScreenOptions,
    ScreenSource, Stream, VideoSink,
};
use crate::frame::VideoFrame;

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
    let _core = core
        .add_listener_local()
        .done(move |id, seq| {
            if id == pw::core::PW_ID_CORE && seq == pending {
                ml.quit();
            }
        })
        .register();
    mainloop.run();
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
                    let copy = fd
                        .try_clone()
                        .map_err(|e| MediaError::Failed(e.to_string()))?;
                    let sources = tokio::task::spawn_blocking(move || video_sources(copy))
                        .await
                        .map_err(|e| MediaError::Failed(e.to_string()))??;
                    if !sources.iter().any(|d| d.id == id) {
                        return Err(MediaError::NoDevice(format!("no camera {id}")));
                    }
                    Some(wanted)
                }
            };
            capture(fd, node, "Camera", sink)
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
            let stream = capture(fd, Some(node), "Screen", sink)?;
            // The portal session ends with the share.
            Ok(Stream::new((stream, SessionGuard(Some(session)))))
        })
    }

    fn open_audio(&self, sink: AudioSink) -> Result<Stream, MediaError> {
        super::system_audio::open(sink)
    }
}

/// Closes the ScreenCast session when the share stops.
struct SessionGuard(Option<ashpd::desktop::Session<'static, Screencast<'static>>>);

impl Drop for SessionGuard {
    fn drop(&mut self) {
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
}

impl Drop for Capture {
    fn drop(&mut self) {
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
    sink: VideoSink,
) -> Result<Stream, MediaError> {
    let (quit_tx, quit_rx) = pw::channel::channel::<()>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), MediaError>>();
    let thread = std::thread::spawn(move || {
        let r = run(fd, node, role, &sink, quit_rx, &ready_tx);
        if let Err(e) = r {
            let _ = ready_tx.send(Err(MediaError::Failed(e.to_string())));
        }
    });
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Stream::new(Capture {
            quit: Some(quit_tx),
            thread: Some(thread),
        })),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(MediaError::Failed("capture thread died".into())),
    }
}

/// The capture thread: main loop, stream, format negotiation, frames.
fn run(
    fd: OwnedFd,
    node: Option<u32>,
    role: &str,
    sink: &VideoSink,
    quit: pw::channel::Receiver<()>,
    ready: &std::sync::mpsc::Sender<Result<(), MediaError>>,
) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_fd_rc(fd, None)?;
    let ml = mainloop.clone();
    let _quit = quit.attach(mainloop.loop_(), move |()| ml.quit());
    let stream = pw::stream::StreamBox::new(
        &core,
        "harmony-capture",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => role,
        },
    )?;
    let sink = sink.clone();
    let _listener = stream
        .add_local_listener_with_user_data(spa::param::video::VideoInfoRaw::default())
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
            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else {
                return;
            };
            let (size, offset, stride) = {
                let c = data.chunk();
                (c.size() as usize, c.offset() as usize, c.stride())
            };
            let (w, h) = (format.size().width, format.size().height);
            let Some(bytes) = data.data() else { return };
            let Some(bytes) = bytes.get(offset..offset + size) else {
                return;
            };
            if let Some(frame) = to_i420(format.format(), bytes, stride, w, h) {
                sink(frame);
            }
        })
        .register()?;
    let values = format_pod();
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

/// The formats asked for: raw RGB-ish or YUV frames of any size.
fn format_pod() -> Vec<u8> {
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
            spa::utils::Fraction { num: 30, denom: 1 },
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

/// Converts one PipeWire frame to I420 (BT.601, studio range), cropping odd sizes to even.
#[must_use]
#[allow(clippy::many_single_char_names)]
pub fn to_i420(
    format: VideoFormat,
    data: &[u8],
    stride: i32,
    w: u32,
    h: u32,
) -> Option<VideoFrame> {
    let (ew, eh) = (w & !1, h & !1);
    if ew == 0 || eh == 0 {
        return None;
    }
    let mut out = VideoFrame::filled(ew, eh, 0);
    let (w, h) = (ew as usize, eh as usize);
    let stride = usize::try_from(stride).ok().filter(|&s| s > 0);
    if format == VideoFormat::I420 {
        let s = stride.unwrap_or(w);
        let (cs, ch) = (s / 2, h / 2);
        let need = s * h + 2 * cs * ch;
        if data.len() < need {
            return None;
        }
        for r in 0..h {
            out.y[r * w..][..w].copy_from_slice(&data[r * s..][..w]);
        }
        for r in 0..ch {
            out.u[r * w / 2..][..w / 2].copy_from_slice(&data[s * h + r * cs..][..w / 2]);
            out.v[r * w / 2..][..w / 2].copy_from_slice(&data[s * h + cs * ch + r * cs..][..w / 2]);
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
    let s = stride.unwrap_or(w * px);
    if data.len() < s * (h - 1) + w * px {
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
