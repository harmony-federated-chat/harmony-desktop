// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! "Start Harmony when I sign in to this computer". The system holds the state and is asked for
//! it each time; only the Flatpak's portal cannot be asked (see [`Portal`]).

use std::ffi::OsString;
use std::future::{Future, ready};
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::update::install::{Install, Kind};

/// The option of a start at sign-in: the window starts minimised.
pub const MINIMIZED: &str = "--minimized";

pub type Done = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

/// The system's list of programs started at sign-in, as far as Harmony is concerned.
pub trait Autostart: Send + Sync + std::fmt::Debug {
    fn enabled(&self) -> Result<bool, String>;
    fn set(&self, on: bool) -> Done;
    /// At the start of the app: an entry that is on but names a program that is no longer there
    /// (moved, renamed) is pointed here. One that still works is left, whoever starts.
    fn correct(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The switch of the mock app and of tests.
#[derive(Debug, Default)]
pub struct Fake(pub AtomicBool);

impl Autostart for Fake {
    fn enabled(&self) -> Result<bool, String> {
        Ok(self.0.load(Ordering::SeqCst))
    }

    fn set(&self, on: bool) -> Done {
        self.0.store(on, Ordering::SeqCst);
        Box::pin(ready(Ok(())))
    }
}

/// What the switch shows.
#[derive(Debug, Default)]
pub struct Ui {
    /// `None`: there is no switch (macOS, another profile than the default).
    pub system: Option<Arc<dyn Autostart>>,
    pub on: bool,
    pub busy: bool,
    pub problem: Option<&'static str>,
    /// This start was one at sign-in.
    pub minimized: bool,
}

#[derive(Debug, Clone)]
pub enum AutostartMsg {
    Set(bool),
    Done(bool, Result<(), String>),
}

impl From<AutostartMsg> for crate::app::Msg {
    fn from(m: AutostartMsg) -> Self {
        Self::Autostart(m)
    }
}

#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
/// The desktop entry in the user's autostart folder (Linux).
#[derive(Debug)]
pub struct Desktop {
    pub file: PathBuf,
    pub program: PathBuf,
}

#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
impl Desktop {
    /// `xdg` is `$XDG_CONFIG_HOME`, `home` is `$HOME`.
    pub fn new(xdg: Option<OsString>, home: Option<OsString>, program: PathBuf) -> Option<Self> {
        let absolute = |v: Option<OsString>| v.map(PathBuf::from).filter(|p| p.is_absolute());
        let config = absolute(xdg).or_else(|| absolute(home).map(|h| h.join(".config")))?;
        Some(Self {
            file: config.join("autostart/harmony-desktop.desktop"),
            program,
        })
    }
}

#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
impl Desktop {
    fn read(&self) -> Result<Option<String>, String> {
        match std::fs::read_to_string(&self.file) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
/// The value of `key` in the `[Desktop Entry]` group.
fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .map(str::trim)
        .skip_while(|l| *l != "[Desktop Entry]")
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .filter_map(|l| l.split_once('='))
        .find_map(|(k, v)| (k.trim_end() == key).then(|| v.trim_start()))
}

#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn entry_on(text: &str) -> bool {
    value(text, "Hidden") != Some("true")
        && value(text, "X-GNOME-Autostart-enabled") != Some("false")
}

#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
/// The `Exec` line: the program quoted as an argument, then escaped as any string value.
fn exec_line(program: &Path) -> Result<String, String> {
    let path = program
        .to_str()
        .filter(|p| !p.contains(['\n', '\r']))
        .ok_or("the program's path cannot be written into a desktop entry")?;
    let mut quoted = String::new();
    for c in path.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
        if c == '%' {
            quoted.push('%');
        }
    }
    let quoted = quoted.replace('\\', "\\\\");
    Ok(format!("Exec=\"{quoted}\" {MINIMIZED}"))
}

#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn entry(program: &Path) -> Result<String, String> {
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Harmony\n{}\nIcon=harmony-desktop\nTerminal=false\n",
        exec_line(program)?
    ))
}

