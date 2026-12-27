// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! What Windows needs of a program without a console window (release builds, see main.rs):
//! text for a terminal that started it, a message box when there is none, and a note of a crash,
//! which nobody would see otherwise. The Win32 calls are in [`harmony_media::windows::shell`].

use std::io::Write as _;
use std::path::Path;

/// A crash log that has reached this size starts over.
const CRASH_LOG_MAX: u64 = 64 * 1024;

/// One line of the crash log: when, which version, which thread and where in the code. Never
/// the panic's message, which may quote what the program was working on.
fn crash_line(time: u64, thread: &str, at: Option<(&str, u32, u32)>) -> String {
    let at = at.map_or_else(
        || "unknown".to_owned(),
        |(file, line, column)| format!("{file}:{line}:{column}"),
    );
    let version = env!("CARGO_PKG_VERSION");
    format!("time={time} version={version} thread={thread} at={at}\n")
}

fn append_crash(path: &Path, line: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let full = std::fs::metadata(path).is_ok_and(|m| m.len() >= CRASH_LOG_MAX);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!full)
        .truncate(full)
        .open(path)?;
    file.write_all(line.as_bytes())
}

/// Call first in `main`: takes up the console of the terminal that started the program, and
/// notes panics in `<data folder>/harmony-desktop/crash.log`.
#[cfg(windows)]
pub fn start() {
    use harmony_media::windows::shell;
    shell::attach_parent_console();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        let path = crate::real::data_home()
            .join("harmony-desktop")
            .join("crash.log");
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        let at = info.location().map(|l| (l.file(), l.line(), l.column()));
        let written = append_crash(&path, &crash_line(time, name, at));
        // A panic of the main thread ends the program: say so where nothing else would.
        if name == "main" && !shell::has_stderr() {
            let mut text = "Harmony stopped because of an internal error.".to_owned();
            if written.is_ok() {
                text = format!("{text}\n\nA note of it is in {}", path.display());
            }
            shell::message_box("Harmony", &text);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_line_says_where_and_no_more() {
        let line = crash_line(1_798_329_600, "main", Some(("src/app/mod.rs", 12, 5)));
        assert_eq!(
            line,
            format!(
                "time={} version={} thread=main at=src/app/mod.rs:12:5\n",
                1_798_329_600,
                env!("CARGO_PKG_VERSION")
            )
        );
        assert!(crash_line(0, "w", None).ends_with("thread=w at=unknown\n"));
    }

    #[test]
    fn the_crash_log_is_appended_to_and_stays_small() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new").join("crash.log");
        append_crash(&path, "one\n").unwrap();
        append_crash(&path, "two\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        std::fs::write(&path, vec![b'x'; CRASH_LOG_MAX as usize]).unwrap();
        append_crash(&path, "three\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "three\n");
    }
}
