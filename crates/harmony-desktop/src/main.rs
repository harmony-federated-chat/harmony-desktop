// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Harmony desktop client. The UI talks to a [`backend::Backend`]: the real one
//! ([`real::RealBackend`], sign-in through the browser and end-to-end encrypted chat) or the
//! demo data of `--mock`.

// A release build for Windows is a GUI program: no console window opens with it. Debug builds
// keep theirs. `winshell` takes care of what is printed.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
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
    clippy::single_match,
    clippy::struct_excessive_bools,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::doc_markdown
)]

mod account;
mod add_device;
mod app;
mod approval;
mod automation;
mod autostart;
mod backend;
mod callnotify;
mod calls;
mod callwatch;
mod chanlayout;
mod chanperms;
mod communitymenu;
mod compose_keys;
mod devices;
mod emoji_data;
#[cfg(test)]
mod emoji_tests;
mod emoji_usage;
mod expressions;
mod extras;
mod files;
mod fonts;
mod frames;
mod icons;
mod images;
mod integrations;
mod invite_card;
mod lanes;
mod mdview;
mod mock;
mod mock_admin;
mod mock_automation;
mod mock_threads;
mod mock_voice;
mod moderation;
mod msgactions;
mod navhistory;
mod notif;
mod operator;
#[cfg(test)]
mod operator_tests;
mod own_profile;
mod passkey_gate;
mod picker;
mod pins;
mod pointer;
mod prefs;
mod qr;
mod rail;
mod readers;
mod real;
mod receipts;
mod recent;
mod refresh;
mod richtext;
mod ringer;
mod roles;
mod search;
mod select;
mod servers;
#[cfg(test)]
mod servers_tests;
mod state;
mod status;
mod theme;
mod threads;
mod update;
mod usermenu;
mod view;
mod view_account;
mod view_add_device;
mod view_approval;
mod view_automation;
mod view_chanperms;
mod view_devices;
mod view_expressions;
mod view_extras;
mod view_integrations;
mod view_invite;
mod view_lanes;
mod view_moderation;
mod view_notif;
mod view_operator;
mod view_own;
mod view_profile;
mod view_readers;
mod view_receipts;
mod view_roles;
mod view_servers;
mod view_status;
mod view_threads;
mod view_usermenu;
mod view_voice;
mod voice;
mod waiting;
mod wayout;
#[cfg(any(windows, test))]
mod winshell;
mod write;
mod zoom;

use std::sync::Arc;

use iced::{Size, Task, window};

use crate::app::App;
use crate::backend::Backend;
use crate::picker::FilePicker;

#[derive(Debug)]
struct Args {
    mock: bool,
    enrol: bool,
    /// Started by the old program to take over after an update.
    after_update: bool,
    /// Started at sign-in to the computer.
    minimized: bool,
    profile: String,
    server: Option<String>,
}

const HELP: &str = "harmony-desktop [--profile NAME] [--server URL] [--mock]

  --profile NAME   keep this session apart from others (or set HARMONY_PROFILE); two profiles
                   run side by side as two users. Default: \"default\"
  --server URL     the server the sign-in screen starts with (or set HARMONY_SERVER).
                   Default: the one last signed in to, else none (`podman compose up` serves
                   one at localhost:8080, which is also what --enrol uses)
  --enrol          no window: turn the access token in HARMONY_HSAT into a session of this
                   profile (key, ID-Cert) and exit. For scripts that did the browser step
  --minimized      start with the window minimised (how a start at sign-in runs)
  --mock           use built-in demo data (or set HARMONY_DESKTOP_MOCK=1)

Sessions are kept in <data folder>/harmony-desktop/<profile>/ ($XDG_DATA_HOME on Linux), encrypted
with a key from the system keychain (Secret Service: KWallet, GNOME Keyring; Keychain on macOS;
Credential Manager on Windows). Without one they are stored as files
readable by you only, with a warning; HARMONY_KEYCHAIN=off skips the keychain on purpose. To trust a private certificate
authority (make fed-up), set HARMONY_EXTRA_CA_FILE to its PEM file.";

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        mock: env_nonempty("HARMONY_DESKTOP_MOCK").is_some_and(|v| v != "0"),
        enrol: false,
        after_update: false,
        minimized: false,
        profile: env_nonempty("HARMONY_PROFILE").unwrap_or_else(|| "default".to_owned()),
        server: env_nonempty("HARMONY_SERVER"),
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg, None),
        };
        let mut value = |name: &str| {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "--mock" => out.mock = true,
            autostart::MINIMIZED => out.minimized = true,
            "--enrol" => out.enrol = true,
            update::install::AFTER_UPDATE => out.after_update = true,
            "--profile" => out.profile = value("--profile")?,
            "--server" => out.server = Some(value("--server")?),
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(out)
}

