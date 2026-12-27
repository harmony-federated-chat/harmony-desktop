// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Where a profile keeps its session on disk: `<data folder>/harmony-desktop/<profile>/`
//! (`$XDG_DATA_HOME` on Linux).
//! Two profiles run side by side as two users. The files hold secrets (the access token and
//! the identity key), so they are written readable by the owner only and, when the OS keychain
//! is available, encrypted with a key that lives there (chat spec §4.6.2): [`Profile::protected`].
//! Without a keychain the files stay plaintext with owner-only rights, and the app says so.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use harmony_client::chat::SignedOutTrace;
use harmony_client::login::{EndCheck, Hsat};
use harmony_client::seal::{self, KeyVault, SealError, SealKey};
use harmony_core::certs::IdCert;
use harmony_core::keys::SigningKey;
use serde::{Deserialize, Serialize};

const SESSION_FILE: &str = "session.json";
/// The server last signed in to; signing out keeps it.
const SERVER_FILE: &str = "server.txt";
const KEYS_DIR: &str = "keys";
const SIGNED_OUT_FILE: &str = "signed-out.json";
const END_FILE: &str = "session-end.json";
/// The status each account chose here; it goes only when that account signs out.
const STATUS_FILE: &str = "status.json";
/// Locked while the session is changed, by this app or another one.
const LOCK_FILE: &str = "profile.lock";
/// How long another holder of it is waited for, which may itself wait for the keychain.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
const LOCK_BUSY: &str = "Harmony is busy with this profile elsewhere; try again in a moment";

/// The statuses that can be chosen, as the core takes them.
const STATUSES: [&str; 4] = ["online", "idle", "dnd", "invisible"];

/// What the server said so far of a session that may be over.
#[derive(Serialize, Deserialize)]
struct NotedEnd {
    session_id: String,
    check: EndCheck,
}

/// What a profile keeps of a session that another device ended, until the next sign-in. It holds
/// no key, so it is not encrypted: the profile's key is gone with the session.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignedOutNote {
    /// Who did it.
    By { name: Option<String>, at: i64 },
    /// Nobody said so yet: what is needed to ask, and when the session ended (ms).
    Ask {
        trace: Box<SignedOutTrace>,
        since: i64,
    },
}

/// What survives a restart: which server, who, and the session's credentials.
#[derive(Clone, Serialize, Deserialize)]
pub struct SavedSession {
    pub server: String,
    pub fid: String,
    pub session_id: String,
    pub hsat: String,
    pub key_pem: String,
    pub cert_pem: String,
}

impl std::fmt::Debug for SavedSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedSession")
            .field("server", &self.server)
            .field("fid", &self.fid)
            .finish_non_exhaustive()
    }
}

/// The credentials of a saved session, parsed.
pub struct Credentials {
    pub hsat: Hsat,
    pub key: SigningKey,
    pub cert: IdCert,
}

impl SavedSession {
    /// Parses the key and certificate.
    pub fn credentials(&self) -> Result<Credentials, String> {
        Ok(Credentials {
            hsat: Hsat::new(self.hsat.clone()),
            key: SigningKey::from_pkcs8_pem(&self.key_pem).map_err(|e| format!("key: {e}"))?,
            cert: IdCert::from_pem(&self.cert_pem).map_err(|e| format!("certificate: {e}"))?,
        })
    }

    pub fn new(
        server: &str,
        fid: &str,
        session_id: &str,
        hsat: &Hsat,
        key: &SigningKey,
        cert: &IdCert,
    ) -> Result<Self, String> {
        Ok(Self {
            server: server.to_owned(),
            fid: fid.to_owned(),
            session_id: session_id.to_owned(),
            hsat: hsat.expose().to_owned(),
            key_pem: key
                .to_pkcs8_pem()
                .map_err(|e| format!("key: {e}"))?
                .to_string(),
            cert_pem: cert.to_pem(),
        })
    }
}

/// How a profile's secrets are kept on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protection {
    /// Encrypted with a key held by the OS keychain.
    Keychain,
    /// Plaintext files with owner-only rights; the text says why there is no encryption.
    Unprotected(String),
}

/// The key that encrypts the profile, and where it lives.
#[derive(Clone)]
struct Sealing {
    key: SealKey,
    vault: Arc<dyn KeyVault>,
    account: String,
}

/// One profile's directory.
#[derive(Clone)]
pub struct Profile {
    dir: PathBuf,
    /// Set once the key was had; shared by the clones.
    sealing: Arc<OnceLock<Sealing>>,
    /// Where the key is to be had, if a keychain is wanted.
    vault: Option<(Arc<dyn KeyVault>, String)>,
    /// The vault was not there when last asked, so nobody has been shown a prompt.
    away: Arc<AtomicBool>,
}

