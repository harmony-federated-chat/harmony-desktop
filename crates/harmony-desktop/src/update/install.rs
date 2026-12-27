// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The program on disk: which file this install is, putting a new one in its place so that a
//! working app is there after every step, and starting it.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};

use super::manifest;

/// The argument a program gets that was started to take over after an update.
pub const AFTER_UPDATE: &str = "--after-update";
/// How long the new program may take to say that it runs.
pub const START_WAIT: Duration = Duration::from_secs(30);
/// How long the new program waits for the old one to end.
const END_WAIT: Duration = Duration::from_secs(60);
/// How long a new program that said it runs is still watched: one whose window fails at its
/// first frames is not kept.
const SETTLE: Duration = Duration::from_secs(2);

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
    supported.then(here).flatten()
}

/// Where this process came from, on any system.
pub fn here() -> Option<Install> {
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

/// The program before the update, where nothing else has that name; no dot, so that it can be
/// found and started by hand.
#[cfg(test)]
pub fn old_path(target: &Path) -> PathBuf {
    old_name(target, 1)
}

/// The `n`th name for the old program. Windows starts only what ends in `.exe`.
fn old_name(target: &Path, n: u32) -> PathBuf {
    let number = if n == 1 { String::new() } else { n.to_string() };
    match target.extension() {
        Some(ending) if ending.eq_ignore_ascii_case("exe") => {
            let mut name = target.file_stem().unwrap_or_default().to_owned();
            name.push(format!(".old{number}."));
            name.push(ending);
            target.with_file_name(name)
        }
        _ => beside(target, "", &format!(".old{number}")),
    }
}

/// Lists the files beside the program that updates made: only those are ever removed.
fn ours_path(target: &Path) -> PathBuf {
    beside(target, ".", ".update-old")
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink())
}

/// Only names an update gives: in a shared folder somebody else may have written the list.
fn ours(target: &Path) -> Vec<String> {
    if is_link(&ours_path(target)) {
        return Vec::new();
    }
    let list = fs::read_to_string(ours_path(target)).unwrap_or_default();
    let listed: Vec<_> = list.lines().collect();
    (1..100)
        .filter_map(|n| old_name(target, n).file_name()?.to_str().map(str::to_owned))
        .filter(|name| listed.contains(&name.as_str()))
        .collect()
}

fn set_ours(target: &Path, names: &[String]) -> io::Result<()> {
    if is_link(&ours_path(target)) {
        return Err(io::Error::other("the list of old programs is a link"));
    }
    if names.is_empty() {
        let _ = fs::remove_file(ours_path(target));
        return Ok(());
    }
    fs::write(ours_path(target), names.join("\n"))
}

/// A name for the old program: free, or holding what an earlier update left, which goes. A file
/// of the user's own stays. The name is listed before anything is put there.
fn take_old(target: &Path) -> io::Result<PathBuf> {
    let mut ours = ours(target);
    for n in 1..100 {
        let old = old_name(target, n);
        let Some(name) = old.file_name().and_then(|f| f.to_str()) else {
            break;
        };
        let listed = ours.iter().any(|o| o == name);
        let free = match fs::symlink_metadata(&old) {
            Err(e) => e.kind() == io::ErrorKind::NotFound,
            // On Windows one that still runs cannot be deleted: it stays listed.
            Ok(_) => listed && fs::remove_file(&old).is_ok(),
        };
        if free {
            if !listed {
                ours.push(name.to_owned());
                set_ours(target, &ours)?;
            }
            return Ok(old);
        }
    }
    Err(io::Error::other("no free name for the old program"))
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

/// Puts `new_path(target)` in the place of `target`. Returns where the old program went.
/// `after` is told each step and can stop there.
pub fn swap(
    target: &Path,
    size: u64,
    sha256: &str,
    style: Style,
    after: &mut dyn FnMut(Step) -> io::Result<()>,
) -> Result<PathBuf, SwapError> {
    let new = new_path(target);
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
    let old = take_old(target)?;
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
    Ok(old)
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

/// Puts the old program back. A virus scanner or the like may hold the file for a moment.
pub fn roll_back(target: &Path, old: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(old, target) {
            Err(e) if e.kind() != io::ErrorKind::NotFound && tries < 25 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(200));
            }
            done => break done?,
        }
    }
    sync_dir(target);
    Ok(())
}

/// Removes what updates left. Only for a program that has started, and under the lock.
pub fn clean(target: &Path) {
    let _ = fs::remove_file(new_path(target));
    let _ = fs::remove_file(started_path(target));
    let mut left = ours(target);
    // One that still runs stays listed, for the next time.
    left.retain(|name| {
        let removed = fs::remove_file(target.with_file_name(name));
        removed.is_err_and(|e| e.kind() != io::ErrorKind::NotFound)
    });
    let _ = set_ours(target, &left);
}

/// Starts `target` to take over and waits until it says that it runs. It then waits for this
/// process to end, which closes the returned pipe: keep it open until then.
pub fn start(target: &Path, args: &[String], wait: Duration) -> io::Result<Child> {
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
    match ran {
        Ok(()) => Ok(child),
        Err(e) => {
            give_up(child);
            Err(e)
        }
    }
}

/// Ends a program this one started, which holds nothing yet.
pub fn give_up(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Whether this user may replace the program at `path`: not one that the system or a package
/// manager installed, nor another user's.
pub fn replaceable(path: &Path) -> bool {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        !system_place(path) && owned_by(path, rustix::process::geteuid().as_raw())
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        let _ = path;
        true
    }
}

/// The places a package manager fills.
#[cfg(unix)]
fn system_place(path: &Path) -> bool {
    let under = |dir| path.starts_with(dir);
    (under("/usr") && !under("/usr/local")) || under("/opt") || under("/var/opt") || under("/nix")
}

#[cfg(unix)]
fn owned_by(path: &Path, user: u32) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    fs::metadata(path).is_ok_and(|m| m.uid() == user)
}

fn await_start(child: &mut Child, started: &Path, wait: Duration) -> io::Result<()> {
    let until = Instant::now() + wait;
    loop {
        if started.exists() {
            std::thread::sleep(SETTLE);
            if child.try_wait()?.is_some() {
                return Err(io::Error::other(
                    "the new program ended right after it started",
                ));
            }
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
/// which holds the profile until then. Call once the window is open, before the profile is used.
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