/// Prints a line. On Windows a program started without a terminal (from Explorer or a shortcut)
/// has nowhere to print to: a message box shows it then.
fn say(text: &str, error: bool) {
    if error {
        eprintln!("{text}");
    } else {
        println!("{text}");
    }
    #[cfg(windows)]
    {
        use harmony_media::windows::shell;
        let seen = if error {
            shell::has_stderr()
        } else {
            shell::has_stdout()
        };
        if !seen {
            shell::message_box("Harmony", text);
        }
    }
}

/// The switch for starting at sign-in, for the default profile only. An entry that names the
/// program somewhere else is corrected on the way.
fn autostart_of(args: &Args) -> Option<Arc<dyn autostart::Autostart>> {
    if args.mock {
        return Some(Arc::new(autostart::Fake::default()));
    }
    if args.profile != "default" {
        return None;
    }
    let data = real::data_home().join("harmony-desktop").join("default");
    let system = autostart::system(update::install::here()?, &data)?;
    if let Err(e) = autostart::correct_at_start(&*system, app::build_time()) {
        eprintln!("harmony-desktop: warning: starting at sign-in: {e}");
    }
    Some(system)
}

/// `--enrol`: the browser step of a sign-in is done, this finishes it.
fn enrol(args: &Args) -> i32 {
    let Some(hsat) = env_nonempty("HARMONY_HSAT") else {
        eprintln!("harmony-desktop: --enrol needs the access token in HARMONY_HSAT");
        return 2;
    };
    let root = real::data_home().join("harmony-desktop");
    let backend = real::RealBackend::new(
        real::open_profile(&root, &args.profile),
        Some(args.server.as_deref().unwrap_or("http://localhost:8080")),
    );
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("harmony-desktop: {e}");
            return 1;
        }
    };
    let server = backend.default_server().unwrap_or_default();
    match runtime.block_on(backend.enrol_with_hsat(&server, &hsat)) {
        Ok(me) => {
            println!("signed in as {} in profile {}", me.handle, args.profile);
            0
        }
        Err(e) => {
            eprintln!("harmony-desktop: {e}");
            1
        }
    }
}

fn main() -> iced::Result {
    #[cfg(windows)]
    winshell::start();
    let given: Vec<String> = std::env::args().skip(1).collect();
    if given.iter().any(|a| a == "--help" || a == "-h") {
        say(HELP, false);
        return Ok(());
    }
    let args = match parse_args(given) {
        Ok(a) => a,
        Err(e) => {
            say(&format!("harmony-desktop: {e}\n\n{HELP}"), true);
            std::process::exit(2);
        }
    };
    if args.enrol {
        std::process::exit(enrol(&args));
    }
    let updater = (!args.mock)
        .then(|| app::Updater::this(&real::data_home().join("harmony-desktop")))
        .flatten();
    let autostart = autostart_of(&args);
    // Started by the old program: it holds the profile until it ends, which it does once this
    // one's window is open. A start that fails before that leaves the old one running.
    let handoff = args
        .after_update
        .then(update::install::this)
        .flatten()
        .map(|install| install.path);
    let backend: Arc<dyn Backend> = if args.mock {
        Arc::new(mock::MockBackend::new())
    } else {
        let root = real::data_home().join("harmony-desktop");
        let profile = real::open_profile(&root, &args.profile);
        prefs::set_dir(profile.dir().to_path_buf());
        Arc::new(real::RealBackend::new(profile, args.server.as_deref()))
    };
    let picker: Arc<dyn FilePicker> = match env_nonempty("HARMONY_DESKTOP_FAKE_PICK") {
        // A test hook: every file dialog "picks" this file (screenshots in a virtual display).
        Some(path) => Arc::new(picker::FixedPicker::always(path.into())),
        None => Arc::new(picker::PortalPicker),
    };
    // Calls and messages show system notifications (not in the mock: it has no D-Bus to talk to).
    let notifier: Arc<dyn callnotify::Notifier> = if args.mock {
        Arc::new(callnotify::Silent)
    } else {
        callnotify::system()
    };
    let quit_notifier = Arc::clone(&notifier);
    let result = iced::application(
        move || {
            let (mut app, task) = App::boot(Arc::clone(&backend), Arc::clone(&picker));
            app.notifier = Arc::clone(&notifier);
            app.updates.updater.clone_from(&updater);
            app.autostart.system.clone_from(&autostart);
            if args.minimized {
                app.starts_minimized();
            }
            app.handoff.clone_from(&handoff);
            let task = if app.handoff.is_some() {
                Task::none()
            } else {
                task
            };
            // The boot task runs once the window is open.
            let minimize = if args.minimized {
                window::latest().and_then(|id| window::minimize(id, true))
            } else {
                Task::none()
            };
            (app, Task::batch([task, minimize, app::screenshot_task()]))
        },
        App::update,
        view::view,
    )
    .font(fonts::TWEMOJI_BYTES)
    .font(fonts::INTER_REGULAR_BYTES)
    .font(fonts::INTER_SEMIBOLD_BYTES)
    .font(fonts::INTER_BOLD_BYTES)
    .font(fonts::NEWSREADER_REGULAR_BYTES)
    .font(fonts::NEWSREADER_MEDIUM_BYTES)
    .font(fonts::NEWSREADER_ITALIC_BYTES)
    .default_font(fonts::SANS)
    .title(App::title)
    .theme(App::theme)
    .subscription(App::subscription)
    .window(window::Settings {
        size: start_size(),
        min_size: Some(Size::new(760.0, 480.0)),
        icon: window::icon::from_rgba(
            include_bytes!("../assets/icons/app-icon-64.rgba").to_vec(),
            64,
            64,
        )
        .ok(),
        platform_specific: platform_window_settings(),
        // Where files are dropped through `harmony_drop`, the app closes itself (app/drops.rs).
        exit_on_close_request: cfg!(not(all(unix, not(target_os = "macos")))),
        ..window::Settings::default()
    })
    .antialiasing(true)
    .run();
    // A ring's notification does not outlive the app.
    quit_notifier.withdraw_all();
    // The window could not be opened or the event loop failed. Returning the error prints it;
    // without a terminal that goes nowhere.
    #[cfg(windows)]
    if let Err(e) = &result {
        if !harmony_media::windows::shell::has_stderr() {
            harmony_media::windows::shell::message_box(
                "Harmony",
                &format!("Harmony could not run: {e}"),
            );
        }
    }
    result
}

