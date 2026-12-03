// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Harmony desktop client. Today it runs on mock data only (`--mock` or
//! `HARMONY_DESKTOP_MOCK=1`); the real protocol backend plugs in behind [`backend::Backend`].

// UI code is long and literal-heavy by nature (colours, layouts); these pedantic lints add noise only.
#![allow(
    clippy::unreadable_literal,
    clippy::too_many_lines,
    clippy::collapsible_if,
    clippy::items_after_statements,
    clippy::needless_lifetimes,
    clippy::unused_self,
    clippy::map_unwrap_or,
    clippy::cast_possible_wrap,
    clippy::elidable_lifetime_names,
    clippy::assert_is_empty,
    clippy::single_match
)]

mod app;
mod backend;
mod mock;
mod state;
mod theme;
mod view;

use std::sync::Arc;

use iced::{Size, window};

use crate::app::App;
use crate::backend::Backend;

fn mock_requested() -> bool {
    std::env::args().skip(1).any(|a| a == "--mock")
        || std::env::var("HARMONY_DESKTOP_MOCK").is_ok_and(|v| !v.is_empty() && v != "0")
}

fn main() -> iced::Result {
    if std::env::args().skip(1).any(|a| a == "--help" || a == "-h") {
        println!(
            "harmony-desktop [--mock]\n\n  --mock   use built-in demo data (or set HARMONY_DESKTOP_MOCK=1)"
        );
        return Ok(());
    }
    if !mock_requested() {
        eprintln!(
            "harmony-desktop: no real backend yet. Run with --mock or HARMONY_DESKTOP_MOCK=1."
        );
        std::process::exit(2);
    }
    let backend: Arc<dyn Backend> = Arc::new(mock::MockBackend::new());
    iced::application(
        move || App::boot(Arc::clone(&backend)),
        App::update,
        view::view,
    )
    .title(App::title)
    .theme(App::theme)
    .subscription(App::subscription)
    .window(window::Settings {
        size: Size::new(1280.0, 800.0),
        min_size: Some(Size::new(760.0, 480.0)),
        platform_specific: window::settings::PlatformSpecific {
            application_id: "harmony-desktop".to_owned(),
            ..Default::default()
        },
        ..window::Settings::default()
    })
    .antialiasing(true)
    .run()
}
