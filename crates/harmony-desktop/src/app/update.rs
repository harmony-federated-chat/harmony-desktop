// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The app's own update: asking the server at the start and every 6 hours, "Update", the
//! download, and the swap once nothing would be lost. The work on files is in [`crate::update`].

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use iced::Task;

use super::*;
use crate::update::fetch::{self, FetchError};
use crate::update::install::{self, Install, Lock};
use crate::update::manifest::{self, FileEntry};

const CHECK_EVERY: Millis = 6 * 60 * 60 * 1000;

/// What this build and install need to be updated.
#[derive(Debug)]
pub struct Updater {
    pub keys: Vec<[u8; 32]>,
    /// When this program was built.
    pub build_time: u64,
    pub install: Install,
    /// Held by the one process that downloads and swaps.
    pub lock: PathBuf,
}

/// The time the Makefile built into a release, UTC seconds.
pub(crate) fn build_time() -> Option<u64> {
    option_env!("HARMONY_BUILD_TIME").and_then(|t| t.parse().ok())
}

impl Updater {
    /// `None`, so that nothing is ever asked: a developer's build, no built-in key, or a
    /// system no file is offered for.
    pub fn this(data: &std::path::Path) -> Option<Arc<Self>> {
        let keys = manifest::keys(manifest::PUBLIC_KEYS);
        let build_time = build_time().filter(|_| !keys.is_empty())?;
        Some(Arc::new(Self {
            keys,
            build_time,
            install: install::this()?,
            lock: data.join("update.lock"),
        }))
    }
}

impl Updater {
    /// The file of `found` this install can put in its own place. A Flatpak cannot.
    fn file(&self, found: &manifest::Manifest) -> Option<FileEntry> {
        let kind = self.install.kind;
        (kind != install::Kind::Flatpak)
            .then(|| found.file(kind.in_manifest()).cloned())
            .flatten()
    }
}

/// A newer build the server offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub server: String,
    pub version: String,
    /// `None`: this install cannot take it by itself, only the download page helps.
    pub file: Option<FileEntry>,
}

/// A downloaded and checked program, waiting to be put in place.
#[derive(Debug)]
pub struct Staged {
    target: PathBuf,
    file: FileEntry,
    /// The new program is in place already: another window updated.
    placed: bool,
    _lock: Lock,
}

impl Drop for Staged {
    fn drop(&mut self) {
        // After a swap there is nothing under the name. The lock is still held here.
        let _ = std::fs::remove_file(install::new_path(&self.target));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    NotWritable,
    NoSpace,
    Network,
    NotTheFile,
    OtherWindow,
    NotStarted,
    Other,
}

impl Problem {
    pub fn words(self) -> &'static str {
        match self {
            Self::NotWritable => "Harmony cannot replace itself where it is.",
            Self::NoSpace => "There is not enough free space for the update.",
            Self::Network => "The download did not finish.",
            Self::NotTheFile => "The downloaded file was not the signed one and was thrown away.",
            Self::OtherWindow => "Another Harmony window is updating.",
            Self::NotStarted => "The new version did not start. You still have the old one.",
            Self::Other => "The update did not work.",
        }
    }
}

impl From<FetchError> for Problem {
    fn from(e: FetchError) -> Self {
        match e {
            FetchError::Unreachable | FetchError::Nothing => Self::Network,
            FetchError::NotBelieved | FetchError::NotTheFile => Self::NotTheFile,
            FetchError::NoSpace => Self::NoSpace,
            FetchError::NotWritable => Self::NotWritable,
            FetchError::Disk => Self::Other,
        }
    }
}

/// Why a restart has to wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    Call,
    Upload,
    Unsent,
    SigningIn,
}

impl Wait {
    pub fn words(self) -> &'static str {
        match self {
            Self::Call => "You are in a call.",
            Self::Upload => "A file is still uploading.",
            Self::Unsent => "You have text or files that are not sent.",
            Self::SigningIn => "A sign-in is under way.",
        }
    }
}

