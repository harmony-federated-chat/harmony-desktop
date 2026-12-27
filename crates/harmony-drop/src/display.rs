// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The one unsafe step: using winit's connection to the compositor, which the window only gives
//! as a raw pointer.

#![allow(unsafe_code)]

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::Connection;
use wayland_client::backend::Backend;

/// The window's connection, and the address of its `wl_surface`, to tell it from other surfaces
/// (it is only compared, never followed). `None` when it is not a Wayland window.
pub fn of<W>(window: &W) -> Option<(Connection, usize)>
where
    W: HasDisplayHandle + HasWindowHandle + ?Sized,
{
    let display = window.display_handle().ok()?;
    let handle = window.window_handle().ok()?;
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(handle)) =
        (display.as_raw(), handle.as_raw())
    else {
        return None;
    };
    // SAFETY: the display handle guarantees a valid `wl_display` while the window's event loop
    // lives, and `listen` asks its caller to end the listener, the only user of this connection,
    // before that. A backend for a foreign display never closes it. libwayland allows several
    // threads to read one connection, each with its own event queue.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    Some((
        Connection::from_backend(backend),
        handle.surface.as_ptr() as usize,
    ))
}