/// The window's first size; `HARMONY_DESKTOP_WINDOW=<width>x<height>` is a test hook for screenshots.
fn start_size() -> Size {
    let size = std::env::var("HARMONY_DESKTOP_WINDOW")
        .ok()
        .and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some(Size::new(w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or(Size::new(1280.0, 800.0));
    pointer::resized(size);
    size
}

/// The window class (the Wayland app id) that desktop entries match; other platforms have none.
#[cfg(all(unix, not(target_os = "macos")))]
fn platform_window_settings() -> window::settings::PlatformSpecific {
    window::settings::PlatformSpecific {
        application_id: app_id(std::env::var("HARMONY_APP_ID").ok()),
        ..Default::default()
    }
}

/// The window class: `harmony-desktop` unless packaging overrides it (the Flatpak sets
/// `HARMONY_APP_ID` to its app ID, which names its desktop entry and icon).
#[cfg(all(unix, not(target_os = "macos")))]
fn app_id(over: Option<String>) -> String {
    over.filter(|id| !id.is_empty())
        .unwrap_or_else(|| "harmony-desktop".to_owned())
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod app_id_tests {
    use super::app_id;

    #[test]
    fn the_app_id_defaults_and_can_be_overridden() {
        assert_eq!(app_id(None), "harmony-desktop");
        assert_eq!(app_id(Some(String::new())), "harmony-desktop");
        assert_eq!(
            app_id(Some("org.harmony.Harmony".into())),
            "org.harmony.Harmony"
        );
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn platform_window_settings() -> window::settings::PlatformSpecific {
    window::settings::PlatformSpecific::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        parse_args(args.iter().map(|a| (*a).to_owned()))
    }

    #[test]
    fn flags_set_profile_server_and_mock() {
        let a = parse(&["--profile", "alice", "--server=http://x:1", "--mock"]).unwrap();
        assert_eq!(a.profile, "alice");
        assert_eq!(a.server.as_deref(), Some("http://x:1"));
        assert!(a.mock);
    }

    #[test]
    fn a_start_at_sign_in_is_minimized() {
        assert!(!parse(&[]).unwrap().minimized);
        assert!(parse(&["--minimized"]).unwrap().minimized);
        assert!(HELP.contains("--minimized"));
    }

    #[test]
    fn missing_values_and_unknown_flags_are_errors() {
        assert!(parse(&["--profile"]).is_err());
        assert!(parse(&["--nope"]).unwrap_err().contains("--nope"));
    }
}
