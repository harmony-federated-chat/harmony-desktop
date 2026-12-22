// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Screen and window share through Windows.Graphics.Capture. `ScreenSource::Monitor` captures
//! the primary monitor; `Any` and `Window` show the system's picker (`GraphicsCapturePicker`,
//! owned by the foreground window), which offers monitors and windows alike. Frames arrive on
//! the capture pool's own thread (a free-threaded pool: no message loop needed), are copied
//! into a CPU-readable staging texture and converted from BGRA to I420.
//!
//! System audio for the share (`open_audio`) is WASAPI loopback of the default output through
//! cpal ([`CpalAudio::open_loopback`]); the engine cancels Harmony's own playout from it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCapturePicker, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, POINT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::Shell::IInitializeWithWindow;
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows::core::{IInspectable, Interface, factory};

use super::AssertSend;
use crate::throttle::{Throttle, Verdict};

use crate::backend::{
    AudioSink, BoxFuture, EndSignal, MediaError, ScreenBackend, ScreenOptions, ScreenSource,
    Stream, VideoSink,
};
use crate::convert::bgra_to_i420;
use crate::cpal_audio::CpalAudio;

fn failed(e: impl std::fmt::Display) -> MediaError {
    MediaError::Failed(e.to_string())
}

/// The screen and window share.
#[derive(Default)]
pub struct WgcScreen;

/// The primary monitor as a capture item.
fn primary_monitor() -> Result<GraphicsCaptureItem, MediaError> {
    // SAFETY: the origin always lies on (or next to) a monitor; the interop call takes it.
    unsafe {
        let monitor: HMONITOR = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let interop =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(failed)?;
        interop.CreateForMonitor(monitor).map_err(failed)
    }
}

/// The system's picker for a monitor or window; `Denied` when the user cancels.
fn pick() -> Result<GraphicsCaptureItem, MediaError> {
    let picker = GraphicsCapturePicker::new().map_err(failed)?;
    // SAFETY: desktop apps tell the picker which window owns it.
    unsafe {
        let init: IInitializeWithWindow = picker.cast().map_err(failed)?;
        init.Initialize(GetForegroundWindow()).map_err(failed)?;
    }
    let item = picker
        .PickSingleItemAsync()
        .map_err(failed)?
        .join()
        .map_err(failed)?;
    Ok(item)
}

struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
}

fn gpu() -> Result<Gpu, MediaError> {
    // SAFETY: creates a hardware device with BGRA support and wraps it for WinRT.
    unsafe {
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(failed)?;
        let device = device.ok_or_else(|| failed("no Direct3D device"))?;
        let context = context.ok_or_else(|| failed("no Direct3D context"))?;
        let dxgi: IDXGIDevice = device.cast().map_err(failed)?;
        let winrt: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)
            .map_err(failed)?
            .cast()
            .map_err(failed)?;
        Ok(Gpu {
            device,
            context,
            winrt,
        })
    }
}

/// What the frame handler keeps between frames.
struct State {
    gpu: Gpu,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    pool_size: (i32, i32),
    /// Frames that come faster than the share's rate: the newest is kept raw and converted when
    /// due, so the last change before the screen stands still is not lost.
    throttle: Throttle<RawFrame>,
}

/// A frame as the GPU copy gave it.
struct RawFrame {
    data: Vec<u8>,
    stride: usize,
    width: u32,
    height: u32,
}

impl State {
    /// A staging texture of the given size.
    fn staging(&mut self, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D, MediaError> {
        if let Some((t, w, h)) = &self.staging
            && (*w, *h) == (desc.Width, desc.Height)
        {
            return Ok(t.clone());
        }
        let mut d = *desc;
        d.Usage = D3D11_USAGE_STAGING;
        d.BindFlags = 0;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        d.MiscFlags = 0;
        let mut t = None;
        // SAFETY: a staging copy of the capture texture's description.
        unsafe { self.gpu.device.CreateTexture2D(&d, None, Some(&mut t)) }.map_err(failed)?;
        let t = t.ok_or_else(|| failed("no staging texture"))?;
        self.staging = Some((t.clone(), desc.Width, desc.Height));
        Ok(t)
    }
}

/// Converts the frame the pool just delivered and gives it to the state's throttle.
fn on_frame(
    pool: &Direct3D11CaptureFramePool,
    state: &mut State,
) -> Result<(), MediaError> {
    let frame = pool.TryGetNextFrame().map_err(failed)?;
    let size = frame.ContentSize().map_err(failed)?;
    if (size.Width, size.Height) != state.pool_size && size.Width > 0 && size.Height > 0 {
        // The window or monitor changed size: the next frames come at the new one.
        state.pool_size = (size.Width, size.Height);
        pool.Recreate(
            &state.gpu.winrt,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )
        .map_err(failed)?;
    }
    let now = Instant::now();
    let surface = frame.Surface().map_err(failed)?;
    let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(failed)?;
    // SAFETY: the surface is a Direct3D 11 texture; it is copied to a staging texture that is
    // mapped for reading and unmapped before returning.
    unsafe {
        let texture: ID3D11Texture2D = access.GetInterface().map_err(failed)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        let staging = state.staging(&desc)?;
        state.gpu.context.CopyResource(&staging, &texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        state
            .gpu
            .context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(failed)?;
        let (w, h) = (
            desc.Width.min(u32::try_from(size.Width).unwrap_or(0)),
            desc.Height.min(u32::try_from(size.Height).unwrap_or(0)),
        );
        let stride = mapped.RowPitch as usize;
        let len = stride * desc.Height as usize;
        let data = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), len);
        // Only now, with the pixels in hand: a frame that failed before this used up neither the
        // kept frame nor the time slot.
        let verdict = state.throttle.verdict(now);
        if let Verdict::Later(ticket) = verdict {
            let raw = RawFrame {
                data: data.to_vec(),
                stride,
                width: w,
                height: h,
            };
            state.gpu.context.Unmap(&staging, 0);
            state.throttle.keep(ticket, raw);
            return Ok(());
        }
        let converted = bgra_to_i420(data, stride, w, h);
        state.gpu.context.Unmap(&staging, 0);
        if let (Verdict::Now(ticket), Some(f)) = (verdict, converted) {
            state.throttle.deliver_now(ticket, now, f);
        }
    }
    Ok(())
}

