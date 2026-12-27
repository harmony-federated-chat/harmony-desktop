// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Files dropped on the app's window under Wayland. winit 0.30 reports them on X11, Windows and
//! macOS only, so [`listen`] binds a `wl_data_device` of its own on the connection winit already
//! has, the way smithay-clipboard does for the clipboard. Everything runs on one thread, which
//! sleeps until the compositor, the drag's source or the end of the [`Listener`] wakes it.

#![cfg(all(unix, not(target_os = "macos")))]

mod display;
mod drag;
mod offer;

use std::io::PipeWriter;
use std::path::PathBuf;
use std::thread::JoinHandle;

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

/// What a drag over the window does. Positions are the window's own logical pixels: the
/// compositor measures them from the surface's corner, before any scaling and without the frame.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Files are held over the window, here.
    Over { x: f32, y: f32 },
    /// They left again, or the drag was cancelled.
    Left,
    /// They were let go, here.
    Dropped { x: f32, y: f32, what: Dropped },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dropped {
    /// Files and folders; other addresses in the drag are left out. Never empty.
    Files(Vec<PathBuf>),
    /// The key to ask the FileTransfer portal for the files with.
    Portal(String),
}

/// The thread that listens. Dropping it ends the thread and waits for it.
#[derive(Debug)]
pub struct Listener {
    /// Closing it wakes the thread.
    wake: Option<PipeWriter>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        drop(self.wake.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Listens for files dragged over `window`. `None` when it is not a Wayland window, or no thread
/// can be started. `sandboxed` says that paths of the host cannot be opened (Flatpak). `send` is
/// called on the listener's thread and must not wait.
///
/// The listener uses the window's connection to the compositor: **drop it before the event loop
/// ends**, which closes that connection.
pub fn listen<W>(
    window: &W,
    sandboxed: bool,
    send: impl FnMut(Event) + Send + 'static,
) -> Option<Listener>
where
    W: HasDisplayHandle + HasWindowHandle + ?Sized,
{
    let (connection, surface) = display::of(window)?;
    let (woken, wake) = std::io::pipe().ok()?;
    let thread = std::thread::Builder::new()
        .name("wayland-drop".into())
        .spawn(move || drag::run(connection, surface, sandboxed, &woken, send))
        .ok()?;
    Some(Listener {
        wake: Some(wake),
        thread: Some(thread),
    })
}