/// A new file renamed over the old one, so that there is never half an entry.
fn write_atomically(file: &Path, text: &str) -> Result<(), String> {
    let write = || -> io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut new = file.as_os_str().to_owned();
        new.push(".new");
        let new = PathBuf::from(new);
        std::fs::write(&new, text)?;
        std::fs::rename(&new, file)
    };
    write().map_err(|e| e.to_string())
}

impl Autostart for Desktop {
    fn enabled(&self) -> Result<bool, String> {
        Ok(self.read()?.is_some_and(|text| entry_on(&text)))
    }

    fn set(&self, on: bool) -> Done {
        let result = if on {
            entry(&self.program).and_then(|text| write_atomically(&self.file, &text))
        } else {
            match std::fs::remove_file(&self.file) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            }
        };
        Box::pin(ready(result))
    }

    fn correct(&self) -> Result<(), String> {
        let Some(text) = self.read()?.filter(|text| entry_on(text)) else {
            return Ok(());
        };
        let Some(exec) = value(&text, "Exec") else {
            return Ok(());
        };
        let named = PathBuf::from(entry_program(exec));
        // A bare name is looked up in the search path, which is not ours to judge.
        if !named.is_absolute() || still_there(&named) {
            return Ok(());
        }
        let line = exec_line(&self.program)?;
        // Only that line: what else somebody wrote into the entry stays.
        let text: String = text
            .lines()
            .map(|l| match l.split_once('=') {
                Some((key, _)) if key.trim() == "Exec" => format!("{line}\n"),
                _ => format!("{l}\n"),
            })
            .collect();
        write_atomically(&self.file, &text)
    }
}

#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
/// The program the value of an `Exec` line starts.
fn entry_program(exec: &str) -> String {
    // The escapes of a string value first, then those of a quoted argument.
    let mut plain = String::new();
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            plain.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => plain.push(' '),
            Some('n') => plain.push('\n'),
            Some('t') => plain.push('\t'),
            Some('r') => plain.push('\r'),
            Some(other) => plain.push(other),
            None => {}
        }
    }
    let mut program = String::new();
    if let Some(quoted) = plain.strip_prefix('"') {
        let mut chars = quoted.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => program.extend(chars.next()),
                c => program.push(c),
            }
        }
    } else {
        program.extend(plain.split_whitespace().next());
    }
    program.replace("%%", "%")
}

/// At the start of the app. Only a released build (one that carries its build time) corrects an
/// entry: a development build never takes one over.
pub fn correct_at_start(system: &dyn Autostart, built: Option<u64>) -> Result<(), String> {
    if built.is_none() {
        return Ok(());
    }
    system.correct()
}

/// Whether the program is there, or cannot be told not to be.
fn still_there(program: &Path) -> bool {
    program.try_exists().unwrap_or(true)
}

// Built everywhere so that the tests run it, used on Windows.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
/// The registry values of one user that the Windows switch reads and writes.
pub trait Registry: Send + Sync + std::fmt::Debug {
    /// `Harmony` under `...\CurrentVersion\Run`.
    fn run(&self) -> io::Result<Option<String>>;
    fn set_run(&self, command: &str) -> io::Result<()>;
    fn delete_run(&self) -> io::Result<()>;
    /// `Harmony` under `...\Explorer\StartupApproved\Run`, written by Task Manager.
    fn approved(&self) -> io::Result<Option<Vec<u8>>>;
    fn delete_approved(&self) -> io::Result<()>;
}

// Built everywhere so that the tests run it, used on Windows.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Debug)]
pub struct Windows<R> {
    pub registry: R,
    pub program: PathBuf,
}

// Built everywhere so that the tests run it, used on Windows.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
/// The command of the `Run` value.
pub fn command_line(program: &Path) -> String {
    format!("\"{}\" {MINIMIZED}", program.display())
}