/// A running capture; dropping it stops the frames (and waits for the one in progress).
struct Capture {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    token: i64,
    item: GraphicsCaptureItem,
    closed_token: i64,
    stopped: Arc<AtomicBool>,
    state: Arc<Mutex<AssertSend<State>>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        let _ = self.item.RemoveClosed(self.closed_token);
        let _ = self.pool.RemoveFrameArrived(self.token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
        // A frame being handled holds the state: wait for it, so the sink is quiet after this.
        drop(self.state.lock());
    }
}

fn start(
    item: &GraphicsCaptureItem,
    options: ScreenOptions,
    sink: VideoSink,
) -> Result<Stream, MediaError> {
    let gpu = gpu()?;
    let ended = EndSignal::default();
    let size = item.Size().map_err(failed)?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &gpu.winrt,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        2,
        size,
    )
    .map_err(failed)?;
    let session = pool.CreateCaptureSession(item).map_err(failed)?;
    // Older Windows 10 builds lack these: the share then has the cursor and the yellow border.
    let _ = session.SetIsCursorCaptureEnabled(options.cursor);
    let _ = session.SetIsBorderRequired(false);
    let stopped = Arc::new(AtomicBool::new(false));
    let state = Arc::new(Mutex::new(AssertSend(State {
        gpu,
        staging: None,
        pool_size: (size.Width, size.Height),
        throttle: {
            Throttle::new(
                options.fps,
                |raw: RawFrame| bgra_to_i420(&raw.data, raw.stride, raw.width, raw.height),
                move |f| sink(f),
            )
        },
    })));
    let (st, stop) = (state.clone(), stopped.clone());
    let token = pool
        .FrameArrived(&windows::Foundation::TypedEventHandler::new(
            move |p: windows::core::Ref<'_, Direct3D11CaptureFramePool>, _| {
                if stop.load(Ordering::SeqCst) {
                    return Ok(());
                }
                if let (Some(p), Ok(mut s)) = (p.as_ref(), st.lock())
                    && let Err(e) = on_frame(p, &mut s.0)
                {
                    tracing::debug!("screen frame: {e}");
                }
                Ok(())
            },
        ))
        .map_err(failed)?;
    // The shared window was closed (or the monitor went away): no more frames come; the engine
    // ends the share and tells the user.
    let end = ended.clone();
    let closed_token = item
        .Closed(&windows::Foundation::TypedEventHandler::new(
            move |_: windows::core::Ref<'_, GraphicsCaptureItem>,
                  _: windows::core::Ref<'_, IInspectable>| {
                *end.lock().unwrap() = Some("The shared window was closed.".to_owned());
                Ok(())
            },
        ))
        .map_err(failed)?;
    session.StartCapture().map_err(failed)?;
    Ok(Stream::with_end(
        AssertSend(Capture {
            pool,
            session,
            token,
            item: item.clone(),
            closed_token,
            stopped,
            state,
        }),
        ended,
    ))
}

impl ScreenBackend for WgcScreen {
    fn open(
        &self,
        options: ScreenOptions,
        sink: VideoSink,
    ) -> BoxFuture<'static, Result<Stream, MediaError>> {
        Box::pin(async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            // WinRT objects are agile enough to be made on a thread of ours and used anywhere.
            std::thread::spawn(move || {
                super::init_com();
                let item = match options.source {
                    ScreenSource::Monitor => primary_monitor(),
                    ScreenSource::Any | ScreenSource::Window => pick(),
                };
                let _ = tx.send(item.and_then(|item| start(&item, options, sink)));
            });
            rx.await.map_err(|_| failed("screen capture thread died"))?
        })
    }

    fn open_audio(&self, sink: AudioSink) -> Result<Stream, MediaError> {
        CpalAudio.open_loopback(sink)
    }
}
