// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Cameras through Media Foundation: devices are listed with `MFEnumDeviceSources` (id: the
//! device's symbolic link), opened as a source reader that converts to NV12 (the reader's
//! video processing decodes MJPEG and converts YUY2), read on a thread of its own.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType, IMFSourceReader, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromMediaSource, MFMediaType_Video, MFSTARTUP_FULL, MFStartup,
    MFVideoFormat_NV12, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MFEnumDeviceSources,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{Interface, PWSTR};

use crate::backend::{
    BoxFuture, CameraBackend, Device, MediaError, Stream, VideoSink,
};
use crate::convert::{nv12_to_i420, pick_mode};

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

/// Opens the reader and chooses the largest native mode up to 1280x720 (30 fps preferred),
/// then asks for NV12 of that size. Returns the reader and the frame size.
fn open_reader(source: &IMFMediaSource) -> Result<(IMFSourceReader, u32, u32), MediaError> {
    // SAFETY: Media Foundation calls with valid arguments.
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1).map_err(failed)?;
        let attrs = attrs.ok_or_else(|| failed("no attributes"))?;
        attrs
            .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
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
        let want: IMFMediaType = MFCreateMediaType().map_err(failed)?;
        want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(failed)?;
        want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
            .map_err(failed)?;
        want.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h)).map_err(failed)?;
        reader
            .SetCurrentMediaType(stream, None, &want)
            .map_err(failed)?;
        Ok((reader, w, h))
    }
}

/// Reads frames until `stop` is set.
fn read_loop(reader: &IMFSourceReader, w: u32, h: u32, sink: &VideoSink, stop: &AtomicBool) {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    while !stop.load(Ordering::Relaxed) {
        let mut sample = None;
        let mut flags = 0u32;
        // SAFETY: a synchronous read into valid out-pointers; the buffer is locked only while
        // it is converted.
        let converted = unsafe {
            if reader
                .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                .is_err()
            {
                return;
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
            let frame = nv12_to_i420(bytes, w as usize, w, h);
            let _ = buffer.Unlock();
            frame
        };
        if let Some(frame) = converted {
            sink(frame);
        }
    }
}

struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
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
            let stop = Arc::new(AtomicBool::new(false));
            let s = stop.clone();
            let thread = std::thread::spawn(move || {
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
                    let source: IMFMediaSource =
                        unsafe { pick.activate.ActivateObject() }.map_err(|e| {
                            MediaError::Denied(format!("the camera cannot be opened: {e}"))
                        })?;
                    let (reader, w, h) = open_reader(&source)?;
                    Ok::<_, MediaError>((source, reader, w, h))
                })();
                match opened {
                    Ok((source, reader, w, h)) => {
                        let _ = ready_tx.send(Ok(()));
                        read_loop(&reader, w, h, &sink, &s);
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
            ready_rx
                .await
                .map_err(|_| failed("camera thread died"))??;
            Ok(Stream::new(Capture {
                stop,
                thread: Some(thread),
            }))
        })
    }
}

// `Interface` is needed for `cast` on some of the types above in other windows versions.
#[allow(unused_imports)]
use Interface as _;