/// Why the key was not had.
#[derive(Debug)]
pub enum Unlock {
    /// The vault answers and has none.
    Gone,
    /// The vault is not there.
    Away(String),
    /// Locked, refused, silent or switched off.
    Locked(String),
}

impl std::fmt::Display for Unlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gone => f.write_str("Its key is no longer in the key store."),
            Self::Away(why) | Self::Locked(why) => f.write_str(why),
        }
    }
}

impl std::fmt::Debug for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Profile")
            .field("dir", &self.dir)
            .field("encrypted", &self.sealing.get().is_some())
            .finish_non_exhaustive()
    }
}

/// What became of [`Profile::forget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forgot {
    Deleted,
    /// Another session has taken the place of the one that was meant.
    Newer,
    /// Another app holds the lock of a key file.
    InUse,
}

/// Keeps a profile name usable as a directory name.
pub fn sanitize(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.trim_start_matches('.');
    if clean.is_empty() {
        "default".to_owned()
    } else {
        clean.to_owned()
    }
}

/// The per-user data folder: `$XDG_DATA_HOME` or `~/.local/share` on Linux, `%APPDATA%` on
/// Windows, `~/Library/Application Support` on macOS.
pub fn data_home() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// A lock that was just given up can look held for a moment, so it is tried for a while.
fn stays_locked(file: &std::fs::File) -> bool {
    for _ in 0..20 {
        if !matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)) {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    true
}

fn is_locked(path: &Path) -> bool {
    path.to_string_lossy().ends_with(".json.lock")
        && std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .is_ok_and(|f| stays_locked(&f))
}

/// Creates `dir` (and its parents). Where the platform has Unix modes, the directory is readable
/// by its owner only; elsewhere it lives in the per-user profile folder, which already is.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Opens `path` for writing, created readable by its owner only where the platform has modes.
fn private_file_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

impl Profile {
    /// The profile `name` below `root` (normally [`data_home`]`/harmony-desktop`).
    pub fn new(root: &Path, name: &str) -> Self {
        Self {
            dir: root.join(sanitize(name)),
            sealing: Arc::default(),
            vault: None,
            away: Arc::default(),
        }
    }

    /// Like [`Profile::new`], with the files encrypted by a key from `vault` (made there on the
    /// first run). If the keychain is unavailable the profile stays plaintext, which the
    /// returned [`Protection`] tells, so the caller can warn. A profile that was encrypted
    /// before cannot be read then; the load error says so, nothing is overwritten.
    pub fn protected(root: &Path, name: &str, vault: Arc<dyn KeyVault>) -> (Self, Protection) {
        let mut profile = Self::new(root, name);
        let account = profile.dir.display().to_string();
        profile.vault = Some((Arc::clone(&vault), account.clone()));
        match seal::key_for(&*vault, &account) {
            Ok(key) => {
                let _ = profile.sealing.set(Sealing {
                    key,
                    vault,
                    account,
                });
                (profile, Protection::Keychain)
            }
            Err(e) => {
                profile.note_away(&e);
                (profile, Protection::Unprotected(e.to_string()))
            }
        }
    }