#[derive(Default)]
pub enum Stage {
    #[default]
    Idle,
    Downloading {
        done: Arc<AtomicU64>,
        handle: iced::task::Handle,
    },
    Ready(Arc<Staged>),
    Restarting,
    Failed(Problem),
}

/// The answer to "Check for updates".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checked {
    Checking,
    Newest,
    Failed,
}

#[derive(Default)]
pub struct Updates {
    /// `None`: this app never asks.
    pub updater: Option<Arc<Updater>>,
    pub offer: Option<Offer>,
    pub stage: Stage,
    /// "Update" was pressed and something had to be finished first.
    pub asked: bool,
    pub checked_at: Millis,
    pub checked: Option<Checked>,
}

#[derive(Debug, Clone)]
pub enum UpdateMsg {
    CheckNow,
    /// `true`: the user asked.
    Checked(bool, Result<Option<Offer>, ()>),
    /// "Update", or "Try again".
    Start,
    Cancel,
    Downloaded(Result<Arc<Staged>, Problem>),
    /// The progress bar is drawn again.
    Progress,
    /// "Restart" for a download that had to wait.
    Restart,
    Applied(Result<(), Problem>),
    DownloadPage,
}

impl From<UpdateMsg> for Msg {
    fn from(m: UpdateMsg) -> Self {
        Self::Update(m)
    }
}

async fn check(updater: Arc<Updater>, server: String) -> Result<Option<Offer>, ()> {
    match fetch::manifest(&server, &updater.keys).await {
        Ok(found) if found.newer_than(updater.build_time) => Ok(Some(Offer {
            server,
            file: updater.file(&found),
            version: found.version,
        })),
        Ok(_) => Ok(None),
        Err(_) => Err(()),
    }
}

/// Downloads the new program beside the old one. The manifest is read again: the files on the
/// server may have changed since it was offered.
async fn stage(
    updater: Arc<Updater>,
    server: String,
    done: Arc<AtomicU64>,
) -> Result<Arc<Staged>, Problem> {
    let lock = install::lock(&updater.lock)
        .map_err(|_| Problem::Other)?
        .ok_or(Problem::OtherWindow)?;
    let found = fetch::manifest(&server, &updater.keys).await?;
    let file = found
        .newer_than(updater.build_time)
        .then(|| updater.file(&found))
        .flatten()
        .ok_or(Problem::Other)?;
    let target = updater.install.path.clone();
    let placed = install::is_file(&target, file.size, &file.sha256);
    if !placed {
        fetch::download(&server, &file, &install::new_path(&target), &done).await?;
    }
    Ok(Arc::new(Staged {
        target,
        file,
        placed,
        _lock: lock,
    }))
}

/// Removes the old program and what broken downloads left, unless an update is running.
pub(super) fn clean(updater: &Updater) {
    if let Ok(Some(_lock)) = install::lock(&updater.lock) {
        install::clean(&updater.install.path);
    }
}

/// Swaps, starts the new program and, if that does not work, swaps back.
fn apply(staged: &Staged, args: &[String]) -> Result<(), Problem> {
    let target = &staged.target;
    if !staged.placed {
        let (size, sha256) = (staged.file.size, &staged.file.sha256);
        install::swap(target, size, sha256, install::Style::HERE, &mut |_| Ok(())).map_err(
            |e| match e {
                install::SwapError::NotTheFile => Problem::NotTheFile,
                install::SwapError::Io(e) => FetchError::from(e).into(),
            },
        )?;
    }
    match install::start(target, args, install::START_WAIT) {
        Ok(pipe) => {
            // The new program waits for this one to end: the system closes the pipe then.
            std::mem::forget(pipe);
            Ok(())
        }
        Err(e) => {
            eprintln!("the new version did not start: {e}");
            if !staged.placed
                && let Err(e) = install::roll_back(target)
            {
                eprintln!("the old version stays as .old: {e}");
            }
            Err(Problem::NotStarted)
        }
    }
}

