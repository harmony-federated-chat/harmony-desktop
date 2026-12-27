// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The program on disk: which file this install is, putting a new one in its place so that a
//! working app is there after every step, and starting it.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};

use super::manifest;

/// The argument a program gets that was started to take over after an update.
pub const AFTER_UPDATE: &str = "--after-update";
/// How long the new program may take to say that it runs.
pub const START_WAIT: Duration = Duration::from_secs(30);
/// How long the new program waits for the old one to end.
const END_WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    AppImage,
    Windows,
    Linux,
    /// Cannot replace itself.
    Flatpak,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    pub kind: Kind,
    /// The file that is replaced.
    pub path: PathBuf,
}

/// What the process knows about where it came from.
#[derive(Debug, Default)]
pub struct Surroundings {
    pub windows: bool,
    pub exe: PathBuf,
    /// `$APPIMAGE` and `$APPDIR`, which the AppImage runtime sets.
    pub appimage: Option<PathBuf>,
    pub appdir: Option<PathBuf>,
    pub flatpak_info: bool,
}

impl Kind {
    pub fn in_manifest(self) -> &'static str {
        match self {
            Self::AppImage => manifest::APPIMAGE,
            Self::Windows => manifest::WINDOWS,
            Self::Linux => manifest::LINUX,
            Self::Flatpak => manifest::FLATPAK,
        }
    }
}

/// A symlink is followed, so that the file behind it is replaced and the link stays.
fn behind_links(path: &Path) -> PathBuf {
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
        fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
    } else {
        path.to_owned()
    }
}

pub fn detect(at: &Surroundings) -> Install {
    let install = |kind, path: &Path| Install {
        kind,
        path: behind_links(path),
    };
    if at.windows {
        return install(Kind::Windows, &at.exe);
    }
    if at.flatpak_info {
        return install(Kind::Flatpak, &at.exe);
    }
    // A program started from inside some other AppImage inherits its variables: only one that
    // runs from the mounted folder is the AppImage.
    // The program's own path has no symlinks in it; the variable may.
    let appdir = at.appdir.as_ref();
    let appdir = appdir.map(|d| fs::canonicalize(d).unwrap_or_else(|_| d.clone()));
    match (&at.appimage, appdir) {
        (Some(file), Some(dir)) if at.exe.starts_with(&dir) && file.is_file() => {
            install(Kind::AppImage, file)
        }
        _ => install(Kind::Linux, &at.exe),
    }
}

/// This process's install. `None` where no file is offered for it (macOS, other processors).
/// Call at the start: after a swap the system names the running program differently.
pub fn this() -> Option<Install> {
    let supported = cfg!(all(
        target_arch = "x86_64",
        any(target_os = "linux", target_os = "windows")
    ));
    if !supported {
        return None;
    }
    let path = |name| std::env::var_os(name).map(PathBuf::from);
    Some(detect(&Surroundings {
        windows: cfg!(windows),
        exe: std::env::current_exe().ok()?,
        appimage: path("APPIMAGE"),
        appdir: path("APPDIR"),
        flatpak_info: Path::new("/.flatpak-info").exists(),
    }))
}

/// `name` beside `path`: `<before><its name><after>`.
fn beside(path: &Path, before: &str, after: &str) -> PathBuf {
    let mut name = std::ffi::OsString::from(before);
    name.push(path.file_name().unwrap_or_default());
    name.push(after);
    path.with_file_name(name)
}

/// Where the download lands.
pub fn new_path(target: &Path) -> PathBuf {
    beside(target, ".", ".new")
}

/// The program before the update; no dot, so that it can be found and started by hand.
pub fn old_path(target: &Path) -> PathBuf {
    beside(target, "", ".old")
}

fn started_path(target: &Path) -> PathBuf {
    beside(target, ".", ".started")
}

/// Held while one process downloads and swaps. The system lets go of it when the process ends.
#[derive(Debug)]
pub struct Lock(#[allow(dead_code)] File);

/// `Ok(None)`: another process holds it.
pub fn lock(file: &Path) -> io::Result<Option<Lock>> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(file)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Lock(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Whether what lies at `path` is exactly the signed file.
pub fn is_file(path: &Path, size: u64, sha256: &str) -> bool {
    let check = || -> io::Result<bool> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.len() != size {
            return Ok(false);
        }
        let mut file = File::open(path)?.take(size + 1);
        let mut hasher = Sha256::new();
        let mut chunk = vec![0; 1 << 16];
        loop {
            let read = file.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            hasher.update(&chunk[..read]);
        }
        Ok(manifest::hex(&hasher.finalize()) == sha256)
    };
    check().unwrap_or(false)
}

/// How a system lets a running program be replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Unix: the old one gets a second name, then the new one is renamed over it. There is a
    /// whole program under its name at every moment.
    Over,
    /// Windows: a running program cannot be replaced, only renamed. Between the two renames the
    /// old one is there as `.old` only.
    Aside,
}

