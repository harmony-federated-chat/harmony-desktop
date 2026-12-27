// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Windows: the camera through Media Foundation ([`camera`]) and screen and window share
//! through Windows.Graphics.Capture ([`screen`]), with WASAPI loopback (through cpal) as the
//! share's system audio. Microphone and speakers are [`crate::cpal_audio::CpalAudio`] (WASAPI).
//! Libopus, libvpx and WebRTC's AudioProcessing are the same builds as on Linux
//! (`native_codecs`, `native_apm`), cross-built with mingw or built by MSVC.

// FFI to COM and WinRT: raw pointer out-parameters and C integer casts are the API.
#![allow(
    unsafe_code,
    clippy::borrow_as_ptr,
    clippy::ref_as_ptr,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]

pub mod camera;
pub mod screen;
pub mod shell;

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

/// Joins the thread to the multithreaded COM apartment (idempotent per thread; a thread that
/// already chose another apartment keeps it, which is fine for our uses).
pub(crate) fn init_com() {
    // SAFETY: plain COM initialisation of the calling thread; its result only says whether
    // this call changed anything.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// Moves a COM or WinRT object to another thread. The objects this module shares between
/// threads are free-threaded (WinRT capture objects, a Direct3D 11 device made without
/// `D3D11_CREATE_DEVICE_SINGLETHREADED`); the device context is only used under a mutex.
pub(crate) struct AssertSend<T>(pub T);

// SAFETY: see the type's documentation.
unsafe impl<T> Send for AssertSend<T> {}

/// Sets the process's AppUserModelID (what toast notifications of an unpackaged app are shown
/// under). Safe wrapper for the desktop, which forbids unsafe code.
pub fn set_app_id(id: &str) {
    let id = windows::core::HSTRING::from(id);
    // SAFETY: `id` is a valid string for the call.
    let _ = unsafe { windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(&id) };
}
