// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Cameras through Media Foundation: devices are listed with `MFEnumDeviceSources` (id: the
//! device's symbolic link), opened as a source reader that converts to NV12 (the reader's
//! advanced video processing decodes MJPEG and converts YUY2; when it cannot, YUY2 is read and
//! converted here), read on a thread of its own. A capture that ends by itself (end of stream,
//! an error) sets the stream's end signal; dropping a stalled capture never waits for it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType, IMFSourceReader,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
    MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromMediaSource,
    MFEnumDeviceSources, MFMediaType_Video, MFSTARTUP_FULL, MFStartup, MFVideoFormat_NV12,
    MFVideoFormat_YUY2,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{Interface, PWSTR};

use super::AssertSend;
use crate::backend::{BoxFuture, CameraBackend, Device, EndSignal, MediaError, Stream, VideoSink};
use crate::convert::{FORMAT_PREFERENCE, PixelFormat, ReadFlow, pick_mode, read_flow, to_i420};

/// How long stopping a capture waits for its thread (a camera that stalled never answers).
const STOP_WAIT: Duration = Duration::from_secs(2);

fn failed(e: impl std::fmt::Display) -> MediaError {
    MediaError::Failed(e.to_string())
}

/// The system's cameras.
#[derive(Default)]
pub struct MfCamera;

struct Found {
    activate: IMFActivate,
    device: Device,
}

fn string_of(act: &IMFActivate, key: &windows::core::GUID) -> Option<String> {
    let mut p = PWSTR::null();
    let mut len = 0u32;
    // SAFETY: Media Foundation allocates the string; it is copied and freed here.
    unsafe {
        act.GetAllocatedString(key, &mut p, &mut len).ok()?;
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len as usize));
        CoTaskMemFree(Some(p.0.cast()));
        Some(s)
    }
}

fn enumerate() -> Result<Vec<Found>, MediaError> {
    super::init_com();
    // SAFETY: Media Foundation calls with valid arguments; the activate array is freed after
    // the interfaces are taken out of it.
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(failed)?;
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1).map_err(failed)?;
        let attrs = attrs.ok_or_else(|| failed("no attributes"))?;
        attrs
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .map_err(failed)?;
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attrs, &mut list, &mut count).map_err(failed)?;
        let mut out = Vec::new();
        for i in 0..count as usize {
            let Some(activate) = (*list.add(i)).take() else {
                continue;
            };
            let id = string_of(
                &activate,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
            );
            let name = string_of(&activate, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME);
            if let Some(id) = id {
                out.push(Found {
                    activate,
                    device: Device {
                        name: name.unwrap_or_else(|| id.clone()),
                        id,
                    },
                });
            }
        }
        CoTaskMemFree(Some(list.cast()));
        Ok(out)
    }
}

/// The packed `UINT64` attributes of a media type (size: width high, height low).
fn pair(t: &IMFMediaType, key: &windows::core::GUID) -> Option<(u32, u32)> {
    // SAFETY: reads an attribute.
    let v = unsafe { t.GetUINT64(key) }.ok()?;
    #[allow(clippy::cast_possible_truncation)]
    Some(((v >> 32) as u32, v as u32))
}

fn pack(a: u32, b: u32) -> u64 {
    (u64::from(a) << 32) | u64::from(b)
}

/// Opens the reader and chooses the largest native mode up to 1280x720 (30 fps preferred)
/// (else the smallest: the engine scales it down), then asks for NV12 of that size, or YUY2 when
/// the reader cannot convert to NV12. Returns the reader, the frame size and the format.
fn open_reader(
    source: &IMFMediaSource,
) -> Result<(IMFSourceReader, u32, u32, PixelFormat), MediaError> {
    // SAFETY: Media Foundation calls with valid arguments.
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1).map_err(failed)?;
        let attrs = attrs.ok_or_else(|| failed("no attributes"))?;
        // YUV to YUV (YUY2 to NV12) needs the advanced processing; the plain one only goes to RGB.
        attrs
            .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
            .map_err(failed)?;
        attrs
            .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
            .map_err(failed)?;
        let reader = MFCreateSourceReaderFromMediaSource(source, &attrs).map_err(failed)?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let mut modes = Vec::new();
        let mut natives = Vec::new();
        for i in 0.. {
            let Ok(t) = reader.GetNativeMediaType(stream, i) else {
                break;
            };
            if let Some((w, h)) = pair(&t, &MF_MT_FRAME_SIZE) {
                let (n, d) = pair(&t, &MF_MT_FRAME_RATE).unwrap_or((30, 1));
                modes.push((w, h, n / d.max(1)));
                natives.push(t);
            }
        }
        let best = pick_mode(&modes, 1280, 720)
            .ok_or_else(|| MediaError::NoDevice("the camera lists no video mode".into()))?;
        reader
            .SetCurrentMediaType(stream, None, &natives[best])
            .map_err(failed)?;
        let (w, h, _) = modes[best];
        let mut last = failed("no format");
        for format in FORMAT_PREFERENCE {
            let subtype = match format {
                PixelFormat::Nv12 => &MFVideoFormat_NV12,
                PixelFormat::Yuy2 => &MFVideoFormat_YUY2,
            };
            let want: IMFMediaType = MFCreateMediaType().map_err(failed)?;
            want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(failed)?;
            want.SetGUID(&MF_MT_SUBTYPE, subtype).map_err(failed)?;
            want.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))
                .map_err(failed)?;
            match reader.SetCurrentMediaType(stream, None, &want) {
                Ok(()) => return Ok((reader, w, h, format)),
                Err(e) => last = failed(e),
            }
        }
        Err(last)
    }
}