impl Style {
    pub const HERE: Self = if cfg!(windows) {
        Self::Aside
    } else {
        Self::Over
    };
}

/// The points after which a test cuts the power.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Checked,
    Cleared,
    Kept,
    Placed,
}

#[derive(Debug)]
pub enum SwapError {
    /// The downloaded file is not the signed one (any more).
    NotTheFile,
    Io(io::Error),
}

impl From<io::Error> for SwapError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Puts `new_path(target)` in the place of `target`, which stays as `old_path(target)`.
/// `after` is told each step and can stop there.
pub fn swap(
    target: &Path,
    size: u64,
    sha256: &str,
    style: Style,
    after: &mut dyn FnMut(Step) -> io::Result<()>,
) -> Result<(), SwapError> {
    let (new, old) = (new_path(target), old_path(target));
    if !is_file(&new, size, sha256) {
        let _ = fs::remove_file(&new);
        return Err(SwapError::NotTheFile);
    }
    after(Step::Checked)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(target)?.permissions().mode() & 0o777;
        fs::set_permissions(&new, fs::Permissions::from_mode(mode | 0o700))?;
    }
    clear_old(&old)?;
    after(Step::Cleared)?;
    match style {
        Style::Over => {
            // Some file systems have no second names.
            if fs::hard_link(target, &old).is_err() {
                fs::copy(target, &old)?;
            }
            after(Step::Kept)?;
            fs::rename(&new, target)?;
        }
        Style::Aside => {
            fs::rename(target, &old)?;
            after(Step::Kept)?;
            if let Err(e) = fs::rename(&new, target) {
                fs::rename(&old, target)?;
                return Err(e.into());
            }
        }
    }
    sync_dir(target);
    after(Step::Placed)?;
    Ok(())
}

/// Makes room for the next `.old`. On Windows one that still runs cannot be deleted, only moved.
fn clear_old(old: &Path) -> io::Result<()> {
    match fs::remove_file(old) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            let time = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis());
            fs::rename(old, beside(old, "", &format!(".{time}"))).map_err(|_| e)
        }
    }
}

/// The renames are on the disk when this returns, where the system can say so.
fn sync_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let _ = File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Puts the old program back.
pub fn roll_back(target: &Path) -> io::Result<()> {
    fs::rename(old_path(target), target)?;
    sync_dir(target);
    Ok(())
}

/// Removes what an update leaves. Only for a program that has started, and under the lock.
pub fn clean(target: &Path) {
    let _ = fs::remove_file(new_path(target));
    let _ = fs::remove_file(started_path(target));
    let old = old_path(target);
    let _ = fs::remove_file(&old);
    // Those moved aside because they still ran.
    let (Some(dir), Some(name)) = (target.parent(), old.file_name().and_then(|n| n.to_str()))
    else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.file_name();
        let time = file.to_str().and_then(|f| f.strip_prefix(name));
        if time
            .and_then(|t| t.strip_prefix('.'))
            .is_some_and(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Starts `target` to take over and waits until it says that it runs. It then waits for this
/// process to end, which closes the returned pipe: keep it open until then.
pub fn start(target: &Path, args: &[String], wait: Duration) -> io::Result<ChildStdin> {
    let started = started_path(target);
    let _ = fs::remove_file(&started);
    let mut command = Command::new(target);
    command
        .args(args.iter().filter(|a| *a != AFTER_UPDATE))
        .arg(AFTER_UPDATE)
        .stdin(Stdio::piped());
    // The AppImage runtime sets its own.
    for name in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
        command.env_remove(name);
    }
    // Linux refuses to run a file that some process still has open for writing, which a fork
    // elsewhere in this program can bring about for a moment.
    let mut tries = 0;
    let mut child = loop {
        match command.spawn() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && tries < 40 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            child => break child?,
        }
    };
    let ran = await_start(&mut child, &started, wait);
    let _ = fs::remove_file(&started);
    match (ran, child.stdin.take()) {
        (Ok(()), Some(pipe)) => Ok(pipe),
        (ran, _) => {
            // Our own child, which never said that it runs.
            let _ = child.kill();
            let _ = child.wait();
            Err(ran.err().unwrap_or_else(|| io::Error::other("no pipe")))
        }
    }
}

fn await_start(child: &mut Child, started: &Path, wait: Duration) -> io::Result<()> {
    let until = Instant::now() + wait;
    loop {
        if started.exists() {
            return Ok(());
        }
        if child.try_wait()?.is_some() {
            return Err(io::Error::other("the new program ended at once"));
        }
        if Instant::now() > until {
            return Err(io::Error::other("the new program did not start"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The new program's side of [`start`]: says that it runs, then waits for the old one to end,
/// which holds the profile until then. Call before anything that the old one has open.
pub fn take_over(target: &Path) {
    if File::create(started_path(target)).is_err() {
        return;
    }
    let (ended, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
        let _ = ended.send(());
    });
    let _ = wait.recv_timeout(END_WAIT);
}

#[cfg(test)]
mod tests;