    /// The key that encrypts this profile's engine state, if it is encrypted.
    pub fn seal_key(&self) -> Option<&SealKey> {
        self.sealing.get().map(|s| &s.key)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where the encryption state of the device is kept.
    pub fn keys_dir(&self) -> PathBuf {
        self.dir.join(KEYS_DIR)
    }

    /// Puts the profile's key back into the vault if [`Self::delete`] took it out (and another start
    /// may have made a new one): whatever is
    /// encrypted from now on must open at the next start. A vault that does not answer changes
    /// nothing; it gave out the key when the app started.
    fn keep_key(&self) -> Result<(), String> {
        let Some(sealing) = self.sealing.get() else {
            return Ok(());
        };
        let there = sealing.vault.get(&sealing.account);
        if let Err(e) = &there
            && e.0 == super::keychain::WAITING
        {
            return Err(e.0.clone());
        }
        if matches!(there, Ok(there) if there.as_ref() != Some(&sealing.key)) {
            (sealing.vault.set(&sealing.account, &sealing.key)).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Whether the saved session is encrypted and its key was not to be had.
    pub fn locked(&self) -> bool {
        self.sealing.get().is_none()
            && std::fs::read(self.dir.join(SESSION_FILE)).is_ok_and(|b| seal::is_sealed(&b))
    }

    /// Whether the vault was not there when last asked for the key.
    pub fn store_away(&self) -> bool {
        self.away.load(Ordering::SeqCst)
    }

    fn note_away(&self, error: &SealError) {
        let away = error.0.starts_with(super::keychain::AWAY);
        self.away.store(away, Ordering::SeqCst);
    }

    /// Asks the vault for the key again. It never makes one: a new key would open nothing.
    pub fn unlock(&self) -> Result<(), Unlock> {
        if self.sealing.get().is_some() {
            return Ok(());
        }
        let Some((vault, account)) = &self.vault else {
            return Err(Unlock::Locked("The keychain is switched off.".into()));
        };
        let key = vault.get(account).map_err(|e| {
            self.note_away(&e);
            if self.store_away() {
                Unlock::Away(e.to_string())
            } else {
                Unlock::Locked(e.to_string())
            }
        })?;
        self.away.store(false, Ordering::SeqCst);
        let _ = self.sealing.set(Sealing {
            key: key.ok_or(Unlock::Gone)?,
            vault: Arc::clone(vault),
            account: account.clone(),
        });
        Ok(())
    }

    /// Creates the encryption state directory, readable by the owner only; a directory made by
    /// an earlier version with wider rights is tightened.
    pub fn ensure_keys_dir(&self) -> Result<PathBuf, String> {
        self.keep_key()?;
        let dir = self.keys_dir();
        let io = |e: std::io::Error| format!("{}: {e}", dir.display());
        create_private_dir(&dir).map_err(io)?;
        Ok(dir)
    }

    /// Held around every change of the session, so that what was checked still holds when it
    /// is changed: between threads, and between apps. None where the file system has no locks.
    pub fn exclusive(&self) -> Result<Option<std::fs::File>, String> {
        let path = self.dir.join(LOCK_FILE);
        let io = |e: std::io::Error| format!("{}: {e}", path.display());
        create_private_dir(&self.dir).map_err(io)?;
        let file = private_file_options()
            .truncate(false)
            .open(&path)
            .map_err(io)?;
        let since = std::time::Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(std::fs::TryLockError::WouldBlock) if since.elapsed() < LOCK_WAIT => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(std::fs::TryLockError::WouldBlock) => return Err(LOCK_BUSY.into()),
                Err(std::fs::TryLockError::Error(e)) if harmony_client::chat::no_locks(&e) => {
                    return Ok(None);
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(io(e)),
            }
        }
    }

    /// The saved session, and whether its file is encrypted.
    fn read(&self) -> Result<Option<(SavedSession, bool)>, String> {
        let path = self.dir.join(SESSION_FILE);
        let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(err(&e)),
        };
        let sealed = seal::is_sealed(&bytes);
        let plain = if sealed {
            let Some(sealing) = self.sealing.get() else {
                return Err(err(
                    &"the session is encrypted and the keychain is not available; unlock it and start again",
                ));
            };
            seal::open(&sealing.key, SESSION_FILE, &bytes).map_err(|e| err(&e))?
        } else {
            bytes
        };
        let session = serde_json::from_slice(&plain).map_err(|e| err(&e))?;
        Ok(Some((session, sealed)))
    }

    /// The saved session, if there is one.
    pub fn load(&self) -> Result<Option<SavedSession>, String> {
        match self.read()? {
            Some((_, false)) if self.sealing.get().is_some() => {
                let _lock = self.exclusive()?;
                self.load_locked()
            }
            found => Ok(found.map(|(session, _)| session)),
        }
    }

    /// [`Self::load`] while [`Self::exclusive`] is held.
    fn load_locked(&self) -> Result<Option<SavedSession>, String> {
        let Some((session, sealed)) = self.read()? else {
            return Ok(None);
        };
        if !sealed && self.sealing.get().is_some() {
            // A session saved before encryption existed: encrypt it now.
            self.write(&session)?;
        }
        Ok(Some(session))
    }

    /// Writes the session, readable by the owner only (and encrypted, if there is a key).
    #[cfg(test)]
    pub fn save(&self, session: &SavedSession) -> Result<(), String> {
        let _lock = self.exclusive()?;
        self.write(session)
    }

    /// Saves the session of a new sign-in, unless that would take something from another one:
    /// the saved session is no longer `was` (the one read when the sign-in began), or another
    /// app has a key file locked (`ours`: the one this sign-in holds). False then.
    pub fn replace(
        &self,
        was: Option<&str>,
        new: &SavedSession,
        ours: Option<&Path>,
    ) -> Result<bool, String> {
        let _lock = self.exclusive()?;
        if let Ok(Some(current)) = self.load_locked()
            && Some(current.session_id.as_str()) != was
        {
            return Ok(false);
        }
        if self.keys_in_use(ours) {
            return Ok(false);
        }
        self.write(new).map(|()| true)
    }

    /// Stores a renewed certificate, only into the session it belongs to.
    pub fn renew_cert(&self, session_id: &str, cert_pem: String) -> Result<(), String> {
        let _lock = self.exclusive()?;
        match self.load_locked()? {
            Some(mut saved) if saved.session_id == session_id => {
                saved.cert_pem = cert_pem;
                self.write(&saved)
            }
            _ => Ok(()),
        }
    }

    /// Stores another address of the server, only into the session it belongs to.
    pub fn move_server(&self, session_id: &str, server: &str) -> Result<(), String> {
        let _lock = self.exclusive()?;
        match self.load_locked()? {
            Some(mut saved) if saved.session_id == session_id => {
                server.clone_into(&mut saved.server);
                self.write(&saved)
            }
            _ => Ok(()),
        }
    }

    /// Writes the session file; [`Self::exclusive`] is held.
    fn write(&self, session: &SavedSession) -> Result<(), String> {
        use std::io::Write as _;
        let io = |e: std::io::Error| format!("{}: {e}", self.dir.display());
        self.keep_key()?;
        create_private_dir(&self.dir).map_err(io)?;
        let tmp = self.dir.join(format!("{SESSION_FILE}.tmp"));
        let mut bytes = serde_json::to_vec_pretty(session).map_err(|e| e.to_string())?;
        if let Some(sealing) = self.sealing.get() {
            bytes = seal::seal(&sealing.key, SESSION_FILE, &bytes);
        }
        let mut file = private_file_options().open(&tmp).map_err(io)?;
        file.write_all(&bytes).map_err(io)?;
        file.sync_all().map_err(io)?;
        std::fs::rename(&tmp, self.dir.join(SESSION_FILE)).map_err(io)?;
        self.drop_note();
        self.drop_end_check();
        Ok(())
    }

    /// Remembers who ended the session of this profile, or how to ask. It lasts until the next
    /// session is saved.
    pub fn note_signed_out(&self, note: &SignedOutNote) {
        use std::io::Write as _;
        let path = self.dir.join(SIGNED_OUT_FILE);
        let done = create_private_dir(&self.dir)
            .and_then(|()| private_file_options().open(&path))
            .and_then(|mut file| file.write_all(&serde_json::to_vec(note)?));
        if let Err(e) = done {
            eprintln!("harmony-desktop: cannot write {}: {e}", path.display());
        }
    }

    /// Keeps `server` for the sign-in screen; a failure is only logged.
    pub fn remember_server(&self, server: &str) {
        let path = self.dir.join(SERVER_FILE);
        let done = create_private_dir(&self.dir).and_then(|()| std::fs::write(&path, server));
        if let Err(e) = done {
            eprintln!("harmony-desktop: cannot write {}: {e}", path.display());
        }
    }

    /// The server of [`Self::remember_server`], if there is one.
    pub fn last_server(&self) -> Option<String> {
        let server = std::fs::read_to_string(self.dir.join(SERVER_FILE)).ok()?;
        Some(server.trim().to_owned()).filter(|s| !s.is_empty())
    }

    /// The note of [`Self::note_signed_out`], if there is one.
    pub fn signed_out_note(&self) -> Option<SignedOutNote> {
        let raw = std::fs::read(self.dir.join(SIGNED_OUT_FILE)).ok()?;
        serde_json::from_slice(&raw).ok()
    }

    /// What the server said so far of the end of `session_id`.
    pub fn end_check(&self, session_id: &str) -> EndCheck {
        std::fs::read(self.dir.join(END_FILE))
            .ok()
            .and_then(|raw| serde_json::from_slice::<NotedEnd>(&raw).ok())
            .filter(|noted| noted.session_id == session_id)
            .map_or_else(EndCheck::default, |noted| noted.check)
    }

    /// Keeps [`Self::end_check`] for a later start.
    pub fn note_end_check(&self, session_id: &str, check: EndCheck) {
        use std::io::Write as _;
        if check == EndCheck::default() {
            self.drop_end_check();
            return;
        }
        let path = self.dir.join(END_FILE);
        let session_id = session_id.to_owned();
        let done = private_file_options().open(&path).and_then(|mut file| {
            file.write_all(&serde_json::to_vec(&NotedEnd { session_id, check })?)
        });
        if let Err(e) = done {
            eprintln!("harmony-desktop: cannot write {}: {e}", path.display());
        }
    }

    /// Keeps the status chosen for `fid`, so that a restart does not make an invisible person
    /// visible.
    pub fn keep_status(&self, fid: &str, status: &str) -> Result<(), String> {
        let mut kept = self.statuses();
        kept.insert(fid.to_owned(), status.to_owned());
        self.write_statuses(&kept)
    }

    /// The status of [`Self::keep_status`] for `fid`, if there is one.
    pub fn status(&self, fid: &str) -> Option<String> {
        self.statuses()
            .remove(fid)
            .filter(|s| STATUSES.contains(&s.as_str()))
    }

    /// Forgets the choice of `fid`, who signed out.
    pub fn drop_status(&self, fid: &str) {
        let mut kept = self.statuses();
        if kept.remove(fid).is_some()
            && let Err(e) = self.write_statuses(&kept)
        {
            eprintln!("harmony-desktop: cannot forget the status: {e}");
        }
    }

    fn statuses(&self) -> BTreeMap<String, String> {
        std::fs::read(self.dir.join(STATUS_FILE))
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default()
    }

    /// Through a temporary file, so that a crash leaves the old choice.
    fn write_statuses(&self, kept: &BTreeMap<String, String>) -> Result<(), String> {
        use std::io::Write as _;
        let path = self.dir.join(STATUS_FILE);
        let tmp = self.dir.join(format!("{STATUS_FILE}.tmp"));
        let io = |e: std::io::Error| format!("{}: {e}", path.display());
        create_private_dir(&self.dir).map_err(io)?;
        let bytes = serde_json::to_vec(kept).map_err(|e| e.to_string())?;
        let mut file = private_file_options().open(&tmp).map_err(io)?;
        file.write_all(&bytes).map_err(io)?;
        file.sync_all().map_err(io)?;
        std::fs::rename(&tmp, &path).map_err(io)
    }

    pub fn drop_end_check(&self) {
        let _ = std::fs::remove_file(self.dir.join(END_FILE));
    }

    pub fn drop_note(&self) {
        let _ = std::fs::remove_file(self.dir.join(SIGNED_OUT_FILE));
    }

    /// Whether somebody holds the lock of a key file, other than the one of `ours`.
    pub fn keys_in_use(&self, ours: Option<&Path>) -> bool {
        let ours = ours.map(|p| p.with_extension("json.lock"));
        let Ok(files) = std::fs::read_dir(self.keys_dir()) else {
            return false;
        };
        files.flatten().map(|f| f.path()).any(|path| {
            path.to_string_lossy().ends_with(".json.lock")
                && Some(&path) != ours.as_ref()
                && is_locked(&path)
        })
    }

    /// Deletes the key files of the sessions before, not those of `keep` (the new session's)
    /// and none that another app has locked.
    pub fn drop_keys(&self, keep: &Path) {
        let warn = |e: &dyn std::fmt::Display| {
            eprintln!("harmony-desktop: warning: {}: {e}", self.dir.display());
        };
        let _lock = match self.exclusive() {
            Ok(lock) => lock,
            Err(e) => return warn(&e),
        };
        let Ok(files) = std::fs::read_dir(self.keys_dir()) else {
            return;
        };
        let files: Vec<PathBuf> = files.flatten().map(|f| f.path()).collect();
        let name = |p: &Path| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        // Each store's files begin with the name of its key file.
        let mut kept = vec![name(keep)];
        kept.extend(
            (files.iter())
                .filter(|p| is_locked(p))
                .map(|p| name(&p.with_extension(""))),
        );
        for path in &files {
            let file = name(path);
            if kept.iter().any(|k| !k.is_empty() && file.starts_with(k)) {
                continue;
            }
            let done = if path.is_dir() {
                std::fs::remove_dir_all(path)
            } else {
                std::fs::remove_file(path)
            };
            if let Err(e) = done
                && e.kind() != std::io::ErrorKind::NotFound
            {
                warn(&e);
            }
        }
        // Gone only if nothing was kept.
        let _ = std::fs::remove_dir(self.keys_dir());
    }

    /// Forgets the session `session_id` (None: whatever is saved) and the keys, and keeps
    /// `note` of who ended it. Nothing is touched if a newer session has taken its place, or
    /// while another app has a key file locked.
    pub fn forget(
        &self,
        session_id: Option<&str>,
        note: Option<SignedOutNote>,
    ) -> Result<Forgot, String> {
        // A lock that cannot be had (a full disk) must not leave the keys behind. One that is
        // only busy guards a change that may be a new session.
        let _lock = match self.exclusive() {
            Ok(lock) => lock,
            Err(err) if err == LOCK_BUSY => return Err(err),
            Err(err) => {
                eprintln!("deleting the session without the lock: {err}");
                None
            }
        };
        if let Ok(Some(current)) = self.load_locked()
            && session_id.is_some_and(|id| current.session_id != id)
        {
            return Ok(Forgot::Newer);
        }
        if self.keys_in_use(None) {
            return Ok(Forgot::InUse);
        }
        let done = self.delete_locked();
        if let Some(note) = note {
            self.note_signed_out(&note);
        }
        done.map(|()| Forgot::Deleted)
    }

    /// [`Self::forget`] without its checks.
    #[cfg(test)]
    pub fn delete(&self) -> Result<(), String> {
        let _lock = self.exclusive()?;
        self.delete_locked()
    }

    /// Deletes the session and the encryption state of the device.
    fn delete_locked(&self) -> Result<(), String> {
        let io = |e: std::io::Error| format!("{}: {e}", self.dir.display());
        for result in [
            std::fs::remove_file(self.dir.join(SESSION_FILE)),
            std::fs::remove_dir_all(self.keys_dir()),
        ] {
            match result {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(io(e)),
            }
        }
        self.drop_note();
        self.drop_end_check();
        if let Some(sealing) = self.sealing.get() {
            sealing
                .vault
                .delete(&sealing.account)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

// The tests check Unix modes.
#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn the_chosen_status_is_kept_per_account_until_that_account_signs_out() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::new(root.path(), "alice");
        p.save(&sample()).unwrap();
        assert_eq!(p.status("a@x"), None);
        p.keep_status("a@x", "invisible").unwrap();
        p.keep_status("b@x", "dnd").unwrap();
        // The server ending the session deletes it, not the choice.
        p.delete().unwrap();
        assert_eq!(p.status("a@x").as_deref(), Some("invisible"));
        assert_eq!(p.status("b@x").as_deref(), Some("dnd"));
        p.drop_status("a@x");
        assert_eq!(p.status("a@x"), None);
        assert_eq!(p.status("b@x").as_deref(), Some("dnd"));
    }

    #[test]
    fn a_kept_status_is_checked_and_a_failed_write_is_said() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::new(root.path(), "alice");
        p.keep_status("a@x", "away").unwrap();
        assert_eq!(p.status("a@x"), None);
        std::fs::write(p.dir().join(STATUS_FILE), "{broken").unwrap();
        assert_eq!(p.status("a@x"), None);
        std::fs::remove_file(p.dir().join(STATUS_FILE)).unwrap();
        std::fs::create_dir(p.dir().join(STATUS_FILE)).unwrap();
        assert!(p.keep_status("a@x", "idle").is_err());
    }

    /// Signing in again without closing the app, after the session was deleted.
    #[test]
    fn a_profile_used_again_after_its_deletion_opens_at_the_next_start() {
        let root = tempfile::tempdir().unwrap();
        let vault = Arc::new(MemoryVault::new());
        let open = || Profile::protected(root.path(), "alice", vault.clone()).0;
        let p = open();
        p.save(&sample()).unwrap();
        p.delete().unwrap();
        p.save(&sample()).unwrap();
        assert_eq!(open().load().unwrap().unwrap().fid, "ada@localhost");
        p.delete().unwrap();
        // The key store may be written first.
        p.ensure_keys_dir().unwrap();
        let key = vault.get(&p.dir().display().to_string()).unwrap();
        assert!(key.is_some());
    }

    /// Without the lock file nothing is written, but signing out deletes all the same.
    #[test]
    fn signing_out_deletes_also_when_the_lock_cannot_be_made() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::protected(root.path(), "alice", Arc::new(MemoryVault::new())).0;
        p.save(&sample()).unwrap();
        std::fs::remove_file(p.dir().join(LOCK_FILE)).unwrap();
        std::fs::create_dir(p.dir().join(LOCK_FILE)).unwrap();
        assert!(p.exclusive().is_err());
        assert_eq!(p.forget(None, None), Ok(Forgot::Deleted));
        assert_eq!(p.load().unwrap().map(|s| s.fid), None);
    }