/// Reads frames until `stop` is set or the capture ends; returns why it ended (`None`: stopped).
fn read_loop(
    reader: &IMFSourceReader,
    (w, h, format): (u32, u32, PixelFormat),
    sink: &VideoSink,
    stop: &AtomicBool,
) -> Option<String> {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    while !stop.load(Ordering::Relaxed) {
        let mut sample = None;
        let mut flags = 0u32;
        // SAFETY: a synchronous read into valid out-pointers; the buffer is locked only while
        // it is converted.
        let converted = unsafe {
            if let Err(e) =
                reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
            {
                // Stopping shuts the source down, which fails the read in progress.
                return (!stop.load(Ordering::Relaxed))
                    .then(|| format!("The camera stopped working: {e}"));
            }
            match read_flow(flags, sample.is_some()) {
                ReadFlow::End(why) => return Some(why.to_owned()),
                ReadFlow::Skip => continue,
                ReadFlow::Frame => {}
            }
            let Some(sample) = sample else { continue };
            let Ok(buffer) = sample.ConvertToContiguousBuffer() else {
                continue;
            };
            let mut data = std::ptr::null_mut();
            let mut len = 0u32;
            if buffer.Lock(&mut data, None, Some(&mut len)).is_err() {
                continue;
            }
            let bytes = std::slice::from_raw_parts(data, len as usize);
            let frame = to_i420(format, bytes, w, h);
            let _ = buffer.Unlock();
            frame
        };
        if let Some(frame) = converted
            && !stop.load(Ordering::Relaxed)
        {
            sink(frame);
        }
    }
    None
}

/// The running capture. Dropping it stops the thread: it shuts the source down (which fails a
/// read that waits for a stalled camera) and waits a little; a thread that still does not
/// answer is left to finish by itself (it no longer calls the sink).
struct Capture {
    stop: Arc<AtomicBool>,
    source: Option<AssertSend<IMFMediaSource>>,
    done: mpsc::Receiver<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(source) = self.source.take() {
            // SAFETY: releases the device; a read in progress fails.
            unsafe {
                let _ = source.0.Shutdown();
            }
        }
        if let Some(t) = self.thread.take() {
            // The thread's end drops its sender: a disconnect also means it is done.
            match self.done.recv_timeout(STOP_WAIT) {
                Err(mpsc::RecvTimeoutError::Timeout) => drop(t),
                _ => {
                    let _ = t.join();
                }
            }
        }
    }
}

impl CameraBackend for MfCamera {
    fn list(&self) -> BoxFuture<'static, Result<Vec<Device>, MediaError>> {
        Box::pin(async {
            tokio::task::spawn_blocking(|| {
                enumerate().map(|v| v.into_iter().map(|f| f.device).collect())
            })
            .await
            .map_err(failed)?
        })
    }

    fn open(
        &self,
        device: Option<String>,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>> {
        Box::pin(async move {
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
            let (source_tx, source_rx) = mpsc::channel::<AssertSend<IMFMediaSource>>();
            let (done_tx, done) = mpsc::channel::<()>();
            let stop = Arc::new(AtomicBool::new(false));
            let ended = EndSignal::default();
            let (s, end) = (stop.clone(), ended.clone());
            let thread = std::thread::spawn(move || {
                let _done = done_tx;
                let opened = (|| {
                    let found = enumerate()?;
                    let pick = match &device {
                        None => found.into_iter().next(),
                        Some(id) => found.into_iter().find(|f| &f.device.id == id),
                    }
                    .ok_or_else(|| {
                        MediaError::NoDevice(device.clone().unwrap_or_else(|| "camera".into()))
                    })?;
                    // SAFETY: activates the chosen device's media source.
                    let source: IMFMediaSource = unsafe { pick.activate.ActivateObject() }
                        .map_err(|e| {
                            MediaError::Denied(format!("the camera cannot be opened: {e}"))
                        })?;
                    match open_reader(&source) {
                        Ok((reader, w, h, format)) => Ok((source, reader, (w, h, format))),
                        Err(e) => {
                            // SAFETY: releases the device again.
                            unsafe {
                                let _ = source.Shutdown();
                            }
                            Err(e)
                        }
                    }
                })();
                match opened {
                    Ok((source, reader, mode)) => {
                        // Nobody is waiting for the camera any more (the open was dropped, or
                        // the capture was dropped already): release it and do not read.
                        let handed = source_tx.send(AssertSend(source.clone())).is_ok();
                        if !handed || ready_tx.send(Ok(())).is_err() || s.load(Ordering::Relaxed) {
                            // SAFETY: releases the device.
                            unsafe {
                                let _ = source.Shutdown();
                            }
                            return;
                        }
                        if let Some(why) = read_loop(&reader, mode, &sink, &s) {
                            *end.lock().unwrap() = Some(why);
                        }
                        // SAFETY: releases the device.
                        unsafe {
                            let _ = source.Shutdown();
                        }
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            });
            // From here on the capture owns the thread: if this future is dropped while it
            // waits, dropping `capture` stops the thread.
            let mut capture = Capture {
                stop,
                source: None,
                done,
                thread: Some(thread),
            };
            ready_rx.await.map_err(|_| failed("camera thread died"))??;
            capture.source = source_rx.try_recv().ok();
            Ok(Stream::with_end(AssertSend(capture), ended))
        })
    }
}

// `Interface` is needed for `cast` on some of the types above in other windows versions.
#[allow(unused_imports)]
use Interface as _;