impl App {
    /// What a restart would lose, if anything.
    pub(crate) fn update_wait(&self) -> Option<Wait> {
        let typed = |c: &text_editor::Content| !c.text().trim().is_empty();
        if self.voice.snap.channel.is_some() || self.voice.joining.is_some() {
            return Some(Wait::Call);
        }
        let extras = self.extras.list.iter().map(|x| &x.ui);
        if self.uploading > 0
            || self.thread_ui.uploading > 0
            || extras.clone().any(|x| x.uploading > 0)
        {
            return Some(Wait::Upload);
        }
        if let Screen::Login(l) = &self.screen
            && (l.busy || l.waiting.is_some())
        {
            return Some(Wait::SigningIn);
        }
        let unsent = typed(&self.composer)
            || !self.attachments.is_empty()
            || typed(&self.thread_ui.draft)
            || !self.thread_ui.attachments.is_empty()
            || self.thread_ui.edit.is_some()
            || extras
                .clone()
                .any(|x| typed(&x.draft) || !x.attachments.is_empty())
            || (self.dialog.is_some() && self.dialog_typed)
            || self
                .chat
                .as_ref()
                .is_some_and(crate::state::Chat::has_unsent);
        unsent.then_some(Wait::Unsent)
    }

    fn ask_server(&mut self, manual: bool) -> Task<Msg> {
        let Some(updater) = self.updates.updater.clone() else {
            return Task::none();
        };
        let Some(server) = self.backend.update_server() else {
            return Task::none();
        };
        self.updates.checked_at = self.now;
        if manual {
            self.updates.checked = Some(Checked::Checking);
        }
        Task::perform(check(updater, server), move |r| {
            UpdateMsg::Checked(manual, r).into()
        })
    }

    /// Asks at the start and every 6 hours, by the clock: a computer that slept asks on waking.
    pub(super) fn update_due(&mut self) -> Task<Msg> {
        let checked = self.updates.checked_at;
        let busy = matches!(
            self.updates.stage,
            Stage::Downloading { .. } | Stage::Ready(_) | Stage::Restarting
        );
        if busy || (checked != 0 && self.now - checked < CHECK_EVERY) {
            return Task::none();
        }
        self.ask_server(false)
    }