    #[test]
    fn a_lock_held_elsewhere_is_not_waited_for_forever() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::protected(root.path(), "alice", Arc::new(MemoryVault::new())).0;
        p.save(&sample()).unwrap();
        let held = p.exclusive().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let other = p.clone();
        std::thread::spawn(move || tx.send(other.forget(None, None)));
        let got = rx.recv_timeout(std::time::Duration::from_secs(20));
        // Whoever holds it may be writing a new session: nothing is deleted.
        assert!(got.expect("gives up").is_err());
        drop(held);
        assert!(p.load().unwrap().is_some());
    }

    fn sample() -> SavedSession {
        SavedSession {
            server: "http://localhost:8080".into(),
            fid: "ada@localhost".into(),
            session_id: "d1".into(),
            hsat: "hsat_secret".into(),
            key_pem: "k".into(),
            cert_pem: "c".into(),
        }
    }

    #[test]
    fn names_become_safe_directory_names() {
        assert_eq!(sanitize("alice"), "alice");
        assert_eq!(sanitize("../etc/passwd"), "_etc_passwd");
        assert_eq!(sanitize(".."), "default");
        assert_eq!(sanitize(""), "default");
    }

    #[test]
    fn a_session_survives_a_round_trip_and_files_are_private() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::new(root.path(), "alice");
        assert!(p.load().unwrap().is_none());
        p.save(&sample()).unwrap();
        let back = p.load().unwrap().unwrap();
        assert_eq!(back.fid, "ada@localhost");
        assert_eq!(back.hsat, "hsat_secret");
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&p.dir().join("session.json")), 0o600);
        assert_eq!(mode(p.dir()), 0o700);
    }

    #[test]
    fn the_keys_dir_is_private_even_when_an_older_version_made_it_wider() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let p = Profile::new(root.path(), "alice");
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = p.ensure_keys_dir().unwrap();
        assert_eq!(mode(&dir), 0o700);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.ensure_keys_dir().unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(p.dir()), 0o700, "the parents are private too");
    }

    #[test]
    fn saving_again_replaces_and_deleting_forgets_everything() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::new(root.path(), "alice");
        p.save(&sample()).unwrap();
        let mut second = sample();
        second.hsat = "hsat_new".into();
        p.save(&second).unwrap();
        assert_eq!(p.load().unwrap().unwrap().hsat, "hsat_new");
        std::fs::create_dir_all(p.keys_dir()).unwrap();
        std::fs::write(p.keys_dir().join("x.json"), "{}").unwrap();
        p.delete().unwrap();
        assert!(p.load().unwrap().is_none());
        assert!(!p.keys_dir().exists());
        p.delete().unwrap();
    }

    use harmony_client::seal::{MemoryVault, SealError};

    struct Locked;
    impl KeyVault for Locked {
        fn get(&self, _: &str) -> Result<Option<SealKey>, SealError> {
            Err(SealError("no Secret Service on the session bus".into()))
        }
        fn set(&self, _: &str, _: &SealKey) -> Result<(), SealError> {
            Err(SealError("no Secret Service on the session bus".into()))
        }
        fn delete(&self, _: &str) -> Result<(), SealError> {
            Err(SealError("no Secret Service on the session bus".into()))
        }
    }

    /// A keychain that waits for its password: its deletion does not end until `release`.
    struct Slow {
        inner: Arc<MemoryVault>,
        release: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }
    static GIVEN_UP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    impl Slow {
        fn call<T: Send + 'static>(
            &self,
            deletes: bool,
            f: impl FnOnce(&MemoryVault) -> Result<T, SealError> + Send + 'static,
        ) -> Result<T, SealError> {
            let limit = std::time::Duration::from_millis(100);
            let inner = Arc::clone(&self.inner);
            let held = deletes
                .then(|| self.release.lock().unwrap().take())
                .flatten();
            super::super::keychain::within(limit, &GIVEN_UP, deletes, move || {
                if let Some(held) = held {
                    let _ = held.recv_timeout(std::time::Duration::from_secs(5));
                }
                Ok(f(&inner))
            })?
        }
    }
    impl KeyVault for Slow {
        fn get(&self, account: &str) -> Result<Option<SealKey>, SealError> {
            let account = account.to_owned();
            self.call(false, move |v| v.get(&account))
        }
        fn set(&self, account: &str, key: &SealKey) -> Result<(), SealError> {
            let (account, key) = (account.to_owned(), key.clone());
            self.call(false, move |v| v.set(&account, &key))
        }
        fn delete(&self, account: &str) -> Result<(), SealError> {
            let account = account.to_owned();
            self.call(true, move |v| v.delete(&account))
        }
    }

    /// A deletion that was given up still happens, so it must not take a later session's key.
    #[test]
    fn no_sign_in_while_a_keychain_deletion_is_still_open() {
        let root = tempfile::tempdir().unwrap();
        let (release, held) = std::sync::mpsc::channel();
        let vault = Arc::new(Slow {
            inner: Arc::new(MemoryVault::new()),
            release: std::sync::Mutex::new(Some(held)),
        });
        let (p, _) = Profile::protected(root.path(), "alice", vault);
        p.save(&sample()).unwrap();
        assert!(p.delete().unwrap_err().contains("did not answer"));
        let err = p.save(&sample()).unwrap_err();
        assert!(err.contains("waiting to be unlocked"), "{err}");
        release.send(()).unwrap();
        let since = std::time::Instant::now();
        while p.save(&sample()).is_err() {
            assert!(since.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(p.load().unwrap().is_some());
        let sealing = p.sealing.get().unwrap();
        assert!(sealing.vault.get(&sealing.account).unwrap().is_some());
    }

    /// A key store that is locked until told otherwise.
    #[derive(Debug, Default)]
    struct Lockable {
        inner: MemoryVault,
        locked: std::sync::atomic::AtomicBool,
    }

    impl KeyVault for Lockable {
        fn get(&self, account: &str) -> Result<Option<SealKey>, SealError> {
            if self.locked.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(SealError("locked".into()));
            }
            self.inner.get(account)
        }
        fn set(&self, account: &str, key: &SealKey) -> Result<(), SealError> {
            self.inner.set(account, key)
        }
        fn delete(&self, account: &str) -> Result<(), SealError> {
            self.inner.delete(account)
        }
    }

    #[test]
    fn a_locked_key_store_is_read_again_and_changes_nothing() {
        use std::sync::atomic::Ordering;
        let root = tempfile::tempdir().unwrap();
        let vault = Arc::new(Lockable::default());
        let (p, _) = Profile::protected(root.path(), "alice", vault.clone());
        assert!(!p.locked());
        p.save(&sample()).unwrap();
        let file = p.dir().join("session.json");
        let raw = std::fs::read(&file).unwrap();
        vault.locked.store(true, Ordering::SeqCst);
        let (p, _) = Profile::protected(root.path(), "alice", vault.clone());
        let clone = p.clone();
        assert!(p.locked());
        assert!(p.unlock().is_err());
        assert!(p.load().is_err());
        vault.locked.store(false, Ordering::SeqCst);
        p.unlock().unwrap();
        assert!(!p.locked() && !clone.locked());
        assert!(clone.load().unwrap().is_some());
        assert_eq!(std::fs::read(&file).unwrap(), raw);
        // A key that is gone is not made anew.
        vault.locked.store(true, Ordering::SeqCst);
        let (p, _) = Profile::protected(root.path(), "alice", vault.clone());
        vault.locked.store(false, Ordering::SeqCst);
        vault.delete(&p.dir().display().to_string()).unwrap();
        assert!(matches!(p.unlock(), Err(Unlock::Gone)));
        assert!(p.locked());
    }

    #[test]
    fn a_protected_profile_keeps_nothing_readable_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let vault = Arc::new(MemoryVault::new());
        let (p, protection) = Profile::protected(root.path(), "alice", vault.clone());
        assert_eq!(protection, Protection::Keychain);
        p.save(&sample()).unwrap();
        let raw = std::fs::read(p.dir().join("session.json")).unwrap();
        assert!(seal::is_sealed(&raw));
        assert!(!String::from_utf8_lossy(&raw).contains("hsat_secret"));
        assert_eq!(p.load().unwrap().unwrap().hsat, "hsat_secret");
        // Another run finds the same key in the keychain.
        let (again, _) = Profile::protected(root.path(), "alice", vault);
        assert_eq!(again.load().unwrap().unwrap().fid, "ada@localhost");
        assert!(again.seal_key().is_some());
    }

    #[test]
    fn an_old_plaintext_session_is_encrypted_on_first_load() {
        let root = tempfile::tempdir().unwrap();
        Profile::new(root.path(), "alice").save(&sample()).unwrap();
        let path = root.path().join("alice/session.json");
        assert!(String::from_utf8_lossy(&std::fs::read(&path).unwrap()).contains("hsat_secret"));
        let (p, _) = Profile::protected(root.path(), "alice", Arc::new(MemoryVault::new()));
        assert_eq!(p.load().unwrap().unwrap().hsat, "hsat_secret");
        let raw = std::fs::read(&path).unwrap();
        assert!(seal::is_sealed(&raw), "migrated by the load");
        assert!(!String::from_utf8_lossy(&raw).contains("hsat_secret"));
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn without_a_keychain_the_profile_stays_plaintext_and_says_why() {
        let root = tempfile::tempdir().unwrap();
        let (p, protection) = Profile::protected(root.path(), "alice", Arc::new(Locked));
        assert!(
            matches!(&protection, Protection::Unprotected(why) if why.contains("Secret Service"))
        );
        assert!(p.seal_key().is_none());
        p.save(&sample()).unwrap();
        assert_eq!(p.load().unwrap().unwrap().hsat, "hsat_secret");
    }

    #[test]
    fn an_encrypted_session_is_never_overwritten_or_misread_without_its_key() {
        let root = tempfile::tempdir().unwrap();
        let vault = Arc::new(MemoryVault::new());
        let (p, _) = Profile::protected(root.path(), "alice", vault.clone());
        p.save(&sample()).unwrap();
        // The keychain is gone: the load fails with a reason instead of an empty profile.
        let (locked, _) = Profile::protected(root.path(), "alice", Arc::new(Locked));
        let err = locked.load().unwrap_err();
        assert!(err.contains("encrypted"), "{err}");
        // A keychain that lost the key cannot decrypt either.
        let (fresh, _) = Profile::protected(root.path(), "alice", Arc::new(MemoryVault::new()));
        assert!(fresh.load().unwrap_err().contains("cannot be decrypted"));
    }

    #[test]
    fn deleting_a_protected_profile_forgets_its_key_too() {
        let root = tempfile::tempdir().unwrap();
        let vault = Arc::new(MemoryVault::new());
        let (p, _) = Profile::protected(root.path(), "alice", vault.clone());
        p.save(&sample()).unwrap();
        p.delete().unwrap();
        assert!(vault.get(&p.dir().display().to_string()).unwrap().is_none());
    }

    #[test]
    fn profiles_are_separate_and_debug_hides_secrets() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (
            Profile::new(root.path(), "alice"),
            Profile::new(root.path(), "bob"),
        );
        a.save(&sample()).unwrap();
        assert!(b.load().unwrap().is_none());
        assert!(!format!("{:?}", sample()).contains("hsat_secret"));
    }
}