// Built everywhere so that the tests run it, used on Windows.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
/// The program a command of the `Run` value starts.
pub fn program_of(command: &str) -> &str {
    match command.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        None => command
            .strip_suffix(MINIMIZED)
            .unwrap_or(command)
            .trim_end(),
    }
}

// Built everywhere so that the tests run it, used on Windows.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
/// Whether a `StartupApproved` value says that the entry was turned off.
pub fn turned_off(value: &[u8]) -> bool {
    value.first().is_some_and(|b| b % 2 == 1)
}

impl<R: Registry> Autostart for Windows<R> {
    fn enabled(&self) -> Result<bool, String> {
        let read = || -> io::Result<bool> {
            Ok(self.registry.run()?.is_some()
                && !self.registry.approved()?.is_some_and(|v| turned_off(&v)))
        };
        read().map_err(|e| e.to_string())
    }

    fn set(&self, on: bool) -> Done {
        let write = || -> io::Result<()> {
            if !on {
                return self.registry.delete_run();
            }
            self.registry.set_run(&command_line(&self.program))?;
            if self.registry.approved()?.is_some_and(|v| turned_off(&v)) {
                self.registry.delete_approved()?;
            }
            Ok(())
        };
        Box::pin(ready(write().map_err(|e| e.to_string())))
    }