    fn restart(&mut self) -> Task<Msg> {
        let Stage::Ready(staged) = &self.updates.stage else {
            return Task::none();
        };
        if self.update_wait().is_some() {
            self.updates.asked = true;
            return Task::none();
        }
        let staged = Arc::clone(staged);
        self.updates.stage = Stage::Restarting;
        let args: Vec<String> = std::env::args().skip(1).collect();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || apply(&staged, &args))
                    .await
                    .unwrap_or(Err(Problem::Other))
            },
            |r| UpdateMsg::Applied(r).into(),
        )
    }

    pub(super) fn update_update(&mut self, msg: UpdateMsg) -> Task<Msg> {
        match msg {
            UpdateMsg::CheckNow => return self.ask_server(true),
            UpdateMsg::Checked(manual, result) => {
                if manual {
                    self.updates.checked = match &result {
                        Ok(Some(_)) => None,
                        Ok(None) => Some(Checked::Newest),
                        Err(()) => Some(Checked::Failed),
                    };
                }
                // A download under way keeps what it was started for.
                if matches!(self.updates.stage, Stage::Idle | Stage::Failed(_))
                    && let Ok(offer) = result
                {
                    if offer.is_none() {
                        self.updates.stage = Stage::Idle;
                        self.updates.asked = false;
                    }
                    self.updates.offer = offer;
                }
            }
            UpdateMsg::Start => {
                if !matches!(self.updates.stage, Stage::Idle | Stage::Failed(_)) {
                    return Task::none();
                }
                let (Some(updater), Some(offer)) = (&self.updates.updater, &self.updates.offer)
                else {
                    return Task::none();
                };
                let (updater, server) = (Arc::clone(updater), offer.server.clone());
                self.updates.stage = Stage::Idle;
                if self.update_wait().is_some() {
                    self.updates.asked = true;
                    return Task::none();
                }
                self.updates.asked = false;
                let done = Arc::new(AtomicU64::new(0));
                let (task, handle) =
                    Task::perform(stage(updater, server, Arc::clone(&done)), |r| {
                        UpdateMsg::Downloaded(r).into()
                    })
                    .abortable();
                self.updates.stage = Stage::Downloading { done, handle };
                return task;
            }
            UpdateMsg::Cancel => {
                if let Stage::Downloading { handle, .. } = &self.updates.stage {
                    handle.abort();
                    self.updates.stage = Stage::Idle;
                }
            }
            // A cancelled one that had finished already is dropped, which removes its file.
            UpdateMsg::Downloaded(result) => {
                if !matches!(self.updates.stage, Stage::Downloading { .. }) {
                    return Task::none();
                }
                match result {
                    Ok(staged) => {
                        self.updates.stage = Stage::Ready(staged);
                        return self.restart();
                    }
                    Err(problem) => self.updates.stage = Stage::Failed(problem),
                }
            }
            UpdateMsg::Progress => {}
            UpdateMsg::Restart => return self.restart(),
            UpdateMsg::Applied(Ok(())) => return self.quit(),
            UpdateMsg::Applied(Err(problem)) => self.updates.stage = Stage::Failed(problem),
            UpdateMsg::DownloadPage => {
                let server = match &self.updates.offer {
                    Some(offer) => Some(offer.server.clone()),
                    None => self.backend.update_server(),
                };
                if let Some(server) = server {
                    let page = format!("{}/download", server.trim_end_matches('/'));
                    if let Err(e) = crate::files::open_url(&page) {
                        self.toast(e);
                    }
                }
            }
        }
        Task::none()
    }

    /// The share of the download that is there, 0 to 1.
    pub(crate) fn update_progress(&self) -> f32 {
        let (Stage::Downloading { done, .. }, Some(file)) = (
            &self.updates.stage,
            self.updates.offer.as_ref().and_then(|o| o.file.as_ref()),
        ) else {
            return 0.0;
        };
        #[allow(clippy::cast_precision_loss)]
        let share = done.load(Ordering::Relaxed) as f32 / file.size as f32;
        share.clamp(0.0, 1.0)
    }

    /// `HARMONY_MOCK_OPEN=update...`: the update's lines, for screenshots. Nothing is asked.
    pub(super) fn demo_update(&mut self, name: &str) {
        let file = FileEntry {
            kind: manifest::LINUX.to_owned(),
            name: "harmony-desktop.bin".to_owned(),
            size: 100,
            sha256: "0".repeat(64),
        };
        self.updates = Updates {
            updater: Some(Arc::new(Updater {
                keys: vec![],
                build_time: 1_798_300_000,
                install: Install {
                    kind: install::Kind::Linux,
                    path: PathBuf::new(),
                },
                lock: PathBuf::new(),
            })),
            offer: (name != "update-settings").then(|| Offer {
                server: "https://demo.invalid".to_owned(),
                version: "1.2.0".to_owned(),
                file: (name != "update-page").then_some(file),
            }),
            stage: match name {
                "update-progress" => Stage::Downloading {
                    done: Arc::new(AtomicU64::new(42)),
                    handle: Task::<()>::none().abortable().1,
                },
                "update-failed" => Stage::Failed(Problem::NoSpace),
                _ => Stage::Idle,
            },
            asked: name == "update-busy",
            checked_at: self.now,
            checked: (name == "update-settings").then_some(Checked::Newest),
        };
        if name == "update-busy" {
            self.composer = text_editor::Content::with_text("Half a sentence");
        }
    }
}

#[cfg(test)]
mod tests;