    fn correct(&self) -> Result<(), String> {
        if !self.enabled()? {
            return Ok(());
        }
        let command = self.registry.run().map_err(|e| e.to_string())?;
        if command.is_some_and(|c| !still_there(Path::new(program_of(&c)))) {
            let new = command_line(&self.program);
            self.registry.set_run(&new).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
/// The Flatpak's switch, through the Background portal. The portal cannot be asked what holds
/// now, so its last answer is kept in `answer`: the one place where the state is a copy of ours,
/// which does not see a change made in the system's settings.
#[derive(Debug)]
pub struct Portal {
    pub answer: PathBuf,
}

#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
impl Portal {
    fn last(answer: &Path) -> Result<bool, String> {
        match std::fs::read_to_string(answer) {
            Ok(text) => Ok(text.trim() == "on"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }

    /// What to keep of the portal's answer.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn settle(answer: &Path, said: Result<bool, ashpd::Error>) -> Result<(), String> {
        match said {
            Ok(on) => Self::remember(answer, on),
            // Denied or closed by the user: Harmony is not started.
            Err(ashpd::Error::Response(_)) => Self::remember(answer, false),
            Err(e) => Err(e.to_string()),
        }
    }

    fn remember(answer: &Path, on: bool) -> Result<(), String> {
        write_atomically(answer, if on { "on\n" } else { "off\n" })
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Autostart for Portal {
    fn enabled(&self) -> Result<bool, String> {
        Self::last(&self.answer)
    }

    fn set(&self, on: bool) -> Done {
        use ashpd::desktop::background::Background;
        let answer = self.answer.clone();
        Box::pin(async move {
            let said = Background::request()
                .reason("Start Harmony when you sign in")
                .auto_start(on)
                .command(["harmony-desktop", MINIMIZED])
                .send()
                .await
                .and_then(|request| request.response())
                .map(|asked| asked.auto_start());
            Self::settle(&answer, said)
        })
    }
}

#[cfg(windows)]
#[derive(Debug)]
pub struct UserRegistry;

#[cfg(windows)]
mod user_registry {
    use std::io;

    use harmony_media::windows::shell::{delete_user_value, set_user_text, user_value};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    const NAME: &str = "Harmony";

    impl super::Registry for super::UserRegistry {
        fn run(&self) -> io::Result<Option<String>> {
            Ok(user_value(RUN, NAME)?.map(|bytes| {
                let wide: Vec<u16> = bytes
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .take_while(|c| *c != 0)
                    .collect();
                String::from_utf16_lossy(&wide)
            }))
        }
        fn set_run(&self, command: &str) -> io::Result<()> {
            set_user_text(RUN, NAME, command)
        }
        fn delete_run(&self) -> io::Result<()> {
            delete_user_value(RUN, NAME)
        }
        fn approved(&self) -> io::Result<Option<Vec<u8>>> {
            user_value(APPROVED, NAME)
        }
        fn delete_approved(&self) -> io::Result<()> {
            delete_user_value(APPROVED, NAME)
        }
    }
}

/// The switch of this install. `data` is the folder of the default profile. `None` on macOS.
#[cfg_attr(windows, allow(unused_variables))]
pub fn system(install: Install, data: &Path) -> Option<Arc<dyn Autostart>> {
    match install.kind {
        #[cfg(all(unix, not(target_os = "macos")))]
        Kind::Flatpak => Some(Arc::new(Portal {
            answer: data.join("autostart-portal"),
        })),
        #[cfg(all(unix, not(target_os = "macos")))]
        Kind::Linux | Kind::AppImage => {
            let env = |name| std::env::var_os(name);
            let desktop = Desktop::new(env("XDG_CONFIG_HOME"), env("HOME"), install.path)?;
            Some(Arc::new(desktop))
        }
        #[cfg(windows)]
        Kind::Windows => Some(Arc::new(Windows {
            registry: UserRegistry,
            program: install.path,
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;

    use super::*;

    fn desktop(config: &Path, program: &str) -> Desktop {
        Desktop::new(Some(config.into()), None, program.into()).unwrap()
    }

    fn run(done: Done) -> Result<(), String> {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(done)
    }

    fn exec_of(d: &Desktop) -> String {
        let text = fs::read_to_string(&d.file).unwrap();
        let line = text.lines().find(|l| l.starts_with("Exec=")).unwrap();
        line.to_owned()
    }

    #[test]
    fn the_entry_is_in_the_config_folder() {
        let d = Desktop::new(None, Some("/h".into()), "/p".into()).unwrap();
        assert_eq!(
            d.file,
            Path::new("/h/.config/autostart/harmony-desktop.desktop")
        );
        // A relative $XDG_CONFIG_HOME counts as not set.
        let d = Desktop::new(Some("rel".into()), Some("/h".into()), "/p".into()).unwrap();
        assert!(d.file.starts_with("/h/.config"));
        assert!(Desktop::new(None, None, "/p".into()).is_none());
    }

    #[test]
    fn on_and_off_and_read() {
        let dir = tempfile::tempdir().unwrap();
        let d = desktop(dir.path(), "/opt/harmony-desktop");
        assert_eq!(d.enabled(), Ok(false));
        run(d.set(true)).unwrap();
        assert_eq!(d.enabled(), Ok(true));
        assert_eq!(exec_of(&d), "Exec=\"/opt/harmony-desktop\" --minimized");
        // Nothing of the writing stays behind.
        assert_eq!(
            fs::read_dir(dir.path().join("autostart")).unwrap().count(),
            1
        );
        run(d.set(false)).unwrap();
        assert_eq!(d.enabled(), Ok(false));
        assert!(!d.file.exists());
        run(d.set(false)).unwrap();
    }

    #[test]
    fn an_entry_turned_off_elsewhere_is_off_and_can_be_turned_on() {
        let dir = tempfile::tempdir().unwrap();
        let d = desktop(dir.path(), "/opt/h");
        for line in ["Hidden=true", "X-GNOME-Autostart-enabled=false"] {
            run(d.set(true)).unwrap();
            let text = fs::read_to_string(&d.file).unwrap();
            fs::write(&d.file, format!("{text}{line}\n")).unwrap();
            assert_eq!(d.enabled(), Ok(false), "{line}");
            run(d.set(true)).unwrap();
            assert_eq!(d.enabled(), Ok(true), "{line}");
        }
    }

    #[test]
    fn paths_are_quoted_by_the_rules_of_desktop_entries() {
        let dir = tempfile::tempdir().unwrap();
        for (program, exec) in [
            ("/a b/h", r#"Exec="/a b/h" --minimized"#),
            ("/100%/h", r#"Exec="/100%%/h" --minimized"#),
            (r#"/a"b/h"#, r#"Exec="/a\\"b/h" --minimized"#),
            (r"/a\b/h", r#"Exec="/a\\\\b/h" --minimized"#),
            ("/$x`y/h", r#"Exec="/\\$x\\`y/h" --minimized"#),
        ] {
            let d = desktop(dir.path(), program);
            run(d.set(true)).unwrap();
            assert_eq!(exec_of(&d), exec);
            assert_eq!(entry_program(&exec["Exec=".len()..]), program);
        }
        assert!(run(desktop(dir.path(), "/a\nb").set(true)).is_err());
    }

    #[test]
    fn an_appimage_is_started_by_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path().join("mount");
        let image = dir.path().join("Harmony.AppImage");
        fs::create_dir(&mount).unwrap();
        fs::write(&image, b"").unwrap();
        let install = crate::update::install::detect(&crate::update::install::Surroundings {
            exe: fs::canonicalize(&mount)
                .unwrap()
                .join("usr/bin/harmony-desktop"),
            appimage: Some(image.clone()),
            appdir: Some(mount),
            ..Default::default()
        });
        let d = desktop(dir.path(), install.path.to_str().unwrap());
        run(d.set(true)).unwrap();
        assert_eq!(
            exec_of(&d),
            format!("Exec=\"{}\" --minimized", image.display())
        );
    }

    #[test]
    fn an_entry_follows_a_program_that_moved_only_while_it_is_on() {
        let dir = tempfile::tempdir().unwrap();
        let old = desktop(dir.path(), "/old/h");
        let new = desktop(dir.path(), "/new/h");
        new.correct().unwrap();
        assert!(!new.file.exists());
        run(old.set(true)).unwrap();
        let text = fs::read_to_string(&old.file).unwrap() + "X-Mine=1\n";
        fs::write(&old.file, &text).unwrap();
        new.correct().unwrap();
        assert_eq!(exec_of(&new), "Exec=\"/new/h\" --minimized");
        assert!(fs::read_to_string(&new.file).unwrap().contains("X-Mine=1"));
        let off = fs::read_to_string(&new.file).unwrap() + "Hidden=true\n";
        fs::write(&new.file, &off).unwrap();
        old.correct().unwrap();
        assert_eq!(fs::read_to_string(&new.file).unwrap(), off);
        // A program that is still there keeps its entry: a development build takes nothing over.
        let there = dir.path().join("installed");
        fs::write(&there, b"").unwrap();
        let installed = desktop(dir.path(), there.to_str().unwrap());
        run(installed.set(true)).unwrap();
        new.correct().unwrap();
        assert_eq!(
            entry_program(&exec_of(&new)["Exec=".len()..]),
            installed.program.to_str().unwrap()
        );
    }

    #[test]
    fn a_development_build_takes_no_entry_over_even_one_that_is_broken() {
        let dir = tempfile::tempdir().unwrap();
        run(desktop(dir.path(), "/unmounted/h").set(true)).unwrap();
        let dev = desktop(dir.path(), "/dev/h");
        correct_at_start(&dev, None).unwrap();
        assert_eq!(exec_of(&dev), "Exec=\"/unmounted/h\" --minimized");
        correct_at_start(&dev, Some(1)).unwrap();
        assert_eq!(exec_of(&dev), "Exec=\"/dev/h\" --minimized");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_refusal_of_the_portal_leaves_the_switch_off() {
        use ashpd::desktop::ResponseError;
        let dir = tempfile::tempdir().unwrap();
        let answer = dir.path().join("answer");
        for refusal in [ResponseError::Cancelled, ResponseError::Other] {
            Portal::remember(&answer, true).unwrap();
            Portal::settle(&answer, Err(ashpd::Error::Response(refusal))).unwrap();
            assert_eq!(Portal::last(&answer), Ok(false));
        }
        Portal::settle(&answer, Ok(true)).unwrap();
        assert_eq!(Portal::last(&answer), Ok(true));
        // No answer at all says nothing about what holds.
        assert!(Portal::settle(&answer, Err(ashpd::Error::NoResponse)).is_err());
        assert_eq!(Portal::last(&answer), Ok(true));
    }

    #[derive(Debug, Default)]
    struct FakeRegistry {
        run: Mutex<Option<String>>,
        approved: Mutex<Option<Vec<u8>>>,
    }

    impl Registry for FakeRegistry {
        fn run(&self) -> io::Result<Option<String>> {
            Ok(self.run.lock().unwrap().clone())
        }
        fn set_run(&self, command: &str) -> io::Result<()> {
            *self.run.lock().unwrap() = Some(command.to_owned());
            Ok(())
        }
        fn delete_run(&self) -> io::Result<()> {
            *self.run.lock().unwrap() = None;
            Ok(())
        }
        fn approved(&self) -> io::Result<Option<Vec<u8>>> {
            Ok(self.approved.lock().unwrap().clone())
        }
        fn delete_approved(&self) -> io::Result<()> {
            *self.approved.lock().unwrap() = None;
            Ok(())
        }
    }

    #[test]
    fn the_windows_command_and_task_managers_byte() {
        let command = command_line(Path::new(r"C:\Program Files\H\harmony.exe"));
        assert_eq!(command, r#""C:\Program Files\H\harmony.exe" --minimized"#);
        assert_eq!(program_of(&command), r"C:\Program Files\H\harmony.exe");
        assert_eq!(program_of(r"C:\h.exe --minimized"), r"C:\h.exe");
        assert!(!turned_off(&[]));
        assert!(!turned_off(&[2, 0, 0]));
        assert!(!turned_off(&[6, 0, 0]));
        assert!(turned_off(&[3, 0, 0]));
    }

    #[test]
    fn the_windows_switch() {
        let windows = Windows {
            registry: FakeRegistry::default(),
            program: r"C:\new\h.exe".into(),
        };
        assert_eq!(windows.enabled(), Ok(false));
        windows.correct().unwrap();
        assert_eq!(windows.registry.run().unwrap(), None);
        run(windows.set(true)).unwrap();
        assert_eq!(windows.enabled(), Ok(true));
        // Turned off in Task Manager: off, and left alone by the start.
        *windows.registry.approved.lock().unwrap() = Some(vec![3, 0]);
        *windows.registry.run.lock().unwrap() = Some(r#""C:\old\h.exe" --minimized"#.into());
        assert_eq!(windows.enabled(), Ok(false));
        windows.correct().unwrap();
        assert!(windows.registry.run().unwrap().unwrap().contains("old"));
        run(windows.set(true)).unwrap();
        assert_eq!(windows.registry.approved().unwrap(), None);
        assert_eq!(windows.enabled(), Ok(true));
        *windows.registry.run.lock().unwrap() = Some(r#""C:\old\h.exe" --minimized"#.into());
        windows.correct().unwrap();
        assert_eq!(
            windows.registry.run().unwrap(),
            Some(command_line(Path::new(r"C:\new\h.exe")))
        );
        // A program that is still there keeps its value.
        let dir = tempfile::tempdir().unwrap();
        let there = dir.path().join("h.exe");
        fs::write(&there, b"").unwrap();
        *windows.registry.run.lock().unwrap() = Some(command_line(&there));
        windows.correct().unwrap();
        assert_eq!(windows.registry.run().unwrap(), Some(command_line(&there)));
        run(windows.set(false)).unwrap();
        assert_eq!(windows.enabled(), Ok(false));
    }

    #[test]
    fn the_portals_last_answer_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let answer = dir.path().join("default/autostart-portal");
        assert_eq!(Portal::last(&answer), Ok(false));
        Portal::remember(&answer, true).unwrap();
        assert_eq!(Portal::last(&answer), Ok(true));
        Portal::remember(&answer, false).unwrap();
        assert_eq!(Portal::last(&answer), Ok(false));
    }
}
