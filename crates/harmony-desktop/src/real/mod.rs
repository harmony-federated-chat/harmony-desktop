// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The real [`Backend`]: sign-in through the browser, the session's ID-Cert, and every chat
//! operation over the SDK's [`ChatClient`]. Encryption never shows: the SDK encrypts, signs and
//! decrypts, and this module only maps its types to the UI's.

mod account;
mod automation;
mod devices;
mod expressions;
#[cfg(test)]
mod fedstack;
#[cfg(test)]
mod follow;
mod invite;
mod keychain;
mod live;
#[cfg(test)]
mod lost_tests;
mod map;
mod moderation;
mod profile;
mod rail;
mod roles;
#[cfg(test)]
mod stack;
mod stops;
#[cfg(test)]
mod tests;
mod voice;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use harmony_client::address::{AddressError, check_server_url, is_local_host, server_address};
use harmony_client::chat::Limits;
use harmony_client::chat::{
    self as sdk, ChatClient, ChatClientConfig, ChatError, ChatErrorCode, FileStore, MessageDraft,
    MessageQuery, NewChannel, NewInvite, RenewingTokenSource, TokenSource, api_error_text,
};
use harmony_client::login::{
    EndVerdict, LoginError, LoopbackLogin, OneTimeError, SessionsClient, StepUpPrompt, enroll,
    idp_origin, link_to_open, parse_one_time, passkeys_page,
};
use harmony_core::certs::IdCert;
use harmony_e2ee::CertResolver;
use iced::futures::StreamExt as _;
use iced::futures::stream::{self, BoxStream};
use tokio::sync::mpsc;

use crate::backend::Moved;
use crate::backend::Page;
use crate::backend::{
    AccessLink, AccountInfo, AdminCommunityInfo, AdminCommunityPage, AdminSettings, AdminUser,
    AdminUserDetail, AroundPage, Attachment, AuditPage, Backend, BackendError, BotCreated, BotInfo,
    Category, CategoryId, Channel, ChannelId, Community, CommunityDetail, CommunityId,
    CreationCheck, DmChannel, DmInvite, EmojiGroup, Event, FederationPolicy, Fut, INVITE_GONE,
    Invite, InviteInfo, Joined, KeyCreated, LoginStatus, Message, MessageId, MessagePage, NewGroup,
    OutgoingMessage, Picture, Presence, RailEntry, ReportAction, ReportDetail, ReportItem,
    ReportKind, ReportPage, ReportStatus, Restored, Result, RoleId, RolePatch, RoleSet, RuleSpec,
    SecurityInfo, ServerInfo, ServerList, SessionId, SessionInfo, SignInCode, SignInRequest,
    SignupLinkInfo, THEY_ASKED, User, UserId, unreachable_server,
};
use crate::backend::{
    ApprovedDevice, BackupInfo, KeyRemoval, LostBackup, LostReport, OldWay, SignedOutBy,
};
use crate::backend::{OwnProfile, ProfileValues, UploadedPicture};
use invite::{InviteTarget, parse_invite};
pub use keychain::open_profile;
use live::Live;
use profile::{Forgot, SignedOutNote, Unlock};
pub use profile::{Profile, SavedSession, data_home};

/// How long the browser has to complete a sign-in: long enough to add a passkey on the way.
const SIGN_IN_WAIT: Duration = Duration::from_mins(15);
/// How long the browser has to confirm a sensitive action.
const LOGIN_WAIT: Duration = Duration::from_secs(300);
/// How long the start waits to hear who ended the session before.
const WHO_WAIT: Duration = Duration::from_secs(5);

type Client = ChatClient<FileStore>;

fn persona_info(p: harmony_client::personas::Persona) -> crate::backend::PersonaInfo {
    crate::backend::PersonaInfo {
        pid: p.pid,
        display_name: p.display_name,
        bio: p.bio,
        avatar: p.avatar,
        banner: p.banner,
    }
}

fn fail<T>(text: impl Into<String>) -> Result<T> {
    Err(BackendError(text.into()))
}

/// The user-facing text of an SDK error.
fn describe(err: &ChatError) -> BackendError {
    BackendError(match err {
        ChatError::PeerUnavailable {
            fid, unreachable, ..
        } => crate::write::peer_problem(fid, *unreachable),
        ChatError::SessionExpired => {
            "Your sign-in on this device has expired. Sign in again to continue.".to_owned()
        }
        ChatError::Address(refused) => address_text(*refused),
        ChatError::ChannelOpened => crate::backend::CHANNEL_OPENED.to_owned(),
        ChatError::BackupReplaced => "This recovery code is from before a device was lost, so it approves nothing any more. Approve this device from another one, or choose \"Continue without old messages\" and then restore with the same code.".to_owned(),
        ChatError::VaultKeyWrong => {
            "That recovery code is not right. Check it and try again.".to_owned()
        }
        ChatError::BackupKeyMissing => "The new backup key has not arrived on this device yet.".to_owned(),
        ChatError::BackupForeign => "The backup on the server is not the right one. Delete it under Settings, Security.".to_owned(),
        ChatError::RootAlready => "Sign out and in again, then try again.".to_owned(),
        ChatError::Api {
            code: ChatErrorCode::MissingPermission,
            ..
        } => {
            eprintln!("refused: {err}");
            "You may not do that here.".to_owned()
        }
        ChatError::Api {
            code: ChatErrorCode::SlowMode,
            ..
        } => format!(
            "Slow mode: wait {} seconds.",
            err.retry_after_seconds().unwrap_or(5)
        ),
        ChatError::Api {
            code: ChatErrorCode::MemberTimedOut,
            ..
        } => "A moderator has timed you out for now.".to_owned(),
        ChatError::Api {
            code: ChatErrorCode::AutomodBlocked,
            ..
        } => "A rule of this community blocked that message.".to_owned(),
        ChatError::Api {
            code: ChatErrorCode::InviteInvalid,
            ..
        } => "That invite is not valid any more.".to_owned(),
        ChatError::Api {
            code: ChatErrorCode::NotFound,
            ..
        } => "That does not exist, or you cannot see it.".to_owned(),
        // Without words of the server's own, the SDK's sentence would name the status or code.
        ChatError::Api { code, message, .. }
            if message.is_empty()
                && !matches!(code, ChatErrorCode::RateLimited)
                && !matches!(code, ChatErrorCode::Other(c) if c.starts_with("HTTP_5")) =>
        {
            eprintln!("refused: {err}");
            "The server refused this.".to_owned()
        }
        ChatError::Api { code, message, .. } => {
            api_error_text(code, message, err.retry_after_seconds())
        }
        other => other.to_string(),
    })
}

/// The error of a sign-in that was cancelled; nobody reads it.
const CANCELLED: &str = "Cancelled.";

/// The error of a sign-in while another program has the encryption state open.
const ALREADY_RUNNING: &str = "Harmony is already running.";

/// Why a sign-out left the keys here. The next start finds the session ended and deletes them.
const KEYS_IN_USE: &str = "another Harmony window uses them. Close it, then start Harmony again.";

/// Whether what went wrong with the server may be gone at the next try.
fn passing(err: &ChatError) -> bool {
    matches!(
        err,
        ChatError::Transport(_) | ChatError::Timeout(_) | ChatError::Api { status: 500.., .. }
    )
}

/// What a session that did not resume comes to, when the server says that it goes on.
fn goes_on(error: BackendError, lapsed: bool, passing: bool) -> Result<LoginStatus> {
    // Also right after a start, when the time is not synced yet.
    if lapsed {
        return Ok(LoginStatus::ClockWrong);
    }
    if passing && !error.0.contains("Sign in again") {
        return Ok(LoginStatus::Unreachable);
    }
    Err(resume_failed(error))
}

/// Why the saved session could not be taken up again.
fn resume_failed(e: BackendError) -> BackendError {
    if e.0.contains("Sign in again") {
        return e;
    }
    BackendError(format!(
        "Could not resume your session ({e}). Sign in again to continue."
    ))
}

/// As [`describe`], for pinning (`pinned`) or unpinning a message.
fn describe_pin(err: &ChatError, pinned: bool) -> BackendError {
    match err {
        ChatError::Api {
            code: ChatErrorCode::MissingPermission,
            ..
        } => {
            let pin = if pinned { "pin" } else { "unpin" };
            eprintln!("{pin} refused: {err}");
            BackendError(format!("Only moderators can {pin} messages here."))
        }
        _ => describe(err),
    }
}

fn sdk<T>(r: std::result::Result<T, ChatError>) -> Result<T> {
    r.map_err(|e| describe(&e))
}

/// The line of a held channel.
async fn held_line(live: &Live, channel: &str) -> Option<String> {
    let held = live.client.held(channel).await.ok().flatten()?;
    let mine = held.device.fid == live.saved.fid;
    Some(map::held_line(&held.device.fid, mine, held.reason))
}

/// Why a message did not go out: in a held chat what its line says, not the technical error.
async fn refusal(live: &Live, channel: &str, error: &ChatError) -> BackendError {
    match held_line(live, channel).await {
        Some(text) => BackendError(text),
        None => describe(error),
    }
}

#[derive(Clone)]
struct Upload {
    /// What its attachment carries until it is sent (see [`Attachment::is_stored`]).
    id: String,
    name: String,
    mime: String,
    bytes: Arc<Vec<u8>>,
}

/// The files picked for messages. One stays until its message is sent, so that a retry has it.
#[derive(Default)]
struct Uploads {
    files: Vec<Upload>,
    /// How many were picked, for the next id.
    picked: u64,
}

impl Uploads {
    /// Keeps a picked file; the attachment names it.
    fn add(&mut self, mut upload: Upload) -> Attachment {
        self.picked += 1;
        upload.id = format!("{}{}", crate::backend::PICKED, self.picked);
        let attachment = Attachment {
            id: upload.id.clone(),
            name: upload.name.clone(),
            size: upload.bytes.len() as u64,
            mime: upload.mime.clone(),
        };
        self.files.push(upload);
        attachment
    }

    fn get(&self, a: &Attachment) -> Option<Upload> {
        self.files.iter().find(|u| u.id == a.id).cloned()
    }

    fn forget(&mut self, a: &Attachment) {
        self.files.retain(|u| u.id != a.id);
    }

    fn sent(&mut self, list: &[Attachment]) {
        for a in list {
            self.forget(a);
        }
    }

    fn clear(&mut self) {
        self.files.clear();
    }
}

/// The backend of a real session. One per process and profile.
pub struct RealBackend {
    profile: Profile,
    resuming: tokio::sync::Mutex<()>,
    /// The user gave up the session that a locked key store holds shut.
    abandoned: std::sync::atomic::AtomicBool,
    /// `--server`: it wins over the server last signed in to.
    default_server: Option<String>,
    /// Replaces the HTTP certificate resolver (tests use an in-memory directory).
    resolver: Option<Arc<dyn CertResolver + Send + Sync>>,
    live: Mutex<Option<Arc<Live>>>,
    events: Mutex<Option<mpsc::UnboundedReceiver<Event>>>,
    uploads: Mutex<Uploads>,
    /// The sign-in with another device that waits for its approval, and which attempt it is.
    device: Mutex<Option<automation::DeviceAttempt>>,
    device_epoch: std::sync::atomic::AtomicU64,
    /// The secret of the new-device link pasted at sign-in (its fragment, §4.2.7), proven once
    /// the chat client runs.
    link_secret: Mutex<Option<(String, String)>>,
    /// The sign-in from the sign-in screen, until the app has taken its answer or cancels it.
    signing_in: Mutex<Option<SignIn>>,
    /// The media engine and what it reported (voice, V1j).
    voice: voice::VoiceHost,
    /// `true` once the user cancelled the confirmation that is waited for.
    confirm_stops: stops::Stops,
    /// A test stands in for the browser of a confirmation.
    #[cfg(test)]
    test_browser: std::sync::OnceLock<fn(&str)>,
}

/// The fragment parameter of a new-device link that carries its secret.
pub const PAIR_PARAM: &str = "harmony-pair";

/// The link secret in a pasted new-device link's fragment, if any.
pub fn link_secret(input: &str) -> Option<String> {
    let (_, fragment) = input.trim().split_once('#')?;
    fragment
        .split('&')
        .find_map(|kv| kv.strip_prefix(PAIR_PARAM)?.strip_prefix('='))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The entry every server lists in its capabilities: core itself.
const CORE_NAMESPACE: &str = "urn:oid:1.3.6.1.4.1.61536.1.1";
/// How long a server has to answer the look before the browser opens.
const CHECK_WAIT: Duration = Duration::from_secs(8);
/// What is said when nothing says which server to use.
pub const NO_SERVER: &str = "Enter your server's address";

/// What is said of an unencrypted address to another machine.
const INSECURE: &str = "This address is not secure. Use https://.";

/// The words for an address that is refused.
fn address_text(refused: AddressError) -> String {
    match refused {
        AddressError::Insecure => INSECURE.to_owned(),
        AddressError::Credentials => {
            "A server address must not hold a user name or password.".into()
        }
        AddressError::Invalid => "That is not a server address.".into(),
    }
}

/// Refuses an address before anything is sent to it. What is no address at all is left to
/// what reads it.
fn check_address(server: &str) -> Result<()> {
    match check_server_url(server) {
        Ok(_) | Err(AddressError::Invalid) => Ok(()),
        Err(refused) => fail(address_text(refused)),
    }
}

/// `localhost:8080` becomes `http://localhost:8080`, `chat.example.org` `https://...`.
pub fn normalize_server(input: &str) -> String {
    let s = input.trim().trim_end_matches('/');
    let full = if s.contains("://") {
        s.to_owned()
    } else {
        with_scheme(s)
    };
    // The form it is kept and compared in. What is refused stays as typed, to be refused.
    server_address(&full).unwrap_or(full)
}

fn with_scheme(s: &str) -> String {
    // The host as it will be sent to: `localhost@other.example` is not this machine.
    let local = reqwest::Url::parse(&format!("https://{s}"))
        .is_ok_and(|url| url.host_str().is_some_and(is_local_host));
    format!("{}://{s}", if local { "http" } else { "https" })
}

/// Whether two addresses name the same host, whatever the scheme and port. This machine's
/// names count as one.
fn same_host(saved: &str, typed: &str) -> bool {
    let host = |server: &str| {
        let url = reqwest::Url::parse(server).ok()?;
        Some(match url.host_str()? {
            "127.0.0.1" | "[::1]" => "localhost".to_owned(),
            host => host.to_owned(),
        })
    };
    matches!((host(saved), host(typed)), (Some(a), Some(b)) if a == b)
}

/// The words for what a sign-in failed with: a refusal from further in, as by a redirect, is
/// said like that of a typed address.
fn login_text(error: &LoginError) -> String {
    match error {
        LoginError::Address(refused) => address_text(*refused),
        error => error.to_string(),
    }
}

fn open_in_browser(url: &str) {
    try_open_in_browser(url);
}

/// The same, saying whether it could.
fn try_open_in_browser(url: &str) -> bool {
    eprintln!("harmony-desktop: open {url} in the browser");
    let opened = open::that_detached(url);
    if let Err(err) = &opened {
        eprintln!("harmony-desktop: cannot open the browser ({err}); open the address by hand");
    }
    opened.is_ok()
}

/// The preview of an invite, asked of `server_url` without any session.
async fn fetch_preview(server_url: &str, code: &str) -> Result<sdk::InvitePreview> {
    check_address(server_url)?;
    let http = harmony_client::tls::http_client().map_err(BackendError)?;
    let url = format!(
        "{}/.p2/harmony-chat/v0/invites/{code}",
        server_url.trim_end_matches('/')
    );
    let response = http
        .get(&url)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| BackendError("Cannot reach that server.".to_owned()))?;
    match response.status().as_u16() {
        200 => response
            .json()
            .await
            .map_err(|_| BackendError("That server sent an unexpected answer.".to_owned())),
        404 | 410 => fail(INVITE_GONE),
        _ => fail("That server did not accept the invite link."),
    }
}

/// The most that is read of an invite's picture.
const MAX_INVITE_PICTURE: usize = 8 * 1024 * 1024;

/// A public image of `server_url`, asked for without any session and decoded. The preview
/// stands without it, so a failure is no error.
async fn fetch_picture(server_url: &str, id: &str) -> Option<Vec<crate::images::Decoded>> {
    let http = harmony_client::tls::http_client().ok()?;
    let url = format!(
        "{}/.p2/harmony-chat/v0/images/{id}",
        server_url.trim_end_matches('/')
    );
    // Any server may be named in an invite: no more is waited for or kept than a picture needs.
    let request = http.get(&url).timeout(Duration::from_secs(5)).send();
    let mut response = request.await.ok()?.error_for_status().ok()?;
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await.ok()? {
        if bytes.len() + part.len() > MAX_INVITE_PICTURE {
            return None;
        }
        bytes.extend_from_slice(&part);
    }
    tokio::task::spawn_blocking(move || crate::images::decode_picture(&bytes).ok())
        .await
        .ok()?
}

fn invite_info(preview: &sdk::InvitePreview, server_url: &str, code: &str) -> InviteInfo {
    let who = preview.inviter["display_name"]
        .as_str()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| preview.inviter_fid());
    let (title, detail) = if preview.is_dm() {
        (who.to_owned(), format!("{who} invites you to chat."))
    } else {
        let members = preview.community["member_count"].as_u64().unwrap_or(0);
        (
            preview.community["name"].as_str().unwrap_or("").to_owned(),
            format!("{members} members, invited by {who}"),
        )
    };
    InviteInfo {
        dm: preview.is_dm(),
        title,
        detail,
        description: preview.community["description"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        members: preview.community["member_count"].as_u64().unwrap_or(0),
        community: preview.community["id"].as_str().map(CommunityId::new),
        signup_available: preview.signup_available,
        server: server_url.to_owned(),
        page_url: format!("{}/invite/{code}", server_url.trim_end_matches('/')),
        icon: None,
    }
}

fn dm_invite(live: &Live, invite: &sdk::Invite) -> DmInvite {
    DmInvite {
        code: invite.code.clone(),
        link: format!(
            "{}/invite/{}",
            live.saved.server.trim_end_matches('/'),
            invite.code
        ),
        expires_at: invite.expires_at.map(map::millis),
        uses: invite.uses,
        max_uses: invite.max_uses,
    }
}

fn mime_of(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("txt" | "md" | "log") => "text/plain",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        Some("mp3") => "audio/mpeg",
        Some("mp4") => "video/mp4",
        _ => "application/octet-stream",
    }
}

impl RealBackend {
    /// A backend for `profile`; the sign-in screen starts with `default_server`, or without
    /// one with the server last signed in to.
    pub fn new(profile: Profile, default_server: Option<&str>) -> Self {
        Self {
            profile,
            resuming: tokio::sync::Mutex::default(),
            abandoned: std::sync::atomic::AtomicBool::default(),
            default_server: default_server.map(normalize_server),
            resolver: None,
            live: Mutex::new(None),
            events: Mutex::new(None),
            uploads: Mutex::new(Uploads::default()),
            device: Mutex::new(None),
            device_epoch: std::sync::atomic::AtomicU64::new(0),
            link_secret: Mutex::new(None),
            signing_in: Mutex::new(None),
            voice: voice::VoiceHost::default(),
            confirm_stops: stops::Stops::default(),
            #[cfg(test)]
            test_browser: std::sync::OnceLock::new(),
        }
    }

    /// The signed-in session's chat client, for the voice media engine (harmony-media's
    /// `glue::factory`).
    /// Replaces how voice joins make their engine's config (tests use fake devices).
    #[cfg(test)]
    pub fn set_voice_config(&self, m: voice::ConfigMaker) {
        self.voice.set_config(m);
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn chat_client(&self) -> Result<Client> {
        Ok(self.live()?.client.clone())
    }

    /// A sign-in from the sign-in screen begins.
    fn new_sign_in(&self) -> SignIn {
        let attempt = SignIn::default();
        lock(&attempt).runtime = tokio::runtime::Handle::try_current().ok();
        *lock(&self.signing_in) = Some(Arc::clone(&attempt));
        attempt
    }

    /// The secret of the pasted new-device link, if its code was opened for `server`.
    fn take_link_secret(&self, server: &str) -> Option<String> {
        let mut kept = lock(&self.link_secret);
        kept.take_if(|(of, _)| of == server)
            .map(|(_, secret)| secret)
    }

    /// Undoes the saving of `new`: the profile has the session of before again, or none.
    fn take_back(&self, new: &SavedSession, was: Option<&SavedSession>) {
        let done = match was {
            Some(was) => self
                .profile
                .replace(Some(&new.session_id), was, None)
                .map(|back| {
                    if back {
                        self.profile.drop_keys(&self.key_file(was));
                        self.profile.remember_server(&was.server);
                    }
                }),
            None => self.profile.forget(Some(&new.session_id), None).map(drop),
        };
        if let Err(e) = done {
            eprintln!("harmony-desktop: warning: {e}");
        }
    }

    /// What follows the browser: the device is made and the client started.
    async fn finish_login(
        &self,
        server: &str,
        hsat: &harmony_client::login::Hsat,
        fid: &str,
        attempt: &SignIn,
    ) -> Result<User> {
        let saved = self.enrol(server, hsat, fid, Some(attempt)).await?;
        self.sign_in_as(saved, Some(attempt), &mut false).await
    }

    fn server_or_default(&self) -> String {
        Backend::default_server(self).unwrap_or_default()
    }

    fn live(&self) -> Result<Arc<Live>> {
        lock(&self.live)
            .clone()
            .map_or_else(|| fail("You are not signed in."), Ok)
    }

    /// Starts the chat client with a session's credentials and waits until the server has sent
    /// the account's state.
    pub async fn sign_in_with(&self, saved: SavedSession) -> Result<User> {
        self.sign_in_as(saved, None, &mut false).await
    }

    /// [`Self::sign_in_with`], as part of a sign-in that "Cancel" can take back.
    /// `passed` is set when it failed for something that may be gone at the next try.
    async fn sign_in_as(
        &self,
        saved: SavedSession,
        attempt: Option<&SignIn>,
        passed: &mut bool,
    ) -> Result<User> {
        let http = harmony_client::tls::http_client().map_err(BackendError)?;
        self.profile.ensure_keys_dir().map_err(BackendError)?;
        // First of all: a second app learns here that another one has the state.
        let store = self.open_keys(&saved).map_err(|e| {
            if e.contains(FileStore::IN_USE) {
                BackendError(ALREADY_RUNNING.into())
            } else {
                BackendError(format!("the key storage: {e}"))
            }
        })?;
        if let Some(attempt) = attempt {
            let mut attempt = lock(attempt);
            if attempt.cancelled {
                return fail(CANCELLED);
            }
            attempt.keys = Some(store.stopper());
        }
        let creds = saved.credentials().map_err(BackendError)?;
        let url = reqwest::Url::parse(&saved.server)
            .map_err(|e| BackendError(format!("server address: {e}")))?;
        let domain = saved
            .fid
            .split_once('@')
            .map_or_else(|| url.host_str().unwrap_or_default(), |(_, d)| d)
            .to_owned();
        let mut config = sdk(ChatClientConfig::new(&saved.server))?;
        config.host.clone_from(&domain);
        if let Some(status) = self.profile.status(&saved.fid) {
            config.status = status;
        }
        let http_resolver = self.resolver.is_none().then(|| {
            harmony_client::certs::HttpCertResolver::new(http.clone())
                .with_server(&domain, &saved.server)
                .blocking()
        });
        let resolver: Arc<dyn CertResolver + Send + Sync> = match (&self.resolver, &http_resolver) {
            (Some(r), _) => Arc::clone(r),
            (None, Some(r)) => Arc::new(r.clone()),
            (None, None) => unreachable!("one of the resolvers exists"),
        };
        let keys = store.stopper();
        // The certificate is renewed before it expires, so the session never needs the browser
        // again while the app runs (and for as long as it is started within a certificate's life).
        let renewing = Arc::new(RenewingTokenSource::new(
            http.clone(),
            &saved.server,
            creds.hsat,
            creds.key,
            creds.cert,
        ));
        let tokens: Arc<dyn TokenSource> = renewing.clone();
        // Before the start, which may renew the certificate by itself.
        let renewals = renewing.subscribe();
        let started = ChatClient::start(config, tokens, store, resolver).await;
        let (client, events) = sdk(started.inspect_err(|e| *passed = passing(e)))?;
        let (ui_tx, ui_rx) = mpsc::unbounded_channel();
        let (first_tx, first_rx) = tokio::sync::oneshot::channel();
        let live = Live::start(
            client,
            saved.clone(),
            domain,
            http,
            http_resolver,
            ui_tx,
            events,
            first_tx,
            self.profile.clone(),
            renewing,
            renewals,
            keys,
        );
        if let Some(attempt) = attempt {
            let mut attempt = lock(attempt);
            if attempt.cancelled {
                live.shutdown();
                return fail(CANCELLED);
            }
            attempt.live = Some(Arc::clone(&live));
        }
        let ready = tokio::time::timeout(Duration::from_secs(30), first_rx).await;
        match ready {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(why))) => {
                *passed = why.starts_with("The connection closed");
                live.shutdown();
                return fail(why);
            }
            _ => {
                *passed = true;
                live.shutdown();
                return fail("The server did not answer in time.");
            }
        }
        let me = live.me();
        // Signed in with a pasted new-device link: prove its secret, so that the device that
        // made the link approves this one without a prompt.
        let secret = self.take_link_secret(&saved.server);
        if let Some(secret) = secret
            && let Err(err) = live.client.request_approval(Some(&secret)).await
        {
            eprintln!("harmony-desktop: warning: proving the new-device link failed: {err}");
        }
        // Held until the client is in place: "Cancel" comes before all of this, or after it.
        let attempt = attempt.map(|a| lock(a));
        if attempt.as_ref().is_some_and(|a| a.cancelled) {
            live.shutdown();
            return fail(CANCELLED);
        }
        // The server accepts the session, whatever it said before.
        self.profile.drop_end_check();
        self.profile.remember_server(&saved.server);
        *lock(&self.events) = Some(ui_rx);
        if let Some(old) = lock(&self.live).replace(live) {
            old.shutdown();
        }
        Ok(me)
    }

    /// Ends the client of the session before: a new sign-in starts.
    fn end_previous(&self) {
        if let Some(old) = lock(&self.live).take() {
            old.end();
        }
    }

    /// Who ended the session of this profile, which is deleted, if it is known or can be asked.
    async fn who_ended(&self) -> Option<SignedOutBy> {
        let (trace, since) = match self.profile.signed_out_note()? {
            SignedOutNote::By { name, at } => return Some(SignedOutBy { name, at }),
            SignedOutNote::Ask { trace, since } => (trace, since),
        };
        let asked = tokio::time::timeout(WHO_WAIT, trace.signed_out_by()).await;
        if let Some(by) = asked.ok()?.ok()? {
            let by = devices::signed_out(by);
            self.profile.note_signed_out(&SignedOutNote::By {
                name: by.name.clone(),
                at: by.at,
            });
            Some(by)
        } else {
            // It would have come by now: the session just ended.
            if crate::backend::now_ms() - since > 60_000 {
                self.profile.drop_note();
            }
            None
        }
    }

    /// Stops the running client but keeps the profile, like closing the app.
    #[cfg(test)]
    pub fn logout_keep_profile(&self) {
        if let Some(live) = lock(&self.live).take() {
            self.voice.end_locally();
            live.shutdown();
        }
    }

    fn sessions_client(live: &Live) -> Result<SessionsClient> {
        SessionsClient::new(
            live.http.clone(),
            &live.saved.server,
            harmony_client::login::Hsat::new(live.saved.hsat.clone()),
        )
        .map_err(|e| BackendError(e.to_string()))
    }

    fn migration_client(live: &Live) -> Result<harmony_client::migration::MigrationClient> {
        harmony_client::migration::MigrationClient::new(
            live.http.clone(),
            &live.saved.server,
            harmony_client::login::Hsat::new(live.saved.hsat.clone()),
        )
        .map_err(|e| BackendError(e.to_string()))
    }

    /// How the user confirms a sensitive action: the system browser, at the identity provider.
    fn step_up() -> StepUpPrompt {
        StepUpPrompt::new(open_in_browser, LOGIN_WAIT)
    }

    /// The same, but [`Backend::cancel_confirmation`] ends the wait.
    fn cancellable_step_up(&self, page: Page) -> StepUpPrompt {
        #[cfg(test)]
        if let Some(browser) = self.test_browser.get().copied() {
            return StepUpPrompt::new(browser, LOGIN_WAIT).stopped_by(self.confirm_stops.add(page));
        }
        Self::step_up().stopped_by(self.confirm_stops.add(page))
    }

    /// Reads an avatar or icon the user chose.
    async fn read_image(path: &std::path::Path) -> Result<(Vec<u8>, &'static str)> {
        let name = path.display().to_string();
        let mime = mime_of(&name);
        if !matches!(mime, "image/png" | "image/jpeg" | "image/webp") {
            return fail("Choose a PNG, JPEG or WebP image.");
        }
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|e| BackendError(format!("{name}: {e}")))?;
        if bytes.len() > 2 * 1024 * 1024 {
            return fail("The image is larger than 2 MB. Choose a smaller one.");
        }
        Ok((bytes, mime))
    }

    /// Encrypts and uploads the files picked earlier, for a message in `channel`.
    async fn upload_pending(
        &self,
        live: &Live,
        channel: &str,
        list: &[Attachment],
    ) -> Result<Vec<harmony_e2ee::attachment::AttachmentRef>> {
        let mut out = Vec::new();
        for a in list {
            let Some(up) = lock(&self.uploads).get(a) else {
                return fail(format!(
                    "{} is no longer available; attach it again.",
                    a.name
                ));
            };
            let sent = live
                .client
                .upload_attachment(channel, &up.name, &up.mime, &up.bytes)
                .await;
            out.push(sent.map_err(|e| match e {
                ChatError::Api {
                    code: ChatErrorCode::PayloadTooLarge,
                    ..
                } => BackendError(format!(
                    "{}: {}",
                    up.name,
                    crate::files::REFUSED_AS_TOO_LARGE
                )),
                e => describe(&e),
            })?);
        }
        Ok(out)
    }

    async fn browser_login(&self, server: &str) -> Result<(harmony_client::login::Hsat, String)> {
        let http = harmony_client::tls::http_client().map_err(BackendError)?;
        let login = LoopbackLogin::start(server, Some("Harmony desktop"))
            .await
            .map_err(|e| BackendError(login_text(&e)))?;
        open_in_browser(login.authorize_url());
        let outcome = login
            .complete(&http, SIGN_IN_WAIT)
            .await
            .map_err(|e| BackendError(login_text(&e)))?;
        let Some(fid) = outcome.session.fid.clone() else {
            return fail("This server does not tell clients the account name; it is too old.");
        };
        Ok((outcome.hsat, fid))
    }

    /// Signs in with the saved session, if `server` is where it is from. A saved address that
    /// is refused now may be given up for an accepted one of the same host, which is kept once
    /// the session resumes there. Its token goes to no other host.
    async fn resume_saved(
        &self,
        saved: SavedSession,
        server: &str,
        attempt: &SignIn,
    ) -> Option<User> {
        let moved = normalize_server(&saved.server) != server;
        if moved
            && !(check_server_url(&saved.server) == Err(AddressError::Insecure)
                && check_server_url(server).is_ok()
                && same_host(&saved.server, server))
        {
            return None;
        }
        let session_id = saved.session_id.clone();
        let saved = SavedSession {
            server: server.to_owned(),
            ..saved
        };
        let me = self
            .sign_in_as(saved, Some(attempt), &mut false)
            .await
            .ok()?;
        if moved && let Err(e) = self.profile.move_server(&session_id, server) {
            eprintln!("harmony-desktop: warning: cannot store the new server address: {e}");
        }
        Some(me)
    }

    /// Who signed out the device of a session that does not resume, asked before its keys are
    /// deleted. A statement that says so ends the profile.
    async fn who_signed_out(&self, saved: &SavedSession) -> Option<SignedOutBy> {
        let store = self.key_store(saved)?;
        let by = sdk::signed_out_by(&saved.server, store).await.ok()??;
        let by = devices::signed_out(by);
        let note = SignedOutNote::By {
            name: by.name.clone(),
            at: by.at,
        };
        match self.profile.forget(Some(&saved.session_id), Some(note)) {
            Ok(Forgot::Deleted) => Some(by),
            // Another sign-in or app is there now: that is not to be taken for signed out.
            Ok(Forgot::Newer | Forgot::InUse) => None,
            Err(e) => {
                eprintln!("harmony-desktop: warning: {e}");
                Some(by)
            }
        }
    }

    /// The session did not resume with `error`: whether that is because it is over, which the
    /// server is asked. Its profile goes when the server says so for the second time.
    async fn may_have_ended(
        &self,
        saved: &SavedSession,
        error: BackendError,
        passed: bool,
    ) -> Result<LoginStatus> {
        let over = "Your session on this device has ended. Sign in again to continue.";
        let why = match live::ask_end(&self.profile, saved).await {
            // Nothing came back: worth another try, unless the session itself is the trouble.
            EndVerdict::Unknown if !error.0.contains("Sign in again") => {
                eprintln!("harmony-desktop: warning: cannot resume the session: {error}");
                return Ok(LoginStatus::Unreachable);
            }
            EndVerdict::Unknown => resume_failed(error),
            EndVerdict::GoesOn => {
                let lapsed = IdCert::from_pem(&saved.cert_pem).is_ok_and(|cert| {
                    let now = crate::backend::now_ms() / 1000;
                    i64::try_from(cert.validity().not_after).is_ok_and(|end| end <= now)
                });
                return goes_on(error, lapsed, passed);
            }
            EndVerdict::Ended => BackendError(over.into()),
            EndVerdict::EndedForGood => {
                let trace = (self.key_store(saved))
                    .and_then(|store| sdk::signed_out_trace(&saved.server, store).ok());
                let note = trace.map(|trace| SignedOutNote::Ask {
                    trace: Box::new(trace),
                    since: crate::backend::now_ms(),
                });
                match self.profile.forget(Some(&saved.session_id), note) {
                    Ok(Forgot::InUse) => return fail(ALREADY_RUNNING),
                    Ok(Forgot::Deleted | Forgot::Newer) => {}
                    Err(e) => eprintln!("harmony-desktop: warning: {e}"),
                }
                BackendError(over.into())
            }
        };
        Err(why)
    }

    fn key_store(&self, saved: &SavedSession) -> Option<FileStore> {
        self.open_keys(saved).ok()
    }

    async fn unlock_profile(&self) -> Result<std::result::Result<(), Unlock>> {
        let profile = self.profile.clone();
        tokio::task::spawn_blocking(move || profile.unlock())
            .await
            .map_err(|e| BackendError(e.to_string()))
    }

    /// Before anything that ends with a new session in the place of the saved one. A try of
    /// the saved one goes first; a session that the key store holds shut is not replaced,
    /// unless its key is gone or the user has given it up. Asked for by hand, so the key
    /// store may prompt.
    pub(super) async fn before_replacing(&self) -> Result<()> {
        drop(self.resuming.lock().await);
        if !self.profile.locked() || self.abandoned.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        match self.unlock_profile().await? {
            Ok(()) | Err(Unlock::Gone) => Ok(()),
            Err(why) => Err(BackendError(format!(
                "The key store of this computer is locked. {why}"
            ))),
        }
    }

    /// The error is the storage's text.
    fn open_keys(&self, saved: &SavedSession) -> std::result::Result<FileStore, String> {
        let keys_dir = self.profile.keys_dir();
        match self.profile.seal_key() {
            Some(key) => {
                FileStore::open_device_sealed(&keys_dir, &saved.fid, &saved.session_id, key)
            }
            None => FileStore::open_device(&keys_dir, &saved.fid, &saved.session_id),
        }
        .map_err(|e| e.0)
    }

    /// The saved session and its key storage, to be held while a sign-in replaces that
    /// session; an error if another app has it.
    fn claim_keys(&self) -> Result<(Option<SavedSession>, Option<FileStore>)> {
        let saved = self.profile.load().ok().flatten();
        let claim = match saved.as_ref().map(|s| self.open_keys(s)) {
            Some(Ok(store)) => Some(store),
            Some(Err(e)) if e.contains(FileStore::IN_USE) => return fail(ALREADY_RUNNING),
            // Unreadable keys are no reason not to sign in again.
            Some(Err(_)) | None => None,
        };
        // A session that cannot be read, or a sign-in that finished at the same moment.
        if self.other_keys_in_use(claim.as_ref().and(saved.as_ref())) {
            return fail(ALREADY_RUNNING);
        }
        Ok((saved, claim))
    }

    /// Whether key files other than those of `claimed` are locked.
    fn other_keys_in_use(&self, claimed: Option<&SavedSession>) -> bool {
        let ours = claimed.map(|s| self.key_file(s));
        self.profile.keys_in_use(ours.as_deref())
    }

    fn key_file(&self, saved: &SavedSession) -> std::path::PathBuf {
        FileStore::path_for(&self.profile.keys_dir(), &saved.fid, &saved.session_id)
    }

    /// Makes the session's key, has the server issue its ID-Cert and keeps the result in the
    /// profile.
    async fn enrol(
        &self,
        server: &str,
        hsat: &harmony_client::login::Hsat,
        fid: &str,
        attempt: Option<&SignIn>,
    ) -> Result<SavedSession> {
        if let Some(attempt) = attempt {
            let cancelled = {
                let mut attempt = lock(attempt);
                if !attempt.cancelled {
                    attempt.token = Some((server.to_owned(), hsat.clone()));
                }
                attempt.cancelled
            };
            if cancelled {
                // Approved in the same moment: "Cancel" did not know of the session yet.
                end_new_session(server.to_owned(), hsat.clone()).await;
                return fail(CANCELLED);
            }
        }
        self.end_previous();
        let (was, claim) = self.claim_keys()?;
        let http = harmony_client::tls::http_client().map_err(BackendError)?;
        let enrolled = enroll(&http, server, hsat, fid)
            .await
            .map_err(|e| BackendError(login_text(&e)))?;
        let kept = SavedSession::new(
            server,
            fid,
            enrolled.session_id.as_str(),
            hsat,
            &enrolled.key,
            &enrolled.cert,
        )
        .and_then(|saved| {
            let mut attempt = attempt.map(|a| lock(a));
            if attempt.as_ref().is_some_and(|a| a.cancelled) {
                return Err(CANCELLED.to_owned());
            }
            // Another app may have signed in while the server was asked.
            let ours = claim.as_ref().and(was.as_ref()).map(|s| self.key_file(s));
            let was_id = was.as_ref().map(|s| s.session_id.as_str());
            if self.profile.replace(was_id, &saved, ours.as_deref())? {
                // Before the files of the session before go: one of them is its lock.
                drop(claim);
                if let Some(attempt) = &mut attempt {
                    attempt.saved = Some((saved.clone(), was));
                }
                Ok(saved)
            } else {
                Err(ALREADY_RUNNING.to_owned())
            }
        });
        let saved = match kept {
            Ok(saved) => saved,
            Err(e) => {
                // The server has the new device already, which nobody will have.
                end_new_session(server.to_owned(), hsat.clone()).await;
                return fail(e);
            }
        };
        // A sign-in that can still be cancelled keeps them until its answer is taken.
        if attempt.is_none() {
            self.profile.drop_keys(&self.key_file(&saved));
        }
        Ok(saved)
    }

    /// Finishes a sign-in whose browser step happened elsewhere: `hsat` came out of the login
    /// of a script or test. Does what the app does after the browser returns. Without a
    /// window, so it can run in scripts (`harmony-desktop --enrol`).
    pub async fn enrol_with_hsat(&self, server: &str, hsat: &str) -> Result<User> {
        // Before anything is asked of a server.
        self.before_replacing().await?;
        drop(self.claim_keys()?);
        let server = normalize_server(server);
        check_address(&server)?;
        let http = harmony_client::tls::http_client().map_err(BackendError)?;
        let hsat = harmony_client::login::Hsat::new(hsat);
        let records = SessionsClient::new(http, &server, hsat.clone())
            .map_err(|e| BackendError(login_text(&e)))?
            .list()
            .await
            .map_err(|e| BackendError(login_text(&e)))?;
        let Some(fid) = records.into_iter().find(|r| r.current).and_then(|r| r.fid) else {
            return fail("The server did not name the account of this token.");
        };
        let saved = self.enrol(&server, &hsat, &fid, None).await?;
        self.sign_in_with(saved).await
    }
}

/// Ends, at the server, a session whose sign-in came to nothing.
async fn end_new_session(server: String, hsat: harmony_client::login::Hsat) {
    let ended = async {
        let http = harmony_client::tls::http_client()?;
        let sessions = SessionsClient::new(http, &server, hsat).map_err(|e| e.to_string())?;
        sessions.logout().await.map_err(|e| e.to_string())
    };
    if let Err(e) = ended.await {
        eprintln!("harmony-desktop: warning: cannot end the new session: {e}");
    }
}

/// What the sign-in under way has made so far, for "Cancel" to take back.
#[derive(Default)]
struct Attempt {
    cancelled: bool,
    /// Gives up the key file.
    keys: Option<sdk::FileStoreStop>,
    /// The client, from its start on.
    live: Option<Arc<Live>>,
    /// The token of the session the browser made, and its server.
    token: Option<(String, harmony_client::login::Hsat)>,
    /// The session this sign-in saved, and the one that was saved before it.
    saved: Option<(SavedSession, Option<SavedSession>)>,
    runtime: Option<tokio::runtime::Handle>,
}

type SignIn = Arc<Mutex<Attempt>>;

/// Whether a message request for this conversation is on the list.
async fn request_listed(live: &Live, channel: &str) -> Result<bool> {
    let listed = sdk(live.client.list_dm_requests().await)?;
    Ok(listed.iter().any(|r| r.channel_id == channel))
}

impl Backend for RealBackend {
    fn default_server(&self) -> Option<String> {
        self.default_server
            .clone()
            .or_else(|| self.profile.last_server())
    }

    fn update_server(&self) -> Option<String> {
        let server = self.profile.last_server();
        let server = server.or_else(|| self.default_server.clone())?;
        Some(normalize_server(&server))
    }

    fn check_server(&self, server: String) -> Fut<'_, ()> {
        Box::pin(async move {
            // Every server says what it can do, without a session (core §13).
            let http = harmony_client::tls::http_client().map_err(BackendError)?;
            let url = normalize_server(&server);
            check_address(&url)?;
            let asked = harmony_client::extensions::fetch(&http, &url);
            match tokio::time::timeout(CHECK_WAIT, asked).await {
                Ok(Ok(c)) if c.extension(CORE_NAMESPACE).is_some() => Ok(()),
                Ok(Err(e @ LoginError::Address(_))) => fail(login_text(&e)),
                _ => fail(unreachable_server(&server)),
            }
        })
    }

    fn profile_name(&self) -> Option<String> {
        self.profile
            .dir()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| n != "default")
    }

    fn abandon_old_session(&self) {
        self.abandoned
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn unlock_key_store(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            let unlocked = self.unlock_profile().await?;
            unlocked.map_err(|e| BackendError(e.to_string()))
        })
    }

    fn login_status(&self) -> Fut<'_, LoginStatus> {
        Box::pin(async move {
            if let Ok(live) = self.live() {
                return Ok(LoginStatus::SignedIn(live.me()));
            }
            // One look at the saved session at a time, and none while a sign-in replaces it.
            let _resuming = self.resuming.lock().await;
            // Not read, and so not prompted for, until somebody asks (`unlock_key_store`).
            // A store that was not there has shown nobody a prompt: that one is asked again.
            if self.profile.locked() {
                if !self.profile.store_away() {
                    return Ok(LoginStatus::KeyStoreLocked);
                }
                match self.unlock_profile().await? {
                    Ok(()) => {}
                    Err(Unlock::Away(_)) => return Ok(LoginStatus::KeyStoreAway),
                    Err(_) => return Ok(LoginStatus::KeyStoreLocked),
                }
            }
            let Some(saved) = self.profile.load().map_err(BackendError)? else {
                return Ok(match self.who_ended().await {
                    Some(by) => LoginStatus::EndedBy(by),
                    None => LoginStatus::SignedOut,
                });
            };
            // For the sign-in screen, should the session not resume.
            self.profile.remember_server(&saved.server);
            // Nothing is sent to it, and the session and its keys stay as they are.
            check_address(&saved.server)?;
            let mut passed = false;
            match self.sign_in_as(saved.clone(), None, &mut passed).await {
                Ok(me) => Ok(LoginStatus::SignedIn(me)),
                Err(e) if e.0 == ALREADY_RUNNING => Ok(LoginStatus::AlreadyRunning),
                Err(e) => match Box::pin(self.who_signed_out(&saved)).await {
                    Some(by) => Ok(LoginStatus::EndedBy(by)),
                    None => self.may_have_ended(&saved, e, passed).await,
                },
            }
        })
    }

    fn start_login(&self, server: Option<String>) -> Fut<'_, User> {
        Box::pin(async move {
            let attempt = self.new_sign_in();
            self.before_replacing().await?;
            lock(&self.uploads).clear();
            self.end_previous();
            // Another app's session is not to be replaced: not after a browser step either.
            drop(self.claim_keys()?);
            let server = server
                .filter(|s| !s.trim().is_empty())
                .map_or_else(|| self.server_or_default(), |s| normalize_server(&s));
            check_address(&server)?;
            if let Ok(Some(saved)) = self.profile.load()
                && let Some(me) = self.resume_saved(saved, &server, &attempt).await
            {
                return Ok(me);
            }
            let (hsat, fid) = self.browser_login(&server).await?;
            self.finish_login(&server, &hsat, &fid, &attempt).await
        })
    }

    fn cancel_confirmation(&self, page: Option<Page>) {
        self.confirm_stops.stop(page);
    }

    fn cancel_sign_in(&self) {
        let Some(attempt) = lock(&self.signing_in).take() else {
            return;
        };
        // The sign-in may still run until its task sees that it was stopped: it finds this.
        let mut attempt = lock(&attempt);
        attempt.cancelled = true;
        if let Some(keys) = attempt.keys.take() {
            keys.close();
        }
        if let Some(live) = attempt.live.take() {
            let mut current = lock(&self.live);
            if current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &live)) {
                *current = None;
                *lock(&self.events) = None;
            }
            live.shutdown();
        }
        if let Some((new, was)) = attempt.saved.take() {
            self.take_back(&new, was.as_ref());
        }
        // Best effort: the account keeps no device that nobody has.
        if let Some((server, hsat)) = attempt.token.take()
            && let Some(runtime) = &attempt.runtime
        {
            runtime.spawn(end_new_session(server, hsat));
        }
    }

    fn chosen_presence(&self) -> Option<Presence> {
        let live = lock(&self.live);
        live.as_ref()
            .map(|l| map::presence_from(&l.chosen_status()))
    }

    fn sign_in_done(&self) {
        let Some(attempt) = lock(&self.signing_in).take() else {
            return;
        };
        if let Some((saved, _)) = &lock(&attempt).saved {
            self.profile.drop_keys(&self.key_file(saved));
        }
    }

    fn logout(&self) -> Fut<'_, KeyRemoval> {
        Box::pin(async move {
            // Nothing picked here may end up in another account.
            lock(&self.uploads).clear();
            let live = lock(&self.live).take();
            let mut key = KeyRemoval::NoKey;
            if let Some(live) = live {
                // The call first (the session is still valid), with a short wait: the
                // microphone, camera and screen are released whatever the host does.
                self.voice.end_for_sign_out(&live).await;
                // The keys on this computer go before the server is asked: it may not answer.
                // The client goes on from memory.
                live.stop_saving();
                let deleted = self.profile.forget(Some(&live.saved.session_id), None);
                // Takes this device's key away too; without that, the session is still ended.
                key = Box::pin(live.client.sign_out())
                    .await
                    .map_or(KeyRemoval::Pending, devices::key);
                live.end();
                // A newer session stays: it is not the one signed out here.
                if deleted.map_err(BackendError)? == Forgot::InUse {
                    return fail(KEYS_IN_USE);
                }
                // Only the user's own sign-out forgets the chosen status.
                self.profile.drop_status(&live.saved.fid);
            } else {
                let saved = self.profile.load().ok().flatten();
                if self.profile.forget(None, None).map_err(BackendError)? == Forgot::InUse {
                    return fail(KEYS_IN_USE);
                }
                if let Some(saved) = saved {
                    self.profile.drop_status(&saved.fid);
                }
            }
            Ok(key)
        })
    }

    fn list_sessions(&self) -> Fut<'_, Vec<SessionInfo>> {
        Box::pin(async move {
            let live = self.live()?;
            let records = Self::sessions_client(&live)?
                .list()
                .await
                .map_err(|e| BackendError(e.to_string()))?;
            Ok(records
                .into_iter()
                .map(|r| SessionInfo {
                    id: SessionId::new(r.id),
                    device: r.client_hint.unwrap_or_else(|| "Unknown device".to_owned()),
                    location: r
                        .session_id
                        .clone()
                        .unwrap_or_else(|| "not activated".to_owned()),
                    last_active: map::millis(r.last_seen_at.saturating_mul(1000)),
                    current: r.current,
                    session_id: r.session_id,
                })
                .collect())
        })
    }

    fn revoke_session(&self, id: SessionId) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            Self::sessions_client(&live)?
                .revoke(&id.0)
                .await
                .map_err(|e| BackendError(e.to_string()))
        })
    }

    fn revoke_other_sessions(&self) -> Fut<'_, usize> {
        Box::pin(async move {
            let live = self.live()?;
            let done = sdk(live
                .client
                .sign_out_others(&self.cancellable_step_up(Page::Devices))
                .await)?;
            if let Some(text) = crate::devices::key_text(devices::key(done.key), false) {
                live.notice(text);
            }
            Ok(done.count)
        })
    }

    fn sign_out_device(&self, session: String) -> Fut<'_, KeyRemoval> {
        Box::pin(async move {
            let live = self.live()?;
            Ok(devices::key(sdk(live
                .client
                .sign_out_device(&session)
                .await)?))
        })
    }

    fn pending_sign_outs(&self) -> Fut<'_, Vec<String>> {
        Box::pin(async move { sdk(self.live()?.client.pending_sign_outs().await) })
    }

    fn approved_through(&self, sessions: Vec<String>) -> Fut<'_, Vec<ApprovedDevice>> {
        Box::pin(async move {
            let live = self.live()?;
            let found = sdk(live.client.approved_through(&sessions).await)?;
            Ok(found
                .into_iter()
                .map(|d| ApprovedDevice {
                    session_id: d.session_id,
                    approved_at: map::millis(d.approved_at),
                    current: d.current,
                })
                .collect())
        })
    }

    fn report_lost(&self, sessions: Vec<String>, keep: Vec<String>) -> Fut<'_, LostReport> {
        Box::pin(async move {
            let live = self.live()?;
            Ok(devices::report(sdk(live
                .client
                .report_lost(&sessions, &keep, &self.cancellable_step_up(Page::Devices))
                .await)?))
        })
    }

    fn replace_backup_key(&self) -> Fut<'_, LostBackup> {
        Box::pin(async move {
            let live = self.live()?;
            Ok(devices::backup(sdk(live
                .client
                .replace_backup_key(&self.cancellable_step_up(Page::Devices))
                .await)?))
        })
    }

    fn backup_info(&self) -> Fut<'_, BackupInfo> {
        Box::pin(async move {
            let live = self.live()?;
            let status = sdk(live.client.vault_status().await)?;
            // If it cannot be told, the new key is offered and says so itself.
            let none = matches!(live.client.takes_revocations().await, Ok(false));
            Ok(devices::backup_info(status, none))
        })
    }

    fn old_backup_ways(&self) -> Fut<'_, Vec<OldWay>> {
        Box::pin(async move {
            let live = self.live()?;
            let ways = sdk(live.client.old_vault_wrappers().await)?;
            Ok(ways.iter().map(devices::old_way).collect())
        })
    }

    fn no_backup_later(&self) -> Fut<'_, bool> {
        Box::pin(async move {
            Ok(devices::is_put_off(
                self.profile.dir(),
                &self.live()?.saved.fid,
                u64::try_from(crate::backend::now_ms()).unwrap_or(0),
            ))
        })
    }

    fn put_off_no_backup(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            devices::put_off(
                self.profile.dir(),
                &self.live()?.saved.fid,
                u64::try_from(crate::backend::now_ms()).unwrap_or(0),
            );
            Ok(())
        })
    }

    fn backup_at_risk(&self) -> Fut<'_, bool> {
        Box::pin(async move {
            Ok(devices::at_risk(
                self.profile.dir(),
                &self.live()?.saved.fid,
            ))
        })
    }

    fn set_backup_at_risk(&self, on: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            devices::set_at_risk(self.profile.dir(), &self.live()?.saved.fid, on);
            Ok(())
        })
    }

    fn set_community_icon(&self, community: CommunityId, path: PathBuf) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            let (bytes, mime) = Self::read_image(&path).await?;
            let id = sdk(live.client.upload_image(&bytes, mime).await)?;
            sdk(live
                .client
                .set_community_icon(&community.0, Some(&id))
                .await)?;
            Ok(())
        })
    }

    fn update_community(
        &self,
        community: CommunityId,
        name: String,
        description: String,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live
                .client
                .update_community(&community.0, Some(name.trim()), Some(description.trim()))
                .await)?;
            Ok(())
        })
    }

    fn delete_community(&self, community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live.client.delete_community(&community.0).await)?;
            Ok(())
        })
    }

    fn report_message(
        &self,
        channel: ChannelId,
        id: MessageId,
        reason: String,
        comment: String,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live
                .client
                .report_message(&channel.0, &id.0, &reason, Some(&comment))
                .await)?;
            Ok(())
        })
    }

    fn audit_log(&self, community: CommunityId, before: Option<String>) -> Fut<'_, AuditPage> {
        Box::pin(async move { self.live()?.audit(&community.0, before).await })
    }

    fn list_reports(&self, community: CommunityId) -> Fut<'_, Vec<ReportItem>> {
        Box::pin(async move { self.live()?.reports(&community.0).await })
    }

    fn act_on_report(&self, report: ReportItem, action: ReportAction) -> Fut<'_, ()> {
        Box::pin(async move { self.live()?.act(&report, action).await })
    }

    fn moderate_member(
        &self,
        community: CommunityId,
        user: UserId,
        action: crate::backend::MemberAction,
        reason: Option<String>,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.live()?
                .moderate_member(&community, &user, action, reason.as_deref())
                .await
        })
    }

    fn set_slowmode(&self, channel: ChannelId, seconds: u32) -> Fut<'_, ()> {
        Box::pin(async move {
            sdk(self.live()?.client.set_slowmode(&channel.0, seconds).await).map(drop)
        })
    }

    fn content_rules(&self, community: CommunityId) -> Fut<'_, Vec<RuleSpec>> {
        Box::pin(async move { self.live()?.rules_of(&community.0).await })
    }

    fn set_content_rules(&self, community: CommunityId, rules: Vec<RuleSpec>) -> Fut<'_, ()> {
        Box::pin(async move { self.live()?.set_rules(&community.0, &rules).await })
    }

    fn roles(&self, community: CommunityId) -> Fut<'_, RoleSet> {
        Box::pin(async move { self.live()?.roles(&community.0).await })
    }

    fn create_role(&self, community: CommunityId, name: String) -> Fut<'_, RoleId> {
        Box::pin(async move { self.live()?.create_role(&community.0, &name).await })
    }

    fn save_role(&self, community: CommunityId, role: RoleId, patch: RolePatch) -> Fut<'_, ()> {
        Box::pin(async move { self.live()?.save_role(&community.0, &role.0, &patch).await })
    }

    fn delete_role(&self, _community: CommunityId, role: RoleId) -> Fut<'_, ()> {
        Box::pin(async move { sdk(self.live()?.client.delete_role(&role.0).await) })
    }

    fn move_roles(&self, community: CommunityId, positions: Vec<(RoleId, i32)>) -> Fut<'_, ()> {
        Box::pin(async move { self.live()?.move_roles(&community.0, &positions).await })
    }

    fn set_member_roles(
        &self,
        community: CommunityId,
        user: UserId,
        roles: Vec<RoleId>,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.live()?
                .set_member_roles(&community.0, &user, &roles)
                .await
        })
    }

    fn account_info(&self) -> Fut<'_, AccountInfo> {
        Box::pin(async move {
            let me = self.account()?.me().await.map_err(account::bad)?;
            Ok(AccountInfo {
                username: me.user.username,
                name: me.user.display_name,
                email: me.user.email.unwrap_or_default(),
                is_admin: me.is_admin,
                passkeys: me.passkeys.into_iter().map(account::passkey).collect(),
            })
        })
    }

    fn update_profile(&self, name: String, email: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.account()?
                .update_profile(
                    &self.cancellable_step_up(Page::Account),
                    Some(name.trim()),
                    Some(email.trim()),
                )
                .await
                .map(drop)
                .map_err(account::bad)
        })
    }

    fn new_device_link(&self) -> Fut<'_, AccessLink> {
        Box::pin(async move {
            let link = self
                .account()?
                .login_link(&self.cancellable_step_up(Page::Account), Some(15))
                .await
                .map_err(account::bad)?;
            let mut link = account::link(link);
            // The device given the link proves its secret and is approved without asking
            // (§4.2.7). The fragment never reaches a server.
            if let Ok(live) = self.live() {
                link.url = format!(
                    "{}#{PAIR_PARAM}={}",
                    link.url,
                    live.client.new_device_link_secret()
                );
            }
            Ok(link)
        })
    }

    fn bots(&self) -> Fut<'_, Vec<BotInfo>> {
        self.bots_impl()
    }

    fn create_bot(&self, username: String, name: String) -> Fut<'_, BotCreated> {
        self.create_bot_impl(username, name)
    }

    fn delete_bot(&self, id: String) -> Fut<'_, ()> {
        self.delete_bot_impl(id)
    }

    fn add_bot_key(&self, id: String, name: String) -> Fut<'_, KeyCreated> {
        self.add_bot_key_impl(id, name)
    }

    fn delete_bot_key(&self, id: String, key: String) -> Fut<'_, ()> {
        self.delete_bot_key_impl(id, key)
    }

    fn preview_sign_in(&self, code: String) -> Fut<'_, SignInRequest> {
        self.preview_sign_in_impl(code)
    }

    fn approve_sign_in(&self, code: String) -> Fut<'_, ()> {
        self.approve_sign_in_impl(code)
    }

    fn deny_sign_in(&self, code: String) -> Fut<'_, ()> {
        self.deny_sign_in_impl(code)
    }

    fn start_device_sign_in(&self, server: Option<String>) -> Fut<'_, SignInCode> {
        self.start_device_sign_in_impl(server)
    }

    fn finish_device_sign_in(&self) -> Fut<'_, User> {
        self.finish_device_sign_in_impl()
    }

    fn cancel_device_sign_in(&self) {
        self.cancel_device_sign_in_impl();
    }

    fn cancel_new_device_link(&self, code: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.account()?
                .cancel_login_link(&code)
                .await
                .map_err(account::bad)
        })
    }

    fn open_signin_code(&self, server: Option<String>, input: String) -> Fut<'_, ()> {
        Box::pin(async move {
            let typed = server.filter(|s| !s.trim().is_empty());
            let server = typed
                .as_deref()
                .map_or_else(|| self.server_or_default(), normalize_server);
            check_address(&server)?;
            *lock(&self.link_secret) = link_secret(&input).map(|s| (server.clone(), s));
            let input = parse_one_time(&input).map_err(|e| BackendError(e.to_string()))?;
            let http = harmony_client::tls::http_client().map_err(BackendError)?;
            let unreachable =
                || BackendError(unreachable_server(typed.as_deref().unwrap_or(&server)));
            let origin = tokio::time::timeout(CHECK_WAIT, idp_origin(&http, &server))
                .await
                .map_err(|_| unreachable())?
                .map_err(|e| match e {
                    LoginError::Address(_) => BackendError(login_text(&e)),
                    _ => unreachable(),
                })?;
            let link = link_to_open(&input, &origin).map_err(|e| {
                BackendError(match e {
                    OneTimeError::WrongHost => {
                        "This link is for another server than the one above.".to_owned()
                    }
                    e => e.to_string(),
                })
            })?;
            open_in_browser(&link);
            Ok(())
        })
    }

    fn remove_my_passkey(&self, id: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.account()?
                .remove_passkey(&self.cancellable_step_up(Page::Account), &id)
                .await
                .map_err(account::bad)
        })
    }

    fn export_my_data(&self) -> Fut<'_, String> {
        Box::pin(async move {
            let live = self.live()?;
            let client = Self::migration_client(&live)?;
            let bytes = client
                .export(Some(&self.cancellable_step_up(Page::Account)))
                .await
                .map_err(account::bad)?;
            let fid = live
                .saved
                .fid
                .parse()
                .map_err(|_| BackendError("Your account name is not valid.".into()))?;
            let name = harmony_client::migration::new_export_name(&fid);
            let path = crate::files::write_new(&crate::files::downloads_dir(), &name, &bytes)
                .await
                .map_err(BackendError)?;
            Ok(path.display().to_string())
        })
    }

    fn delete_my_account(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            Self::migration_client(&live)?
                .delete_account(Some(&self.cancellable_step_up(Page::Account)))
                .await
                .map_err(account::bad)
        })
    }

    fn start_account_move(&self, new_account: String) -> Fut<'_, Moved> {
        Box::pin(async move {
            let live = self.live()?;
            let target: harmony_core::fid::Fid = new_account
                .trim()
                .parse()
                .map_err(|_| BackendError("The new account must look like name@server.".into()))?;
            let me: harmony_core::fid::Fid = live
                .saved
                .fid
                .parse()
                .map_err(|_| BackendError("Your account name is not valid.".into()))?;
            if target == me {
                return fail("That is this account. Enter your new one.");
            }
            let creds = live.saved.credentials().map_err(BackendError)?;
            let client = Self::migration_client(&live)?;
            // A copy of the data first: it is also the step-up confirmation in the browser.
            let bytes = client
                .export(Some(&self.cancellable_step_up(Page::Account)))
                .await
                .map_err(account::bad)?;
            let name = harmony_client::migration::new_export_name(&me);
            let path = crate::files::write_new(&crate::files::downloads_dir(), &name, &bytes)
                .await
                .map_err(BackendError)?;
            let status = client
                .request_redirect(
                    &me,
                    &target,
                    creds
                        .cert
                        .session_id()
                        .ok_or_else(|| account::bad("no session"))?,
                    &[(creds.cert.serial().clone(), &creds.key)],
                )
                .await
                .map_err(account::bad)?;
            let active = status == "active";
            // Without the link the steps are written out: the move has gone through either way.
            let link = if active {
                None
            } else {
                live.client.finish_move_link(&me, &target).await
            };
            Ok(Moved {
                active,
                file: Some(path.display().to_string()),
                link,
                brought: None,
            })
        })
    }

    fn finish_account_move(&self, old_account: String) -> Fut<'_, Moved> {
        Box::pin(async move {
            let live = self.live()?;
            let source: harmony_core::fid::Fid = old_account
                .trim()
                .parse()
                .map_err(|_| BackendError("The old account must look like name@server.".into()))?;
            let me: harmony_core::fid::Fid = live
                .saved
                .fid
                .parse()
                .map_err(|_| BackendError("Your account name is not valid.".into()))?;
            let creds = live.saved.credentials().map_err(BackendError)?;
            let status = if source.domain().eq_ignore_ascii_case(me.domain()) {
                Self::migration_client(&live)?
                    .confirm_redirect(&source)
                    .await
            } else {
                // The old server knows this account only as a guest: prove the key (core §6.8).
                // Named by its host, `domain` or `domain:port` (core §3.1), and reached where
                // discovery says.
                let host = source.host();
                let url = live
                    .client
                    .old_server_url(&source)
                    .await
                    .map_err(BackendError)?;
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let guest = harmony_client::federation::FederationClient::new(live.http.clone())
                    .acquire_fsat(&url, &host, &me, creds.cert.serial(), &creds.key, now)
                    .await
                    .map_err(account::bad)?;
                harmony_client::migration::MigrationClient::new(
                    live.http.clone(),
                    &url,
                    harmony_client::login::Hsat::new(guest.token.expose().to_owned()),
                )
                .map_err(account::bad)?
                .confirm_redirect(&source)
                .await
            }
            .map_err(account::bad)?;
            let active = status == "active";
            // The move is confirmed by now: what does not come along is said, not an error.
            let brought = if active {
                let brought = live.client.bring_communities(&source).await;
                let live = Arc::clone(&live);
                tokio::spawn(async move { live.load_brought().await });
                Some(brought)
            } else {
                None
            };
            Ok(Moved {
                active,
                file: None,
                link: None,
                brought,
            })
        })
    }

    fn needs_passkey(&self) -> Fut<'_, bool> {
        Box::pin(async move { self.account()?.needs_passkey().await.map_err(account::bad) })
    }

    fn passkeys_link(&self) -> Option<String> {
        // Not a login link: that takes a passkey, which a user without any cannot give. All
        // that opens or shows the address gets it here.
        Some(passkeys_page(&self.live().ok()?.saved.server))
    }

    fn add_passkey(&self) -> Fut<'_, Option<&'static str>> {
        use crate::passkey_gate::{PasskeyPage, passkey_page};
        Box::pin(async move {
            let answer = self.account()?.passkey_link().await;
            match passkey_page(answer) {
                // Not through `try_open_in_browser`, which logs the address.
                PasskeyPage::Once(link) => match open::that_detached(link) {
                    Ok(()) => Ok(None),
                    Err(_) => fail("Your browser did not open."),
                },
                PasskeyPage::Refused(what) => Ok(Some(what)),
                PasskeyPage::Ordinary(note) => self.manage_passkeys().await.map(|()| note),
            }
        })
    }

    fn manage_passkeys(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            let Some(link) = self.passkeys_link() else {
                return fail("Not signed in.");
            };
            if !try_open_in_browser(&link) {
                return fail(format!("Your browser did not open. Open {link} yourself."));
            }
            Ok(())
        })
    }

    fn admin_users(&self, search: String) -> Fut<'_, Vec<AdminUser>> {
        Box::pin(async move {
            let list = self
                .account()?
                .users(search.trim(), 1)
                .await
                .map_err(account::bad)?;
            Ok(list.users.into_iter().map(account::user).collect())
        })
    }

    fn admin_user(&self, id: String) -> Fut<'_, AdminUserDetail> {
        Box::pin(async move {
            let d = self.account()?.user(&id).await.map_err(account::bad)?;
            Ok(AdminUserDetail {
                user: account::user(d.user),
                passkeys: d.passkeys.into_iter().map(account::passkey).collect(),
                sessions: d
                    .sessions
                    .into_iter()
                    .map(|r| {
                        (
                            r.id,
                            r.client_hint.unwrap_or_else(|| "Unknown device".to_owned()),
                            map::millis(r.last_seen_at.saturating_mul(1000)),
                        )
                    })
                    .collect(),
            })
        })
    }

    fn admin_create_user(
        &self,
        username: String,
        email: String,
        name: String,
    ) -> Fut<'_, AdminUser> {
        Box::pin(async move {
            let u = self
                .account()?
                .create_user(username.trim(), email.trim(), name.trim())
                .await
                .map_err(account::bad)?;
            Ok(account::user(u))
        })
    }

    fn admin_update_user(&self, id: String, name: String, email: String) -> Fut<'_, AdminUser> {
        Box::pin(async move {
            let u = self
                .account()?
                .update_user(
                    &self.cancellable_step_up(Page::Admin),
                    &id,
                    Some(name.trim()),
                    Some(email.trim()),
                )
                .await
                .map_err(account::bad)?;
            Ok(account::user(u))
        })
    }

    fn admin_set_disabled(&self, id: String, disabled: bool) -> Fut<'_, AdminUser> {
        Box::pin(async move {
            let client = self.account()?;
            let u = if disabled {
                client
                    .disable_user(&self.cancellable_step_up(Page::Admin), &id)
                    .await
            } else {
                client.enable_user(&id).await
            };
            u.map(account::user).map_err(account::bad)
        })
    }

    fn admin_set_admin(&self, id: String, admin: bool) -> Fut<'_, AdminUser> {
        Box::pin(async move {
            self.account()?
                .set_user_admin(&self.cancellable_step_up(Page::Admin), &id, admin)
                .await
                .map(account::user)
                .map_err(account::bad)
        })
    }

    fn admin_delete_user(&self, id: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.account()?
                .delete_user(&self.cancellable_step_up(Page::Admin), &id)
                .await
                .map_err(account::bad)
        })
    }

    fn admin_login_link(&self, id: String) -> Fut<'_, AccessLink> {
        Box::pin(async move {
            let link = self
                .account()?
                .user_login_link(&self.cancellable_step_up(Page::Admin), &id, Some(60))
                .await
                .map_err(account::bad)?;
            Ok(account::link(link))
        })
    }

    fn admin_remove_passkey(&self, id: String, passkey: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.account()?
                .remove_user_passkey(&self.cancellable_step_up(Page::Admin), &id, &passkey)
                .await
                .map_err(account::bad)
        })
    }

    fn admin_servers(&self, search: String, page: u64) -> Fut<'_, ServerList> {
        Box::pin(async move {
            let list = self
                .account()?
                .servers(search.trim(), page)
                .await
                .map_err(account::bad)?;
            Ok(ServerList {
                servers: list.servers.into_iter().map(account::server).collect(),
                pages: list.pages,
            })
        })
    }

    fn admin_block_server(
        &self,
        domain: String,
        subdomains: bool,
        note: String,
    ) -> Fut<'_, ServerInfo> {
        Box::pin(async move {
            let note = Some(note.trim()).filter(|n| !n.is_empty());
            self.account()?
                .block_server(
                    &self.cancellable_step_up(Page::Admin),
                    &domain,
                    subdomains,
                    note,
                )
                .await
                .map(account::server)
                .map_err(account::bad)
        })
    }

    fn admin_unblock_server(&self, domain: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.account()?
                .unblock_server(&self.cancellable_step_up(Page::Admin), &domain)
                .await
                .map_err(account::bad)
        })
    }

    fn admin_reports(&self, closed: bool, page: u64) -> Fut<'_, ReportPage> {
        Box::pin(async move {
            let status = if closed { "closed" } else { "open" };
            let list = self
                .account()?
                .reports(Some(status), None, None, page)
                .await
                .map_err(account::bad)?;
            Ok(ReportPage {
                reports: list.reports.into_iter().map(account::report).collect(),
                open: list.open,
                pages: list.pages,
            })
        })
    }

    fn admin_report(&self, kind: ReportKind, id: String) -> Fut<'_, ReportDetail> {
        Box::pin(async move {
            self.account()?
                .report(account::report_kind(kind), &id)
                .await
                .map(account::report_detail)
                .map_err(account::bad)
        })
    }

    fn admin_set_report_status(
        &self,
        kind: ReportKind,
        id: String,
        status: ReportStatus,
    ) -> Fut<'_, ReportDetail> {
        Box::pin(async move {
            self.account()?
                .set_report_status(
                    account::report_kind(kind),
                    &id,
                    account::report_status(status),
                    None,
                )
                .await
                .map(account::report_detail)
                .map_err(account::bad)
        })
    }

    fn admin_communities(&self, search: String, page: u64) -> Fut<'_, AdminCommunityPage> {
        Box::pin(async move {
            let list = self
                .account()?
                .communities(search.trim(), page)
                .await
                .map_err(account::bad)?;
            Ok(AdminCommunityPage {
                communities: list
                    .communities
                    .into_iter()
                    .map(account::community)
                    .collect(),
                pages: list.pages,
            })
        })
    }

    fn admin_close_community(
        &self,
        community: CommunityId,
        note: String,
    ) -> Fut<'_, AdminCommunityInfo> {
        Box::pin(async move {
            let note = Some(note.trim()).filter(|n| !n.is_empty());
            self.account()?
                .close_community(&self.cancellable_step_up(Page::Admin), &community.0, note)
                .await
                .map(account::community)
                .map_err(account::bad)
        })
    }

    fn admin_open_community(&self, community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.account()?
                .open_community(&self.cancellable_step_up(Page::Admin), &community.0)
                .await
                .map_err(account::bad)
        })
    }

    fn admin_delete_community(&self, community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.account()?
                .delete_community(&self.cancellable_step_up(Page::Admin), &community.0)
                .await
                .map_err(account::bad)
        })
    }

    fn report_server(&self, domain: String, reason: String, comment: String) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            let comment = Some(comment.as_str()).filter(|c| !c.is_empty());
            sdk(live.client.report_server(&domain, &reason, comment).await)?;
            Ok(())
        })
    }

    fn federation_policy(&self, community: CommunityId) -> Fut<'_, FederationPolicy> {
        Box::pin(async move {
            let live = self.live()?;
            let view = sdk(live.client.get_community(&community.0).await)?;
            Ok(map::federation_policy(
                view.community.federation_policy.as_ref(),
            ))
        })
    }

    fn set_federation_policy(
        &self,
        community: CommunityId,
        policy: FederationPolicy,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            let policy = map::sdk_federation_policy(&policy);
            sdk(live
                .client
                .set_community_federation_policy(&community.0, &policy)
                .await)?;
            Ok(())
        })
    }

    fn admin_revoke_sessions(&self, id: String, session: Option<String>) -> Fut<'_, ()> {
        Box::pin(async move {
            let client = self.account()?;
            let prompt = self.cancellable_step_up(Page::Admin);
            match session {
                Some(session) => client.revoke_user_session(&prompt, &id, &session).await,
                None => client.revoke_user_sessions(&prompt, &id).await.map(drop),
            }
            .map_err(account::bad)
        })
    }

    fn admin_signup_links(&self) -> Fut<'_, Vec<SignupLinkInfo>> {
        Box::pin(async move {
            let links = self.account()?.signup_links().await.map_err(account::bad)?;
            Ok(links.into_iter().map(account::signup).collect())
        })
    }

    fn admin_create_signup_link(&self, hours: u64, uses: u64) -> Fut<'_, SignupLinkInfo> {
        Box::pin(async move {
            let l = self
                .account()?
                .create_signup_link(hours, uses)
                .await
                .map_err(account::bad)?;
            Ok(account::signup(l))
        })
    }

    fn admin_delete_signup_link(&self, id: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.account()?
                .delete_signup_link(&id)
                .await
                .map_err(account::bad)
        })
    }

    fn admin_settings(&self) -> Fut<'_, AdminSettings> {
        Box::pin(async move {
            let s = self.account()?.settings().await.map_err(account::bad)?;
            Ok(account::settings(s))
        })
    }

    fn admin_set_settings(&self, settings: AdminSettings) -> Fut<'_, AdminSettings> {
        Box::pin(async move {
            let policy = account::creation_policy(&settings);
            let signups = if settings.signups {
                "withToken"
            } else {
                "disabled"
            };
            let s = self
                .account()?
                .set_settings(
                    Some(signups),
                    Some(settings.email_login_codes),
                    Some(&policy),
                )
                .await
                .map_err(account::bad)?;
            Ok(account::settings(s))
        })
    }

    fn create_community_on(&self, name: String, host: Option<String>) -> Fut<'_, Community> {
        Box::pin(async move {
            let live = self.live()?;
            let view = match host.map(|h| h.trim().to_owned()).filter(|h| !h.is_empty()) {
                Some(h) if !h.eq_ignore_ascii_case(&live.domain) => {
                    sdk(live.client.create_community_on(&h, name.trim()).await)?
                }
                _ => sdk(live.client.create_community(name.trim()).await)?,
            };
            let c = map::community(&view.community);
            live.remember_view(view);
            Ok(c)
        })
    }

    fn creation_check(&self, host: Option<String>) -> Fut<'_, CreationCheck> {
        Box::pin(async move {
            let live = self.live()?;
            let allowed = |host: &str| CreationCheck {
                allowed: true,
                note: String::new(),
                host: host.to_owned(),
            };
            let host = host.map(|h| h.trim().to_owned()).filter(|h| !h.is_empty());
            match host {
                Some(h) if !h.eq_ignore_ascii_case(&live.domain) => {
                    let info = match live.client.server_info_on(&h).await {
                        Ok(info) => info,
                        Err(e) => {
                            return Ok(CreationCheck {
                                allowed: false,
                                note: format!("Could not reach {h}: {e}"),
                                host: h,
                            });
                        }
                    };
                    Ok(info
                        .community_creation
                        .foreign_refusal(&live.domain)
                        .map_or_else(
                            || allowed(&h),
                            |note| CreationCheck {
                                allowed: false,
                                note,
                                host: h.clone(),
                            },
                        ))
                }
                _ => {
                    let info = sdk(live.client.server_info_on(&live.domain).await)?;
                    if info.community_creation.local != "admins" {
                        return Ok(allowed(&live.domain));
                    }
                    let admin = Self::account_client(&live)?
                        .me()
                        .await
                        .is_ok_and(|m| m.is_admin);
                    Ok(if admin {
                        allowed(&live.domain)
                    } else {
                        CreationCheck {
                            allowed: false,
                            note: "Only administrators of this server can create communities here."
                                .into(),
                            host: live.domain.clone(),
                        }
                    })
                }
            }
        })
    }

    fn security_info(&self) -> Fut<'_, SecurityInfo> {
        Box::pin(async move {
            let live = self.live()?;
            let status = sdk(live.client.vault_status().await)?;
            // Core §7.2: the account's own table, read from its home server. Not being able
            // to read it does not hide the backup state.
            let services = match live.saved.fid.parse() {
                Ok(fid) => {
                    harmony_client::services::discover(&live.http, &live.saved.server, &fid, None)
                        .await
                        .unwrap_or_default()
                }
                Err(_) => Vec::new(),
            };
            Ok(SecurityInfo {
                backup_exists: status.exists,
                recovery_code: status.has_recovery_code,
                other_devices: live.client.approved_elsewhere().await.ok(),
                services: services
                    .into_iter()
                    .map(|s| crate::backend::ServiceInfo {
                        service: s.service.to_string(),
                        url: s.url.to_string(),
                        primary: s.primary,
                    })
                    .collect(),
                personas: match Self::personas_client(&live) {
                    Ok(client) => client
                        .list()
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .map(persona_info)
                        .collect(),
                    Err(_) => Vec::new(),
                },
            })
        })
    }

    fn approved_elsewhere(&self) -> Fut<'_, usize> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live.client.approved_elsewhere().await)
        })
    }

    fn back_up_keys(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live.client.vault_upload().await)?;
            Ok(())
        })
    }

    fn leave_community(&self, community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live.client.leave_community(&community.0).await)
        })
    }

    fn list_blocks(&self) -> Fut<'_, Vec<UserId>> {
        Box::pin(async move {
            let live = self.live()?;
            let blocked = sdk(live.client.list_blocks().await)?;
            Ok(blocked.into_iter().map(UserId::new).collect())
        })
    }

    fn block(&self, user: UserId) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live.client.block(&user.0).await)
        })
    }

    fn unblock(&self, user: UserId) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live.client.unblock(&user.0).await)
        })
    }

    fn create_persona(&self, pid: String, display_name: String) -> Fut<'_, String> {
        Box::pin(async move {
            let client = Self::personas_client(&*self.live()?)?;
            let name = (!display_name.is_empty()).then_some(display_name.as_str());
            let made = client
                .create(&pid, name, None, None, None)
                .await
                .map_err(|e| BackendError(e.to_string()))?;
            made.secret
                .ok_or_else(|| BackendError("The server sent no secret.".into()))
        })
    }

    fn delete_persona(&self, pid: String) -> Fut<'_, ()> {
        Box::pin(async move {
            // Places that show it go back to the root identity first (cleared, not renewed).
            self.live()?.drop_persona_everywhere(&pid).await;
            Self::personas_client(&*self.live()?)?
                .delete(&pid)
                .await
                .map_err(|e| BackendError(e.to_string()))
        })
    }

    fn personas(&self) -> Fut<'_, Vec<crate::backend::PersonaInfo>> {
        Box::pin(async move {
            let client = Self::personas_client(&*self.live()?)?;
            Ok(client
                .list()
                .await
                .map_err(|e| BackendError(e.to_string()))?
                .into_iter()
                .map(persona_info)
                .collect())
        })
    }

    fn avatar_of_actor(&self, fid: String) -> Fut<'_, Option<String>> {
        Box::pin(async move {
            let live = self.live()?;
            Ok(sdk(live.client.get_profile(&fid).await)?.avatar)
        })
    }

    fn profile_of(
        &self,
        user: UserId,
        scope: crate::backend::ProfileScope,
    ) -> Fut<'_, crate::backend::ProfileView> {
        Box::pin(async move { self.live()?.profile_view(&user.0, &scope).await })
    }

    fn own_profile(&self) -> Fut<'_, OwnProfile> {
        Box::pin(async move { self.live()?.own_profile().await })
    }

    fn own_profile_shown(&self, shown: ProfileValues) -> Fut<'_, OwnProfile> {
        Box::pin(async move { self.live()?.own_profile_shown(shown).await })
    }

    fn save_profile(&self, values: ProfileValues) -> Fut<'_, OwnProfile> {
        Box::pin(async move { self.live()?.save_profile(values).await })
    }

    fn confirm_profile(&self, values: ProfileValues) -> Fut<'_, OwnProfile> {
        Box::pin(async move { self.live()?.confirm_profile(values).await })
    }

    fn upload_picture(&self, path: PathBuf) -> Fut<'_, UploadedPicture> {
        Box::pin(async move {
            let live = self.live()?;
            let (bytes, mime) = Self::read_image(&path).await?;
            let made = sdk(live.client.upload_picture(&bytes, mime).await)?;
            Ok(UploadedPicture {
                id: made.id,
                bytes: made.data,
            })
        })
    }

    fn set_community_banner(&self, community: CommunityId, path: PathBuf) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            let (bytes, mime) = Self::read_image(&path).await?;
            let id = sdk(live.client.upload_image(&bytes, mime).await)?;
            sdk(live
                .client
                .set_community_banner(&community.0, Some(&id))
                .await)?;
            Ok(())
        })
    }

    fn edit_persona(&self, pid: String, display_name: String, bio: String) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            let fields = serde_json::json!({
                "display_name": Some(display_name.trim()).filter(|n| !n.is_empty()),
                "bio": Some(bio.trim()).filter(|b| !b.is_empty()),
            });
            Self::personas_client(&live)?
                .update(&pid, &fields)
                .await
                .map_err(|e| BackendError(e.to_string()))?;
            live.reissue_personas(Some(&pid)).await;
            Ok(())
        })
    }

    fn set_persona_picture(&self, pid: String, banner: bool, path: PathBuf) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            let (bytes, mime) = Self::read_image(&path).await?;
            let id = sdk(live.client.upload_image(&bytes, mime).await)?;
            let field = if banner { "banner" } else { "avatar" };
            Self::personas_client(&live)?
                .update(&pid, &serde_json::json!({ field: id }))
                .await
                .map_err(|e| BackendError(e.to_string()))?;
            live.reissue_personas(Some(&pid)).await;
            Ok(())
        })
    }

    fn set_community_persona(
        &self,
        community: CommunityId,
        persona: Option<String>,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.live()?
                .present(
                    live::profiles::Place::Community(&community.0),
                    persona.as_deref(),
                )
                .await
        })
    }

    fn set_dm_persona(&self, channel: ChannelId, persona: Option<String>) -> Fut<'_, ()> {
        Box::pin(async move {
            self.live()?
                .present(live::profiles::Place::Dm(&channel.0), persona.as_deref())
                .await
        })
    }

    fn create_recovery_code(&self) -> Fut<'_, String> {
        Box::pin(async move {
            let live = self.live()?;
            let code = sdk(live.client.vault_create_recovery_code().await)?;
            Ok(code)
        })
    }

    fn restore_from_recovery_code(&self, code: String) -> Fut<'_, Restored> {
        Box::pin(async move {
            let live = self.live()?;
            let done = sdk(live
                .client
                .vault_restore_with_recovery_code(code.trim())
                .await)?;
            Ok(Restored {
                keys: done.keys,
                skipped: done.skipped,
            })
        })
    }

    fn approval(&self) -> Fut<'_, crate::backend::Approval> {
        Box::pin(async move {
            let status = sdk(self.live()?.client.approval_status().await)?;
            Ok(map::approval(status))
        })
    }

    fn waiting_sign_ins(&self) -> Fut<'_, Vec<crate::backend::SignInNotice>> {
        Box::pin(async move {
            let list = sdk(self.live()?.client.devices_waiting().await)?;
            Ok(list.into_iter().map(map::sign_in).collect())
        })
    }

    fn start_verification(&self, session: String) -> Fut<'_, String> {
        Box::pin(async move { sdk(self.live()?.client.start_verification(&session).await) })
    }

    fn approve_device(&self, session: String) -> Fut<'_, ()> {
        Box::pin(async move {
            sdk(self
                .live()?
                .client
                .approve_device(&session, &self.cancellable_step_up(Page::Approval))
                .await)
        })
    }

    fn reject_sign_in(&self, session: String) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            let client = Self::sessions_client(&live)?;
            let records = client
                .list()
                .await
                .map_err(|e| BackendError(e.to_string()))?;
            let record = records
                .into_iter()
                .find(|r| r.session_id.as_deref() == Some(session.as_str()))
                .ok_or_else(|| BackendError("That session has already ended.".into()))?;
            client
                .revoke(&record.id)
                .await
                .map_err(|e| BackendError(e.to_string()))
        })
    }

    fn approve_with_recovery_code(&self, code: String) -> Fut<'_, ()> {
        Box::pin(async move { sdk(self.live()?.client.approve_with_recovery_code(&code).await) })
    }

    fn start_fresh(&self, page: Page) -> Fut<'_, ()> {
        Box::pin(async move {
            sdk(self
                .live()?
                .client
                .start_fresh(&self.cancellable_step_up(page))
                .await)
        })
    }

    fn admin_login_links(&self) -> Fut<'_, Vec<crate::backend::AdminLinkInfo>> {
        Box::pin(async move {
            let links = self
                .account()?
                .admin_login_links()
                .await
                .map_err(account::bad)?;
            Ok(links
                .into_iter()
                .map(|l| crate::backend::AdminLinkInfo {
                    created_by: l.created_by,
                    created_at: map::millis(l.created_at.saturating_mul(1000)),
                    expires_at: map::millis(l.expires_at.saturating_mul(1000)),
                    used: l.session_record.is_some(),
                })
                .collect())
        })
    }

    fn remake_backup(&self) -> Fut<'_, String> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live
                .client
                .remake_backup(&self.cancellable_step_up(Page::Devices))
                .await)
        })
    }

    fn delete_key_backup(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            sdk(self
                .live()?
                .client
                .delete_vault(&self.cancellable_step_up(Page::Devices))
                .await)
        })
    }

    fn load_rail(&self) -> Fut<'_, Vec<RailEntry>> {
        Box::pin(async move { self.live()?.rail_layout().await })
    }

    fn save_rail(&self, entries: Vec<RailEntry>) -> Fut<'_, ()> {
        Box::pin(async move { self.live()?.save_rail(&entries).await })
    }

    fn load_notification_settings(&self) -> Fut<'_, crate::notif::Settings> {
        Box::pin(async move { self.live()?.notification_settings().await })
    }

    fn set_notifications(
        &self,
        scope: crate::notif::Scope,
        id: String,
        update: crate::notif::Update,
    ) -> Fut<'_, crate::notif::Setting> {
        Box::pin(async move { self.live()?.set_notifications(scope, &id, &update).await })
    }

    fn load_pinned_channels(&self) -> Fut<'_, HashMap<CommunityId, Vec<ChannelId>>> {
        Box::pin(async move { self.live()?.pinned_channels().await })
    }

    fn save_pinned_channels(
        &self,
        community: CommunityId,
        channels: Vec<ChannelId>,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.live()?
                .save_pinned_channels(&community, &channels)
                .await
        })
    }

    fn load_image(&self, community: Option<CommunityId>, id: String) -> Fut<'_, Vec<u8>> {
        Box::pin(async move {
            let live = self.live()?;
            // Webhook pictures (`https` addresses) are never fetched (spec §2.20.1).
            if id.starts_with("https://") {
                return Err(BackendError("Web pictures are not loaded.".into()));
            }
            // `@fid`: a picture of that actor, kept by the actor's own server.
            if let Some(actor) = community.as_ref().and_then(|c| c.0.strip_prefix('@')) {
                return live.actor_image(actor, &id).await;
            }
            live.image(community.as_ref().map(|c| c.0.as_str()), &id)
                .await
        })
    }

    fn list_communities(&self) -> Fut<'_, Vec<Community>> {
        Box::pin(async move { self.live()?.all_communities().await })
    }

    fn communities_read(&self) -> Vec<Community> {
        self.live().map(|l| l.communities()).unwrap_or_default()
    }

    fn unavailable_hosts(&self) -> Vec<String> {
        self.live()
            .map(|l| l.unavailable_hosts())
            .unwrap_or_default()
    }

    fn call_decline(&self, channel: ChannelId) -> Fut<'_, ()> {
        Box::pin(async move { self.voice.decline(&self.live()?, &channel).await })
    }

    fn call_records(&self, channel: ChannelId) -> Fut<'_, Vec<crate::calls::CallInfo>> {
        Box::pin(async move { self.voice.records(&self.live()?, &channel).await })
    }

    fn ring_sound(&self, on: bool) {
        self.voice.ring_sound(on);
    }

    fn voice_available(&self) -> bool {
        self.live().is_ok()
    }

    fn voice_snapshot(&self) -> crate::voice::VoiceSnapshot {
        self.live()
            .map(|l| self.voice.snapshot(&l))
            .unwrap_or_default()
    }

    fn voice_join(&self, channel: ChannelId) -> Fut<'_, ()> {
        Box::pin(async move { self.voice.join(&self.live()?, &channel).await })
    }

    fn voice_leave(&self) -> Fut<'_, ()> {
        Box::pin(async move { self.voice.leave(&self.live()?).await })
    }

    fn voice_set_self(&self, mute: bool, deaf: bool) -> Fut<'_, ()> {
        Box::pin(async move { self.voice.set_self(&self.live()?, mute, deaf).await })
    }

    fn voice_camera(&self, on: bool) -> Fut<'_, ()> {
        Box::pin(async move { self.voice.camera(&self.live()?, on).await })
    }

    fn voice_screen(&self, on: bool, audio: bool) -> Fut<'_, ()> {
        Box::pin(async move { self.voice.screen(&self.live()?, on, audio).await })
    }

    fn voice_subscribe(&self, choices: Vec<(String, crate::voice::Layer)>) {
        if let Ok(l) = self.live() {
            self.voice.subscribe(&l, &choices);
        }
    }

    fn voice_moderate(
        &self,
        channel: ChannelId,
        user: UserId,
        mute: Option<bool>,
        deaf: Option<bool>,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.voice
                .moderate(&self.live()?, &channel, &user, mute, deaf)
                .await
        })
    }

    fn voice_move(&self, channel: ChannelId, user: UserId, to: ChannelId) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            live.client
                .voice_move(&channel.0, &user.0, &to.0)
                .await
                .map_err(|e| BackendError(format!("{e:?}")))
        })
    }

    fn voice_disconnect(&self, channel: ChannelId, user: UserId) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            live.client
                .voice_disconnect(&channel.0, &user.0)
                .await
                .map_err(|e| BackendError(format!("{e:?}")))
        })
    }

    fn voice_devices(&self) -> Fut<'_, crate::voice::DeviceLists> {
        Box::pin(async move { self.voice.devices().await })
    }

    fn voice_set_devices(
        &self,
        chosen: crate::voice::ChosenDevices,
        ticket: u64,
    ) -> Fut<'_, crate::voice::DeviceSwitch> {
        Box::pin(async move {
            self.voice
                .set_devices(self.live().ok().as_ref(), chosen, ticket)
                .await
        })
    }

    fn voice_screen_volume(&self, connection: String, volume: f32, muted: bool) {
        self.voice.set_screen_volume(connection, volume, muted);
    }

    fn community_detail(&self, id: CommunityId) -> Fut<'_, CommunityDetail> {
        Box::pin(async move { self.live()?.community_detail(&id.0).await })
    }

    fn channel_readers(&self, channel: ChannelId) -> Fut<'_, Option<Vec<UserId>>> {
        Box::pin(async move { Ok(self.live()?.channel_readers(&channel.0).await) })
    }

    fn list_dms(&self) -> Fut<'_, Vec<DmChannel>> {
        Box::pin(async move { self.live()?.dms().await })
    }

    fn open_dm_as(&self, users: Vec<UserId>, persona: Option<String>) -> Fut<'_, DmChannel> {
        Box::pin(async move {
            if users.len() > 1 {
                return Ok(self.open_group_dm(users, None, persona).await?.dm);
            }
            let Some(pid) = persona else {
                return self.open_dm(users).await;
            };
            let live = self.live()?;
            let signer = live.persona_signer(&pid).await?;
            let [peer] = users.as_slice() else {
                return Err(BackendError("Nobody to write to.".into()));
            };
            let peer = peer.0.clone();
            // Someone new: a draft whose first message carries the persona. One that exists
            // gets the persona afterwards.
            let found = sdk(live.client.find_dm(&peer).await)?;
            match &found {
                Some(found) if found.request && request_listed(&live, &found.id).await? => {
                    return Err(BackendError(THEY_ASKED.into()));
                }
                Some(found) if !found.request => {}
                _ => {
                    let mut draft = self.open_dm(users).await?;
                    draft.my_persona = Some(pid);
                    return Ok(draft);
                }
            }
            let channel = sdk(live.client.start_dm_with(&peer, Some(&signer), None).await)?;
            let mine = channel
                .personas
                .get(&live.saved.fid)
                .map(|c| c.statement().pid().to_string());
            if mine.as_deref() != Some(pid.as_str()) {
                live.present(live::profiles::Place::Dm(&channel.id), Some(&pid))
                    .await?;
            }
            let mut dm = live.dm_from(&channel).await?;
            dm.my_persona = Some(pid);
            Ok(dm)
        })
    }

    fn open_group_dm(
        &self,
        users: Vec<UserId>,
        name: Option<String>,
        persona: Option<String>,
    ) -> Fut<'_, NewGroup> {
        Box::pin(async move {
            if users.len() < 2 {
                return Ok(NewGroup {
                    dm: self.open_dm_as(users, persona).await?,
                    not_asked: vec![],
                });
            }
            let live = self.live()?;
            let signer = match &persona {
                Some(pid) => Some(live.persona_signer(pid).await?),
                None => None,
            };
            let recipients: Vec<&str> = users.iter().map(|u| u.0.as_str()).collect();
            let made = sdk(live
                .client
                .create_group(
                    &recipients,
                    name.as_deref(),
                    signer.as_ref().map(|s| s as _),
                )
                .await)?;
            let mut dm = live.dm_from(&made.channel).await?;
            if persona.is_some() {
                dm.my_persona = persona;
            }
            Ok(NewGroup {
                dm,
                not_asked: made.not_asked,
            })
        })
    }

    fn lookup_account(&self, user: UserId) -> Fut<'_, crate::write::Lookup> {
        use crate::write::Lookup;
        Box::pin(async move {
            // A server answers for any name of its own, so only its "not found" says that
            // there is no account; the search for the person's chat provider decides the rest.
            Ok(match self.live()?.client.get_profile(&user.0).await {
                Ok(_) => Lookup::Found,
                Err(ChatError::Api { status: 404, .. }) => Lookup::Missing,
                Err(_) => Lookup::Unreachable,
            })
        })
    }

    fn open_dm(&self, users: Vec<UserId>) -> Fut<'_, DmChannel> {
        Box::pin(async move {
            let live = self.live()?;
            let recipients: Vec<&str> = users.iter().map(|u| u.0.as_str()).collect();
            // One person: the DM may live on their server, or need an inbox item (spec §3.3).
            let channel = if let [peer] = recipients.as_slice() {
                let found = sdk(live.client.find_dm(peer).await)?;
                // They asked first: their request is answered, not opened as a chat.
                if let Some(found) = &found
                    && found.request
                    && request_listed(&live, &found.id).await?
                {
                    return Err(BackendError(THEY_ASKED.into()));
                }
                // Their request that is no longer listed (they were blocked, say) opens to be
                // written in like a new one: the first message accepts it.
                if let Some(found) = found.filter(|f| !f.request) {
                    found
                } else {
                    // Someone new: nothing is created until the first message (a request).
                    let who = live.user_named(peer).await;
                    return Ok(DmChannel {
                        host: None,
                        id: ChannelId::new(format!("{}{peer}", crate::backend::DRAFT_PREFIX)),
                        participants: vec![who],
                        group: false,
                        name: None,
                        unread: 0,
                        last_activity: crate::backend::now_ms(),
                        status: crate::backend::DmStatus::Draft,
                        pending: vec![],
                        my_persona: None,
                    });
                }
            } else {
                return Ok(self.open_group_dm(users, None, None).await?.dm);
            };
            live.dm_from(&channel).await
        })
    }

    fn ask_again(&self, channel: ChannelId, user: UserId) -> Fut<'_, ()> {
        Box::pin(async move {
            sdk(self
                .live()?
                .client
                .add_dm_recipient(&channel.0, &user.0)
                .await)?;
            Ok(())
        })
    }

    fn send_first_message(
        &self,
        to: UserId,
        content: String,
        persona: Option<String>,
    ) -> Fut<'_, DmChannel> {
        Box::pin(async move {
            let live = self.live()?;
            let signer = match &persona {
                Some(pid) => Some(live.persona_signer(pid).await?),
                None => None,
            };
            let channel = sdk(live
                .client
                .start_dm_with(&to.0, signer.as_ref().map(|s| s as _), Some(&content))
                .await)?;
            let mut dm = live.dm_from(&channel).await?;
            if persona.is_some() {
                dm.my_persona = persona;
            }
            Ok(dm)
        })
    }

    fn load_messages(
        &self,
        channel: ChannelId,
        before: Option<MessageId>,
        limit: usize,
    ) -> Fut<'_, MessagePage> {
        Box::pin(async move {
            if channel.0.starts_with(crate::backend::DRAFT_PREFIX) {
                return Ok(MessagePage {
                    messages: vec![],
                    has_more: false,
                });
            }
            let live = self.live()?;
            let query = MessageQuery {
                before: before.map(|b| b.0),
                limit: Some(u32::try_from(limit.clamp(1, 100)).unwrap_or(50)),
                ..MessageQuery::default()
            };
            let page = sdk(live.client.list_messages(&channel.0, &query).await)?;
            let mut messages = Vec::with_capacity(page.items.len());
            for m in &page.items {
                // After a new connection a message comes in a page, without an event.
                if let Some(echo) = live.echo_of(m) {
                    live.emit(echo);
                }
                messages.push(live.ui_message(m).await);
            }
            Ok(MessagePage {
                messages,
                has_more: page.has_more_before,
            })
        })
    }

    fn messages_around(
        &self,
        channel: ChannelId,
        id: MessageId,
        limit: usize,
    ) -> Fut<'_, AroundPage> {
        Box::pin(async move {
            let live = self.live()?;
            let query = MessageQuery {
                around: Some(id.0),
                limit: Some(u32::try_from(limit.clamp(1, 100)).unwrap_or(50)),
                ..MessageQuery::default()
            };
            let page = sdk(live.client.list_messages(&channel.0, &query).await)?;
            let mut messages = Vec::with_capacity(page.items.len());
            for m in &page.items {
                messages.push(live.ui_message(m).await);
            }
            Ok(AroundPage {
                messages,
                has_older: page.has_more_before,
                has_newer: page.has_more_after,
            })
        })
    }

    fn find_sent(&self, channel: ChannelId, client_id: MessageId) -> Fut<'_, Option<Message>> {
        Box::pin(async move {
            let live = self.live()?;
            let query = MessageQuery {
                limit: Some(100),
                ..MessageQuery::default()
            };
            let page = sdk(live.client.list_messages(&channel.0, &query).await)?;
            for m in &page.items {
                if matches!(live.echo_of(m), Some(Event::MessageEcho { client_id: id, .. }) if id == client_id)
                {
                    return Ok(Some(live.ui_message(m).await));
                }
            }
            Ok(None)
        })
    }

    fn send_message(&self, msg: OutgoingMessage) -> Fut<'_, Message> {
        Box::pin(async move {
            let live = self.live()?;
            let attachments = self
                .upload_pending(&live, &msg.channel.0, &msg.attachments)
                .await?;
            let draft = map::draft(msg.clone(), attachments);
            live.check_outgoing(&msg.channel.0, &draft.text).await?;
            let sent = match live.client.send_message(&msg.channel.0, &draft).await {
                Ok(sent) => sent,
                Err(e) => return Err(refusal(&live, &msg.channel.0, &e).await),
            };
            lock(&self.uploads).sent(&msg.attachments);
            Ok(live.ui_message(&sent).await)
        })
    }

    fn create_emoji(
        &self,
        community: CommunityId,
        name: String,
        path: PathBuf,
    ) -> Fut<'_, crate::backend::CustomEmoji> {
        Box::pin(async move {
            let live = self.live()?;
            let (bytes, mime) = expressions::read_picture(
                &path,
                expressions::EMOJI_LIMIT,
                expressions::EMOJI_SIDE,
                "emoji",
            )
            .await?;
            let made = sdk(live
                .client
                .create_emoji(&community.0, &name, &bytes, mime)
                .await)?;
            Ok(expressions::emoji(&made))
        })
    }

    fn rename_emoji(&self, community: CommunityId, id: String, name: String) -> Fut<'_, ()> {
        Box::pin(async move {
            sdk(self
                .live()?
                .client
                .rename_emoji(&community.0, &id, &name)
                .await)?;
            Ok(())
        })
    }

    fn delete_emoji(&self, community: CommunityId, id: String) -> Fut<'_, ()> {
        Box::pin(async move { sdk(self.live()?.client.delete_emoji(&community.0, &id).await) })
    }

    fn create_webhook(
        &self,
        community: CommunityId,
        channel: ChannelId,
        name: String,
        avatar_url: Option<String>,
    ) -> Fut<'_, crate::backend::CreatedWebhookInfo> {
        Box::pin(async move {
            let made = sdk(self
                .live()?
                .client
                .create_webhook(&community.0, &channel.0, &name, avatar_url.as_deref())
                .await)?;
            Ok(crate::backend::CreatedWebhookInfo {
                webhook: map::webhook(&made.webhook),
                url: made.url,
            })
        })
    }

    fn rename_webhook(
        &self,
        community: CommunityId,
        id: String,
        name: String,
    ) -> Fut<'_, crate::backend::WebhookInfo> {
        Box::pin(async move {
            let hook = sdk(self
                .live()?
                .client
                .update_webhook(&community.0, &id, Some(&name), None)
                .await)?;
            Ok(map::webhook(&hook))
        })
    }

    fn delete_webhook(&self, community: CommunityId, id: String) -> Fut<'_, ()> {
        Box::pin(async move { sdk(self.live()?.client.delete_webhook(&community.0, &id).await) })
    }

    fn create_sticker(
        &self,
        community: CommunityId,
        name: String,
        description: String,
        path: PathBuf,
    ) -> Fut<'_, crate::backend::Sticker> {
        Box::pin(async move {
            let live = self.live()?;
            let (bytes, mime) = expressions::read_picture(
                &path,
                expressions::STICKER_LIMIT,
                expressions::STICKER_SIDE,
                "sticker",
            )
            .await?;
            let description = Some(description.trim()).filter(|d| !d.is_empty());
            let made = sdk(live
                .client
                .create_sticker(&community.0, &name, description, &bytes, mime)
                .await)?;
            Ok(expressions::sticker(&made))
        })
    }

    fn update_sticker(
        &self,
        community: CommunityId,
        id: String,
        name: String,
        description: String,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            let description = Some(description.trim()).filter(|d| !d.is_empty());
            sdk(self
                .live()?
                .client
                .update_sticker(&community.0, &id, Some(&name), Some(description))
                .await)?;
            Ok(())
        })
    }

    fn delete_sticker(&self, community: CommunityId, id: String) -> Fut<'_, ()> {
        Box::pin(async move { sdk(self.live()?.client.delete_sticker(&community.0, &id).await) })
    }

    fn send_sticker(
        &self,
        channel: ChannelId,
        client_id: MessageId,
        sticker: String,
    ) -> Fut<'_, Message> {
        Box::pin(async move {
            let live = self.live()?;
            let draft = MessageDraft {
                client_ref: map::client_ref_of(&client_id),
                sticker: Some(sticker),
                ..MessageDraft::default()
            };
            let sent = sdk(live.client.send_message(&channel.0, &draft).await)?;
            Ok(live.ui_message(&sent).await)
        })
    }

    fn held(&self, channel: ChannelId) -> Fut<'_, Option<String>> {
        Box::pin(async move { Ok(held_line(&self.live()?.clone(), &channel.0).await) })
    }

    fn request_texts(&self, channel: ChannelId) -> Fut<'_, Vec<crate::backend::RequestText>> {
        Box::pin(async move {
            let texts = sdk(self.live()?.client.request_texts(&channel.0).await)?;
            Ok(texts
                .into_iter()
                .map(|t| crate::backend::RequestText {
                    from: UserId::new(&t.from),
                    text: t.text,
                    sent_at: t.sent_at.cast_signed(),
                })
                .collect())
        })
    }

    fn people_changes(&self, channel: ChannelId) -> Fut<'_, Vec<crate::calls::PeopleChange>> {
        Box::pin(async move {
            let changes = sdk(self.live()?.client.participant_changes(&channel.0).await)?;
            let ids = |s: &std::collections::BTreeSet<String>| s.iter().map(UserId::new).collect();
            Ok(changes
                .iter()
                .map(|c| crate::calls::PeopleChange {
                    at: c.at.cast_signed(),
                    added: ids(&c.added),
                    removed: ids(&c.removed),
                })
                .collect())
        })
    }

    fn pins(&self, channel: ChannelId) -> Fut<'_, Vec<crate::backend::Pin>> {
        Box::pin(async move {
            let live = self.live()?;
            let pins = sdk(live.client.list_pins(&channel.0).await)?;
            let mut out = Vec::with_capacity(pins.len());
            for p in &pins {
                let message = live.ui_message(&p.message).await;
                out.push(crate::backend::Pin {
                    message,
                    pinned_by: UserId::new(&p.pinned_by),
                    pinned_at: i64::try_from(p.pinned_at).unwrap_or(0),
                });
            }
            Ok(out)
        })
    }

    fn set_pinned(&self, channel: ChannelId, id: MessageId, pinned: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            let client = &self.live()?.client;
            if pinned {
                client.pin_message(&channel.0, &id.0).await.map(drop)
            } else {
                client.unpin_message(&channel.0, &id.0).await
            }
            .map_err(|e| describe_pin(&e, pinned))?;
            Ok(())
        })
    }

    fn edit_message(
        &self,
        channel: ChannelId,
        id: MessageId,
        content: String,
    ) -> Fut<'_, Vec<String>> {
        Box::pin(async move {
            let live = self.live()?;
            match (live.client)
                .edit_message(&channel.0, &id.0, &content)
                .await
            {
                Ok(dropped) => Ok(dropped),
                Err(e) => Err(refusal(&live, &channel.0, &e).await),
            }
        })
    }

    fn delete_message(&self, channel: ChannelId, id: MessageId) -> Fut<'_, ()> {
        Box::pin(async move { sdk(self.live()?.client.delete_message(&channel.0, &id.0).await) })
    }

    fn set_reaction(
        &self,
        channel: ChannelId,
        id: MessageId,
        emoji: String,
        tag: Option<String>,
        added: bool,
    ) -> Fut<'_, Vec<String>> {
        Box::pin(async move {
            let live = self.live()?;
            let client = &live.client;
            // A reaction that is there is joined and left by its tag: this account need not
            // have its emoji, and two may show the same.
            let (channel, id) = (channel.0.as_str(), id.0.as_str());
            match (tag, added) {
                (Some(tag), true) => {
                    sdk(client.join_reaction(channel, id, &tag).await)?;
                }
                (Some(tag), false) => {
                    sdk(client.leave_reaction(channel, id, &tag).await)?;
                }
                // The SDK's future cannot be shown to be `Send`, so it is driven on a thread
                // of its own.
                (None, true) => {
                    let (live, channel, id) = (live.clone(), channel.to_owned(), id.to_owned());
                    let runtime = tokio::runtime::Handle::current();
                    let added = tokio::task::spawn_blocking(move || {
                        runtime.block_on(live.client.add_reaction(&channel, &id, &emoji))
                    });
                    return sdk(added.await.map_err(|e| BackendError(e.to_string()))?);
                }
                (None, false) => {
                    sdk(client.remove_reaction(channel, id, &emoji).await)?;
                }
            }
            Ok(vec![])
        })
    }

    fn usable_emoji(&self, channel: ChannelId) -> Fut<'_, Vec<EmojiGroup>> {
        Box::pin(async move {
            let groups = sdk(self.live()?.client.usable_emoji(&channel.0).await)?;
            Ok(groups.iter().map(expressions::group).collect())
        })
    }

    fn emoji_image(
        &self,
        channel: ChannelId,
        id: String,
        pictures: Vec<Picture>,
    ) -> Fut<'_, Vec<u8>> {
        Box::pin(async move {
            let live = self.live()?;
            let image = sdk(live.client.emoji_image(&channel.0, &id, &pictures).await)?;
            image
                .map(|i| i.bytes)
                .ok_or_else(|| BackendError("There is no such emoji.".into()))
        })
    }

    fn file_limits(&self, channel: &ChannelId) -> Limits {
        self.live()
            .map_or_else(|_| Limits::default(), |live| live.client.limits(&channel.0))
    }

    fn upload_attachment(&self, path: PathBuf, limits: Limits) -> Fut<'_, Attachment> {
        Box::pin(async move {
            let name = path
                .file_name()
                .map_or_else(|| "file".to_owned(), |n| n.to_string_lossy().into_owned());
            let meta = tokio::fs::metadata(&path)
                .await
                .map_err(|e| BackendError(format!("{name}: {e}")))?;
            if !meta.is_file() {
                return fail("Folders cannot be attached yet. Drop a file.");
            }
            if meta.len() > limits.max_file_bytes() {
                return fail(format!("{name}: {}", crate::files::too_large(limits)));
            }
            let bytes = tokio::fs::read(&path)
                .await
                .map_err(|e| BackendError(format!("{name}: {e}")))?;
            self.upload_bytes(name, bytes, limits).await
        })
    }

    fn upload_bytes(&self, name: String, data: Vec<u8>, limits: Limits) -> Fut<'_, Attachment> {
        Box::pin(async move {
            if data.len() as u64 > limits.max_file_bytes() {
                return fail(format!("{name}: {}", crate::files::too_large(limits)));
            }
            Ok(lock(&self.uploads).add(Upload {
                id: String::new(),
                mime: mime_of(&name).to_owned(),
                name,
                bytes: Arc::new(data),
            }))
        })
    }

    fn forget_upload(&self, attachment: &Attachment) {
        lock(&self.uploads).forget(attachment);
    }

    fn download_attachment(&self, attachment: Attachment) -> Fut<'_, Vec<u8>> {
        Box::pin(async move { self.live()?.download(&attachment.id).await })
    }

    fn reaction_users(
        &self,
        channel: ChannelId,
        id: MessageId,
        emoji: String,
    ) -> Fut<'_, Vec<User>> {
        Box::pin(async move { self.live()?.reactors(&channel.0, &id.0, &emoji).await })
    }

    fn focus(&self, community: Option<CommunityId>) {
        if let Ok(live) = self.live() {
            live.set_focus(community.as_ref().map(|c| c.0.as_str()));
        }
    }

    fn send_typing(&self, channel: ChannelId) -> Fut<'_, ()> {
        Box::pin(async move {
            if channel.0.starts_with(crate::backend::DRAFT_PREFIX) {
                return Ok(());
            }
            sdk(self.live()?.client.typing(&channel.0).await)
        })
    }

    fn set_presence(&self, presence: Presence) -> Fut<'_, ()> {
        Box::pin(async move {
            self.live()?.set_status(map::presence_to_status(presence));
            Ok(())
        })
    }

    fn load_status(&self) -> Fut<'_, crate::status::UserStatus> {
        Box::pin(async move {
            let live = self.live()?;
            let s = sdk(live.client.status().await)?;
            let status = map::status_from(s.custom.as_ref(), s.activity.as_ref(), None);
            live.remember_own_status(status.clone());
            Ok(status)
        })
    }

    fn set_status(&self, status: crate::status::UserStatus) -> Fut<'_, crate::status::UserStatus> {
        Box::pin(async move {
            let live = self.live()?;
            let s = sdk(live.client.set_status(&map::status_update(&status)).await)?;
            let status = map::status_from(s.custom.as_ref(), s.activity.as_ref(), None);
            live.remember_own_status(status.clone());
            Ok(status)
        })
    }

    fn mark_read(&self, channel: ChannelId, up_to: MessageId) -> Fut<'_, ()> {
        Box::pin(async move {
            if channel.0.starts_with(crate::backend::DRAFT_PREFIX) {
                return Ok(());
            }
            let live = self.live()?;
            sdk(live.client.mark_read(&channel.0, &up_to.0).await)?;
            live.cleared(&channel.0);
            Ok(())
        })
    }

    fn load_read_receipts(&self, channel: ChannelId) -> Fut<'_, Vec<crate::backend::ReadReceipt>> {
        Box::pin(async move {
            let list = sdk(self.live()?.client.read_positions(&channel.0, 200).await)?;
            Ok(list
                .into_iter()
                .map(|p| crate::backend::ReadReceipt {
                    user: UserId::new(p.fid),
                    up_to: MessageId::new(p.last_read_id),
                    at: p.read_at.and_then(|t| i64::try_from(t).ok()),
                })
                .collect())
        })
    }

    fn receipt_settings(&self) -> Fut<'_, crate::backend::ReceiptSettings> {
        Box::pin(async move {
            let prefs = sdk(self.live()?.client.read_receipt_prefs().await)?;
            Ok(crate::backend::ReceiptSettings {
                send: prefs.send,
                overrides: prefs
                    .overrides
                    .into_iter()
                    .map(|(k, v)| (ChannelId::new(k), v))
                    .collect(),
            })
        })
    }

    fn set_receipts(&self, send: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            sdk(self.live()?.client.set_read_receipts(send).await)?;
            Ok(())
        })
    }

    fn set_dm_receipts(&self, channel: ChannelId, send: Option<bool>) -> Fut<'_, ()> {
        Box::pin(async move {
            sdk(self
                .live()?
                .client
                .set_dm_read_receipts(&channel.0, send)
                .await)?;
            Ok(())
        })
    }

    fn create_community(&self, name: String) -> Fut<'_, Community> {
        Box::pin(async move {
            let live = self.live()?;
            let view = sdk(live.client.create_community(name.trim()).await)?;
            let c = map::community(&view.community);
            live.remember_view(view);
            Ok(c)
        })
    }

    fn create_channel(
        &self,
        community: CommunityId,
        category: Option<CategoryId>,
        name: String,
        topic: String,
    ) -> Fut<'_, Channel> {
        self.create_channel_kind(
            community,
            category,
            name,
            topic,
            crate::backend::ChannelKind::Text,
        )
    }

    fn create_channel_kind(
        &self,
        community: CommunityId,
        category: Option<CategoryId>,
        name: String,
        topic: String,
        kind: crate::backend::ChannelKind,
    ) -> Fut<'_, Channel> {
        Box::pin(async move {
            let live = self.live()?;
            let parent = match category {
                Some(c) if c.0 != "-" => Some(c.0),
                _ => live.default_category(&community.0).await,
            };
            let new = NewChannel {
                kind: match kind {
                    crate::backend::ChannelKind::Text => "text",
                    crate::backend::ChannelKind::Announcement => "announcement",
                    crate::backend::ChannelKind::Forum => "forum",
                    crate::backend::ChannelKind::Voice => "voice",
                }
                .to_owned(),
                name: name.trim().to_lowercase().replace(' ', "-"),
                topic: Some(topic.trim().to_owned()).filter(|t| !t.is_empty()),
                parent_id: parent,
            };
            let created = sdk(live.client.create_channel(&community.0, &new).await)?;
            Ok(Channel {
                id: ChannelId::new(&created.id),
                kind: map::channel_kind(&created.kind),
                name: created.name.unwrap_or_default(),
                topic: created.topic.unwrap_or_default(),
                unread: 0,
                mentions: 0,
                slowmode: 0,
                private: false,
            })
        })
    }

    fn threads(
        &self,
        channel: ChannelId,
        before: Option<crate::backend::Millis>,
    ) -> Fut<'_, Vec<crate::backend::ThreadInfo>> {
        Box::pin(async move {
            let list = sdk(self
                .live()?
                .client
                .list_threads_before(&channel.0, None, before)
                .await)?;
            Ok(list.iter().map(map::thread).collect())
        })
    }

    fn start_thread(
        &self,
        channel: ChannelId,
        message: MessageId,
        name: String,
    ) -> Fut<'_, crate::backend::ThreadInfo> {
        Box::pin(async move {
            let client = &self.live()?.client;
            let t = sdk(client
                .start_thread(&channel.0, &message.0, &name, None)
                .await)?;
            Ok(map::thread(&t))
        })
    }

    fn create_forum_post(
        &self,
        channel: ChannelId,
        client_id: MessageId,
        title: String,
        content: String,
    ) -> Fut<'_, crate::backend::ThreadInfo> {
        Box::pin(async move {
            let live = self.live()?;
            let draft = MessageDraft {
                client_ref: map::client_ref_of(&client_id),
                text: content,
                ..MessageDraft::default()
            };
            live.check_outgoing(&channel.0, &draft.text).await?;
            let (t, _) = sdk(live
                .client
                .create_forum_post(&channel.0, &title, &draft, None)
                .await)?;
            Ok(map::thread(&t))
        })
    }

    fn thread_messages(
        &self,
        channel: ChannelId,
        thread: crate::backend::ThreadId,
        before: Option<MessageId>,
    ) -> Fut<'_, MessagePage> {
        Box::pin(async move {
            let live = self.live()?;
            let query = MessageQuery {
                before: before.map(|b| b.0),
                limit: Some(50),
                ..MessageQuery::default()
            };
            let page = sdk(live
                .client
                .list_thread_messages(&channel.0, &thread.0, &query)
                .await)?;
            let mut messages = Vec::with_capacity(page.items.len());
            for m in &page.items {
                messages.push(live.ui_message(m).await);
            }
            Ok(MessagePage {
                messages,
                has_more: page.has_more_before,
            })
        })
    }

    fn send_thread_message(
        &self,
        thread: crate::backend::ThreadId,
        msg: OutgoingMessage,
    ) -> Fut<'_, Message> {
        Box::pin(async move {
            let live = self.live()?;
            let channel = msg.channel.clone();
            let attachments = self
                .upload_pending(&live, &channel.0, &msg.attachments)
                .await?;
            let picked = msg.attachments.clone();
            let draft = map::draft(msg, attachments);
            live.check_outgoing(&channel.0, &draft.text).await?;
            let sent = match live
                .client
                .send_thread_message(&channel.0, &thread.0, &draft)
                .await
            {
                Ok(sent) => sent,
                Err(e) => return Err(refusal(&live, &channel.0, &e).await),
            };
            lock(&self.uploads).sent(&picked);
            Ok(live.ui_message(&sent).await)
        })
    }

    fn update_thread(
        &self,
        channel: ChannelId,
        thread: crate::backend::ThreadId,
        edit: crate::backend::ThreadEdit,
    ) -> Fut<'_, crate::backend::ThreadInfo> {
        Box::pin(async move {
            let patch = harmony_client::chat::ThreadPatch {
                name: edit.name,
                archived: edit.archived,
                locked: edit.locked,
                ..harmony_client::chat::ThreadPatch::default()
            };
            let t = sdk(self
                .live()?
                .client
                .update_thread(&channel.0, &thread.0, &patch)
                .await)?;
            Ok(map::thread(&t))
        })
    }

    fn delete_thread(&self, channel: ChannelId, thread: crate::backend::ThreadId) -> Fut<'_, ()> {
        Box::pin(async move {
            sdk(self
                .live()?
                .client
                .delete_thread(&channel.0, &thread.0)
                .await)
        })
    }

    fn thread_read_positions(
        &self,
        channel: ChannelId,
        thread: crate::backend::ThreadId,
    ) -> Fut<'_, Vec<crate::backend::ReadReceipt>> {
        Box::pin(async move {
            let list = sdk(self
                .live()?
                .client
                .thread_read_positions(&channel.0, &thread.0)
                .await)?;
            Ok(list
                .into_iter()
                .map(|p| crate::backend::ReadReceipt {
                    user: UserId::new(p.fid),
                    up_to: MessageId::new(p.last_read_id),
                    at: None,
                })
                .collect())
        })
    }

    fn mark_thread_read(
        &self,
        channel: ChannelId,
        thread: crate::backend::ThreadId,
        up_to: MessageId,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            sdk(self
                .live()?
                .client
                .mark_thread_read(&channel.0, &thread.0, &up_to.0)
                .await)?;
            Ok(())
        })
    }

    fn create_category(&self, community: CommunityId, name: String) -> Fut<'_, Category> {
        Box::pin(async move {
            let live = self.live()?;
            let new = NewChannel {
                kind: "category".to_owned(),
                name: name.trim().to_owned(),
                ..NewChannel::default()
            };
            let made = sdk(live.client.create_channel(&community.0, &new).await)?;
            Ok(Category {
                id: CategoryId::new(&made.id),
                name: made.name.unwrap_or_default(),
                channels: Vec::new(),
            })
        })
    }

    fn rename_channel(&self, id: String, name: String) -> Fut<'_, ()> {
        Box::pin(async move {
            let patch = serde_json::json!({ "name": name.trim() });
            sdk(self.live()?.client.update_channel(&id, &patch).await).map(drop)
        })
    }

    fn set_channel_layout(
        &self,
        community: CommunityId,
        placements: Vec<crate::chanlayout::Placement>,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            let items: Vec<_> = placements
                .into_iter()
                .map(|p| (p.id, p.position, p.parent))
                .collect();
            let live = self.live()?;
            sdk(live.client.reposition_channels(&community.0, &items).await).map(drop)
        })
    }

    fn set_voice_order(&self, community: CommunityId, ids: Vec<ChannelId>) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            // The parent as the host has it: left out of a placement, it would be taken away.
            let view = sdk(live.client.get_community(&community.0).await)?;
            let items: Vec<_> = (0..)
                .zip(ids)
                .map(|(position, id)| {
                    let channel = view.channels.iter().find(|c| c.id == id.0);
                    (id.0, position, channel.and_then(|c| c.parent_id.clone()))
                })
                .collect();
            sdk(live.client.reposition_channels(&community.0, &items).await).map(drop)
        })
    }

    fn channel_perms(
        &self,
        community: CommunityId,
        id: String,
    ) -> Fut<'_, crate::chanperms::ChannelPerms> {
        Box::pin(async move { self.live()?.channel_perms(&community.0, &id).await })
    }

    fn set_channel_perms(&self, id: String, patch: crate::chanperms::Patch) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            let mut body = serde_json::Map::new();
            if let Some(list) = &patch.overwrites {
                body.insert("overwrites".into(), map::overwrites_json(list));
            }
            if let Some(sync) = patch.inherit {
                body.insert("inherit_overwrites".into(), sync.into());
            }
            sdk(live
                .client
                .update_channel(&id, &serde_json::Value::Object(body))
                .await)
            .map(drop)
        })
    }

    fn delete_channel(&self, id: String) -> Fut<'_, ()> {
        Box::pin(async move { sdk(self.live()?.client.delete_channel(&id).await) })
    }

    fn create_invite(&self, community: CommunityId) -> Fut<'_, Invite> {
        Box::pin(async move {
            let live = self.live()?;
            let invite = sdk(live
                .client
                .create_invite(&community.0, &NewInvite::default())
                .await)?;
            Ok(Invite {
                code: live.invite_link(&community.0, &invite.code),
                community,
            })
        })
    }

    fn accept_invite(&self, code: String) -> Fut<'_, Community> {
        Box::pin(async move {
            let live = self.live()?;
            let hosts = [live.domain.as_str(), live.server_host.as_str()];
            let target = parse_invite(&code, &hosts).map_err(BackendError)?;
            live.accept(target, None).await
        })
    }

    fn preview_invite(&self, input: String, server: Option<String>) -> Fut<'_, InviteInfo> {
        Box::pin(async move {
            let (server_url, code) = self.invite_server(&input, server)?;
            let preview = fetch_preview(&server_url, &code).await?;
            let mut info = invite_info(&preview, &server_url, &code);
            if let Some(id) = preview.community["icon"].as_str() {
                info.icon = fetch_picture(&server_url, id).await;
            }
            Ok(info)
        })
    }

    fn home_hosts(&self) -> Vec<String> {
        lock(&self.live)
            .as_ref()
            .map(|l| vec![l.domain.clone(), l.server_host.clone()])
            .unwrap_or_default()
    }

    fn join_invite(&self, code: String) -> Fut<'_, Joined> {
        self.join_invite_as(code, None)
    }

    fn join_invite_as(&self, code: String, persona: Option<String>) -> Fut<'_, Joined> {
        Box::pin(async move {
            let live = self.live()?;
            let hosts = [live.domain.as_str(), live.server_host.as_str()];
            let target = parse_invite(&code, &hosts).map_err(BackendError)?;
            let (server_url, bare) = match &target {
                InviteTarget::Home { code } => (live.saved.server.clone(), code.clone()),
                InviteTarget::Foreign {
                    server_url, code, ..
                } => (server_url.clone(), code.clone()),
            };
            let preview = fetch_preview(&server_url, &bare).await?;
            if preview.is_dm() {
                // A personal link opens a DM that exists at once: the persona follows.
                let dm = live.accept_dm(target).await?;
                if let Some(p) = &persona {
                    live.present(live::profiles::Place::Dm(&dm.id.0), Some(p))
                        .await?;
                }
                Ok(Joined::Dm(dm))
            } else {
                live.accept(target, persona.as_deref())
                    .await
                    .map(Joined::Community)
            }
        })
    }

    fn create_dm_invite(&self) -> Fut<'_, DmInvite> {
        Box::pin(async move {
            let live = self.live()?;
            let invite = sdk(live.client.create_dm_invite(&NewInvite::default()).await)?;
            Ok(dm_invite(&live, &invite))
        })
    }

    fn list_dm_invites(&self) -> Fut<'_, Vec<DmInvite>> {
        Box::pin(async move {
            let live = self.live()?;
            let list = sdk(live.client.list_dm_invites().await)?;
            Ok(list.iter().map(|i| dm_invite(&live, i)).collect())
        })
    }

    fn revoke_dm_invite(&self, code: String) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live.client.revoke_invite(&code).await)
        })
    }

    fn list_dm_requests(&self) -> Fut<'_, Vec<crate::backend::DmRequestInfo>> {
        Box::pin(async move {
            let live = self.live()?;
            let list = sdk(live.client.list_dm_requests().await)?;
            Ok(list.iter().map(map::dm_request).collect())
        })
    }

    fn accept_dm_request(&self, id: String) -> Fut<'_, DmChannel> {
        Box::pin(async move {
            let live = self.live()?;
            let channel = sdk(live.client.accept_dm_request(&id).await)?;
            live.dm_from(&channel).await
        })
    }

    fn ignore_dm_request(&self, id: String, ignored: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live.client.ignore_dm_request(&id, ignored).await)
        })
    }

    fn block_dm_request(&self, id: String, report: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            let live = self.live()?;
            sdk(live
                .client
                .block_dm_request(&id, report.then_some(""))
                .await)
        })
    }

    fn dm_privacy(&self) -> Fut<'_, crate::backend::DmPrivacy> {
        Box::pin(async move {
            let live = self.live()?;
            Ok(map::privacy(&sdk(live.client.dm_settings().await)?))
        })
    }

    fn set_dm_from(&self, value: String) -> Fut<'_, crate::backend::DmPrivacy> {
        Box::pin(async move {
            let live = self.live()?;
            Ok(map::privacy(&sdk(live.client.set_dm_from(&value).await)?))
        })
    }

    fn set_community_dms(
        &self,
        id: CommunityId,
        allow: Option<bool>,
    ) -> Fut<'_, crate::backend::DmPrivacy> {
        Box::pin(async move {
            let live = self.live()?;
            Ok(map::privacy(&sdk(live
                .client
                .set_community_dms(&id.0, allow)
                .await)?))
        })
    }

    fn open_url(&self, url: String) {
        open_in_browser(&url);
    }

    fn events(&self) -> BoxStream<'static, Event> {
        // A session that ends ends its call too (the app shows the login screen, which has no
        // call controls): the engine is closed and the devices released.
        // Weak: `Live` holds the sender of this stream, so a strong reference here would keep the
        // stream, and the old session's client, alive for ever after a sign-out.
        let live = lock(&self.live).as_ref().map(Arc::downgrade);
        let ender = self.voice.session_ender();
        match lock(&self.events).take() {
            Some(rx) => stream::unfold(rx, move |mut rx| {
                let (ender, live) = (ender.clone(), live.clone());
                async move {
                    let e = rx.recv().await?;
                    if matches!(e, Event::SessionEnded(_)) {
                        let live = live.and_then(|l| l.upgrade());
                        drop(tokio::spawn(async move {
                            let weak = live.as_ref().map(Arc::downgrade);
                            ender.run(live).await;
                            if let Some(live) = weak {
                                tokio::join!(
                                    Live::close_once_told(live.clone()),
                                    Live::settle_end(live)
                                );
                            }
                        }));
                    }
                    Some((e, rx))
                }
            })
            .boxed(),
            None => stream::pending().boxed(),
        }
    }
}

impl RealBackend {
    /// Where an invite typed or pasted lives: a link names its server, a bare code is looked
    /// up on `server`, the signed-in one or the default.
    fn invite_server(&self, input: &str, server: Option<String>) -> Result<(String, String)> {
        let live = lock(&self.live).clone();
        let hosts: Vec<&str> = live
            .as_ref()
            .map(|l| vec![l.domain.as_str(), l.server_host.as_str()])
            .unwrap_or_default();
        match parse_invite(input, &hosts).map_err(BackendError)? {
            InviteTarget::Foreign {
                server_url, code, ..
            } => {
                check_address(&server_url)?;
                Ok((server_url, code))
            }
            InviteTarget::Home { code } => {
                let server = live.map_or_else(
                    || {
                        server
                            .filter(|s| !s.trim().is_empty())
                            .map_or_else(|| self.server_or_default(), |s| normalize_server(&s))
                    },
                    |l| l.saved.server.clone(),
                );
                if server.is_empty() {
                    return Err(BackendError(NO_SERVER.to_owned()));
                }
                check_address(&server)?;
                Ok((server, code))
            }
        }
    }

    /// A backend whose certificate lookups go to `resolver`, for tests.
    #[cfg(test)]
    pub fn with_resolver(profile: Profile, resolver: Arc<dyn CertResolver + Send + Sync>) -> Self {
        let mut b = Self::new(profile, Some("http://localhost"));
        b.resolver = Some(resolver);
        b
    }
}

#[cfg(test)]
mod fault_tests {
    use super::*;

    fn file(name: &str, byte: u8) -> Upload {
        Upload {
            id: String::new(),
            name: name.to_owned(),
            mime: "text/plain".to_owned(),
            bytes: Arc::new(vec![byte]),
        }
    }

    #[test]
    fn a_picked_file_is_kept_until_its_message_is_sent() {
        let mut uploads = Uploads::default();
        let a = uploads.add(file("a.txt", 1));
        assert_eq!(uploads.get(&a).map(|u| u.bytes.to_vec()), Some(vec![1]));
        // A retry finds it again.
        assert!(uploads.get(&a).is_some());
        uploads.sent(std::slice::from_ref(&a));
        assert!(uploads.get(&a).is_none());
    }

    #[test]
    fn of_two_files_alike_each_attachment_gets_its_own() {
        let mut uploads = Uploads::default();
        let first = uploads.add(file("a.txt", 1));
        let second = uploads.add(file("a.txt", 2));
        assert_eq!(uploads.get(&first).map(|u| u.bytes.to_vec()), Some(vec![1]));
        assert_eq!(
            uploads.get(&second).map(|u| u.bytes.to_vec()),
            Some(vec![2])
        );
        uploads.sent(std::slice::from_ref(&first));
        assert!(uploads.get(&first).is_none());
        assert_eq!(
            uploads.get(&second).map(|u| u.bytes.to_vec()),
            Some(vec![2])
        );
    }

    #[tokio::test]
    async fn a_removed_file_is_not_kept_and_so_cannot_be_sent() {
        use crate::app::{App, Msg};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.txt");
        std::fs::write(&path, "secret").unwrap();
        let backend = Arc::new(RealBackend::new(
            Profile::new(dir.path(), "default"),
            Some("http://localhost"),
        ));
        let picker = Arc::new(crate::picker::FixedPicker::default());
        let (mut app, _) = App::boot(backend.clone(), picker);
        let first = backend
            .upload_attachment(path.clone(), Limits::default())
            .await
            .unwrap();
        let _ = app.update(Msg::Uploaded(crate::state::Nav::Home, Ok(first.clone())));
        let _ = app.update(Msg::RemoveAttachment(0));
        std::fs::write(&path, "public").unwrap();
        let second = backend
            .upload_attachment(path, Limits::default())
            .await
            .unwrap();
        assert!(lock(&backend.uploads).get(&first).is_none());
        let sent = lock(&backend.uploads).get(&second).map(|u| u.bytes);
        assert_eq!(sent.as_deref().map(Vec::as_slice), Some(&b"public"[..]));

        // Those of a thread that is left, and one that comes in after it.
        let kept = |a| lock(&backend.uploads).get(a).is_some();
        let third = backend.upload_bytes("c".into(), vec![3], Limits::default());
        let third = third.await.unwrap();
        app.thread_ui.attachments = vec![second.clone()];
        let _ = app.update(Msg::Tick);
        assert!(!kept(&second) && kept(&third));
        let _ = app.update(crate::threads::ThreadMsg::Uploaded(0, Ok(third.clone())).into());
        assert!(!kept(&third));
    }

    #[tokio::test]
    async fn a_second_app_on_the_same_data_is_told_that_harmony_runs() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::new(dir.path(), "default");
        let saved = profile::SavedSession {
            server: "http://localhost:9".into(),
            fid: "ada@localhost".into(),
            session_id: "d1".into(),
            hsat: "hsat_secret".into(),
            key_pem: "k".into(),
            cert_pem: "c".into(),
        };
        profile.save(&saved).unwrap();
        // The first app's client has the key storage.
        let keys = profile.ensure_keys_dir().unwrap();
        let first = FileStore::open_device(&keys, &saved.fid, &saved.session_id).unwrap();
        let second = RealBackend::new(profile.clone(), Some("http://localhost:9"));
        assert_eq!(second.login_status().await, Ok(LoginStatus::AlreadyRunning));
        // Nothing of the first app's was taken away.
        assert!(profile.load().unwrap().is_some());
        drop(first);
    }

    #[tokio::test]
    async fn signing_in_leaves_a_running_apps_session_and_keys_alone() {
        use harmony_client::chat::Persist as _;
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::new(dir.path(), "default");
        let saved = profile::SavedSession {
            server: "http://localhost:9".into(),
            fid: "ada@localhost".into(),
            session_id: "d1".into(),
            hsat: "hsat_secret".into(),
            key_pem: "k".into(),
            cert_pem: "c".into(),
        };
        profile.save(&saved).unwrap();
        let keys = profile.ensure_keys_dir().unwrap();
        let first = FileStore::open_device(&keys, &saved.fid, &saved.session_id).unwrap();
        first.persist().unwrap();
        let file = FileStore::path_for(&keys, &saved.fid, &saved.session_id);
        let before = std::fs::read(&file).unwrap();
        let second = RealBackend::new(profile.clone(), Some("http://localhost:9"));
        let refused = Err(BackendError(ALREADY_RUNNING.into()));
        // The same server, another one in the field, and a script.
        assert_eq!(second.start_login(None).await, refused);
        let other = Some("http://localhost:7".to_owned());
        assert_eq!(second.start_login(other).await, refused);
        let script = second.enrol_with_hsat("http://localhost:9", "hsat_x").await;
        assert_eq!(script, refused);
        assert_eq!(profile.load().unwrap().unwrap().session_id, "d1");
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn a_refusal_without_its_own_text_is_a_sentence() {
        let refused = ChatError::Api {
            status: 413,
            code: ChatErrorCode::QuotaExceeded,
            message: "your attachment storage is full".into(),
            details: serde_json::Value::Null,
            retry_after: None,
        };
        assert_eq!(describe(&refused).0, "Your attachment storage is full.");
    }

    fn api(status: u16, code: ChatErrorCode, message: &str) -> ChatError {
        ChatError::Api {
            status,
            code,
            message: message.into(),
            details: serde_json::Value::Null,
            retry_after: None,
        }
    }

    #[test]
    fn a_refusal_names_no_code_status_or_permission() {
        let no = api(
            403,
            ChatErrorCode::MissingPermission,
            "missing permission PIN_MESSAGES",
        );
        assert_eq!(describe(&no).0, "You may not do that here.");
        assert_eq!(
            describe_pin(&no, true).0,
            "Only moderators can pin messages here."
        );
        assert_eq!(
            describe_pin(&no, false).0,
            "Only moderators can unpin messages here."
        );
        for bare in [
            api(403, ChatErrorCode::Other("HTTP_403".into()), ""),
            api(401, ChatErrorCode::Unauthorized, ""),
        ] {
            assert_eq!(describe(&bare).0, "The server refused this.");
        }
        let down = api(502, ChatErrorCode::Other("HTTP_502".into()), "");
        assert_eq!(
            describe_pin(&down, true).0,
            "The server did not answer properly. Try again in a moment."
        );
    }

    #[tokio::test]
    async fn an_unreadable_session_does_not_hide_that_another_app_runs() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::new(dir.path(), "default");
        let keys = profile.ensure_keys_dir().unwrap();
        let first = FileStore::open_device(&keys, "ada@localhost", "d1").unwrap();
        std::fs::write(profile.dir().join("session.json"), "not readable").unwrap();
        let second = RealBackend::new(profile.clone(), Some("http://localhost:9"));
        let script = second.enrol_with_hsat("http://localhost:9", "hsat_x").await;
        assert_eq!(script, Err(BackendError(ALREADY_RUNNING.into())));
        // A sign-in with another device is refused before a code is shown.
        let code = second.start_device_sign_in(None).await;
        assert_eq!(code.err(), Some(BackendError(ALREADY_RUNNING.into())));
        drop(first);
        let script = second.enrol_with_hsat("http://localhost:9", "hsat_x").await;
        assert_ne!(script, Err(BackendError(ALREADY_RUNNING.into())));
    }

    #[tokio::test]
    async fn a_sign_in_saved_while_the_old_one_ends_is_not_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::new(dir.path(), "default");
        let session = |id: &str| profile::SavedSession {
            server: "http://localhost:9".into(),
            fid: "ada@localhost".into(),
            session_id: id.into(),
            hsat: "hsat_secret".into(),
            key_pem: "k".into(),
            cert_pem: "c".into(),
        };
        profile.save(&session("old")).unwrap();
        let newer = async {
            profile.save(&session("new")).unwrap();
            None
        };
        live::forget_profile(&profile, "old", newer).await;
        assert_eq!(profile.load().unwrap().unwrap().session_id, "new");
        live::forget_profile(&profile, "new", async { None }).await;
        assert!(profile.load().unwrap().is_none());
    }

    fn session(id: &str) -> profile::SavedSession {
        profile::SavedSession {
            server: "http://localhost:9".into(),
            fid: "ada@localhost".into(),
            session_id: id.into(),
            hsat: "hsat_secret".into(),
            key_pem: "k".into(),
            cert_pem: "c".into(),
        }
    }

    /// A running app's key storage for `id`.
    fn running(profile: &Profile, id: &str) -> FileStore {
        use harmony_client::chat::Persist as _;
        let keys = profile.ensure_keys_dir().unwrap();
        let store = FileStore::open_device(&keys, "ada@localhost", id).unwrap();
        store.persist().unwrap();
        store
    }

    fn keys_of(profile: &Profile, id: &str) -> std::path::PathBuf {
        FileStore::path_for(&profile.keys_dir(), "ada@localhost", id)
    }

    fn saved_id(profile: &Profile) -> Option<String> {
        profile.load().unwrap().map(|s| s.session_id)
    }

    #[test]
    fn a_sign_in_takes_only_the_place_of_the_session_read_at_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::new(dir.path(), "default");
        profile.save(&session("old")).unwrap();
        // Another app has saved its own, with no lock yet.
        profile.save(&session("theirs")).unwrap();
        for was in [Some("old"), None] {
            assert_eq!(profile.replace(was, &session("mine"), None), Ok(false));
            assert_eq!(saved_id(&profile).as_deref(), Some("theirs"));
        }
        // Its lock counts, unlike that of the session the sign-in has claimed.
        let theirs = running(&profile, "theirs");
        let old = keys_of(&profile, "old");
        assert_eq!(
            profile.replace(Some("theirs"), &session("mine"), Some(&old)),
            Ok(false)
        );
        drop(theirs);
        assert_eq!(
            profile.replace(Some("theirs"), &session("mine"), None),
            Ok(true)
        );
        assert_eq!(saved_id(&profile).as_deref(), Some("mine"));
    }

    #[test]
    fn a_session_that_ended_takes_only_itself_and_keys_nobody_has() {
        use profile::Forgot;
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::new(dir.path(), "default");
        profile.save(&session("theirs")).unwrap();
        assert_eq!(profile.forget(Some("old"), None), Ok(Forgot::Newer));
        let theirs = running(&profile, "theirs");
        for id in [Some("theirs"), None] {
            assert_eq!(profile.forget(id, None), Ok(Forgot::InUse));
        }
        assert_eq!(saved_id(&profile).as_deref(), Some("theirs"));
        assert!(keys_of(&profile, "theirs").exists());
        drop(theirs);
        assert_eq!(profile.forget(Some("theirs"), None), Ok(Forgot::Deleted));
        assert_eq!(saved_id(&profile), None);
        assert!(!profile.keys_dir().exists());
    }

    #[tokio::test]
    async fn signing_out_without_a_session_leaves_a_running_apps_alone() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::new(dir.path(), "default");
        profile.save(&session("theirs")).unwrap();
        let theirs = running(&profile, "theirs");
        let second = RealBackend::new(profile.clone(), Some("http://localhost:9"));
        assert_eq!(
            second.logout().await.err(),
            Some(BackendError(KEYS_IN_USE.into()))
        );
        assert!(saved_id(&profile).is_some() && keys_of(&profile, "theirs").exists());
        drop(theirs);
    }

    #[test]
    fn old_keys_are_dropped_but_not_the_new_ones_or_those_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::new(dir.path(), "default");
        drop(running(&profile, "old"));
        drop(running(&profile, "mine"));
        let theirs = running(&profile, "theirs");
        profile.drop_keys(&keys_of(&profile, "mine"));
        assert!(!keys_of(&profile, "old").exists());
        assert!(keys_of(&profile, "mine").exists());
        assert!(keys_of(&profile, "theirs").exists());
        drop(theirs);
    }

    #[test]
    fn a_renewed_certificate_does_not_bring_back_an_old_session() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::new(dir.path(), "default");
        profile.save(&session("new")).unwrap();
        profile.renew_cert("old", "c2".into()).unwrap();
        assert_eq!(profile.load().unwrap().unwrap().cert_pem, "c");
        profile.renew_cert("new", "c2".into()).unwrap();
        assert_eq!(profile.load().unwrap().unwrap().cert_pem, "c2");
    }

    #[test]
    fn one_change_of_the_session_waits_for_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::new(dir.path(), "default");
        profile.save(&session("old")).unwrap();
        // Also for a second app: its profile is its own.
        let other = Profile::new(dir.path(), "default");
        let held = profile.exclusive().unwrap();
        let save = std::thread::spawn(move || other.save(&session("new")));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(saved_id(&profile).as_deref(), Some("old"));
        drop(held);
        save.join().unwrap().unwrap();
        assert_eq!(saved_id(&profile).as_deref(), Some("new"));
    }

    #[test]
    fn a_wrong_recovery_code_is_said_as_that() {
        assert_eq!(
            describe(&ChatError::VaultKeyWrong).0,
            "That recovery code is not right. Check it and try again."
        );
    }

    #[test]
    fn a_session_that_cannot_resume_asks_once_to_sign_in_again() {
        for why in [
            describe(&ChatError::SessionExpired),
            BackendError("The server did not answer in time.".into()),
        ] {
            let text = resume_failed(why).0;
            assert_eq!(text.matches("Sign in again").count(), 1, "{text}");
        }
    }

    #[test]
    fn a_lapsed_certificate_asks_to_sign_in_again() {
        let text = describe(&ChatError::SessionExpired).0;
        assert!(text.contains("Sign in again"), "{text}");
    }
}

#[cfg(test)]
mod link_secret_tests {
    use super::link_secret;

    #[test]
    fn the_secret_comes_from_the_fragment_only() {
        assert_eq!(
            link_secret("https://id.example/lc/ABCD1234#harmony-pair=s3cr3t").as_deref(),
            Some("s3cr3t")
        );
        assert_eq!(
            link_secret(" https://id.example/lc/X#a=1&harmony-pair=k ").as_deref(),
            Some("k")
        );
        assert_eq!(link_secret("https://id.example/lc/ABCD1234"), None);
        assert_eq!(link_secret("ABCD1234"), None);
        assert_eq!(link_secret("https://id.example/lc/X#harmony-pair="), None);
    }
}

#[cfg(test)]
mod link_secret_server_tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use harmony_client::seal::{KeyVault, SealError, SealKey};

    #[test]
    fn the_pairing_secret_goes_only_to_the_server_its_code_was_opened_for() {
        let root = tempfile::tempdir().unwrap();
        let backend = RealBackend::new(Profile::new(root.path(), "d"), None);
        *lock(&backend.link_secret) = Some(("https://a.example".into(), "s".into()));
        assert_eq!(backend.take_link_secret("https://b.example"), None);
        assert_eq!(
            backend.take_link_secret("https://a.example").as_deref(),
            Some("s")
        );
    }

    #[test]
    fn the_server_of_a_stored_session_is_remembered_before_it_resumes() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::new(root.path(), "d");
        profile
            .save(&SavedSession {
                server: "http://localhost:1".into(),
                fid: "alice@a.test".into(),
                session_id: "s1".into(),
                hsat: "hsat_x".into(),
                key_pem: "k".into(),
                cert_pem: "c".into(),
            })
            .unwrap();
        let backend = RealBackend::new(profile.clone(), None);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let status = runtime.block_on(backend.login_status());
        assert_eq!(status, Ok(LoginStatus::Unreachable));
        assert_eq!(profile.last_server().as_deref(), Some("http://localhost:1"));
        assert!(profile.load().unwrap().is_some());
        // Encrypted, and the key store does not answer at the next start.
        let vault = Arc::new(harmony_client::seal::MemoryVault::new());
        let (sealed, _) = Profile::protected(root.path(), "d", vault);
        assert!(sealed.load().unwrap().is_some());
        let locked = RealBackend::new(Profile::new(root.path(), "d"), None);
        let status = runtime.block_on(locked.login_status());
        assert_eq!(status, Ok(LoginStatus::KeyStoreLocked));
    }

    /// A key store that opens, is locked, is not running or has lost the key.
    #[derive(Debug, Default)]
    struct Store {
        inner: harmony_client::seal::MemoryVault,
        state: AtomicUsize,
    }
    const OPEN: usize = 0;
    const SHUT: usize = 1;
    const AWAY: usize = 2;
    const GONE: usize = 3;

    impl KeyVault for Store {
        fn get(&self, account: &str) -> std::result::Result<Option<SealKey>, SealError> {
            match self.state.load(Ordering::SeqCst) {
                SHUT => Err(SealError("locked".into())),
                AWAY => Err(SealError(format!("{}: no bus", keychain::AWAY))),
                GONE => Ok(None),
                _ => self.inner.get(account),
            }
        }
        fn set(&self, account: &str, key: &SealKey) -> std::result::Result<(), SealError> {
            self.inner.set(account, key)
        }
        fn delete(&self, account: &str) -> std::result::Result<(), SealError> {
            self.inner.delete(account)
        }
    }

    /// A sealed session, and a backend whose start found the key store as `state`.
    fn sealed(root: &Path, store: &Arc<Store>, state: usize) -> (RealBackend, Vec<u8>) {
        let (profile, _) = Profile::protected(root, "d", Arc::clone(store) as Arc<dyn KeyVault>);
        profile
            .save(&SavedSession {
                server: "http://localhost:1".into(),
                fid: "alice@a.test".into(),
                session_id: "s1".into(),
                hsat: "hsat_x".into(),
                key_pem: "k".into(),
                cert_pem: "c".into(),
            })
            .unwrap();
        let bytes = std::fs::read(profile.dir().join("session.json")).unwrap();
        store.state.store(state, Ordering::SeqCst);
        let (profile, _) = Profile::protected(root, "d", Arc::clone(store) as Arc<dyn KeyVault>);
        (RealBackend::new(profile, None), bytes)
    }

    fn on_runtime<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    /// The errors of the three ways of signing in.
    async fn sign_ins(backend: &RealBackend) -> [String; 3] {
        let server = Some("http://localhost:1".to_owned());
        // Past the guard it waits for the browser.
        let wait = std::time::Duration::from_secs(2);
        let browser = match tokio::time::timeout(wait, backend.start_login(server.clone())).await {
            Ok(done) => done.unwrap_err().0,
            Err(_) => "waiting for the browser".to_owned(),
        };
        [
            browser,
            backend.start_device_sign_in(server).await.unwrap_err().0,
            backend
                .enrol_with_hsat("http://localhost:1", "hsat_y")
                .await
                .unwrap_err()
                .0,
        ]
    }

    #[test]
    fn no_sign_in_replaces_a_session_that_a_locked_key_store_holds_shut() {
        for state in [SHUT, AWAY] {
            let root = tempfile::tempdir().unwrap();
            let store = Arc::new(Store::default());
            let (backend, bytes) = sealed(root.path(), &store, state);
            on_runtime(async {
                for e in sign_ins(&backend).await {
                    assert!(e.contains("key store"), "{state}: {e}");
                }
            });
            let file = root.path().join("d/session.json");
            assert_eq!(std::fs::read(file).unwrap(), bytes);
        }
    }

    #[test]
    fn a_lost_key_or_the_users_word_lets_a_sign_in_go_on() {
        for (state, given_up) in [(GONE, false), (SHUT, true)] {
            let root = tempfile::tempdir().unwrap();
            let store = Arc::new(Store::default());
            let (backend, _) = sealed(root.path(), &store, state);
            if given_up {
                backend.abandon_old_session();
            }
            on_runtime(async {
                // They fail at the server, which is not there.
                for e in sign_ins(&backend).await {
                    assert!(!e.contains("key store"), "{state}: {e}");
                }
            });
        }
    }

    #[test]
    fn a_key_store_that_is_not_running_yet_is_asked_again_by_itself() {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::default());
        let (backend, _) = sealed(root.path(), &store, AWAY);
        on_runtime(async {
            let status = backend.login_status().await;
            assert_eq!(status, Ok(LoginStatus::KeyStoreAway));
            // It came up, locked: from here on only when asked.
            store.state.store(SHUT, Ordering::SeqCst);
            let status = backend.login_status().await;
            assert_eq!(status, Ok(LoginStatus::KeyStoreLocked));
            store.state.store(OPEN, Ordering::SeqCst);
            let status = backend.login_status().await;
            assert_eq!(status, Ok(LoginStatus::KeyStoreLocked));
            backend.unlock_key_store().await.unwrap();
            let status = backend.login_status().await;
            assert_eq!(status, Ok(LoginStatus::Unreachable));
        });
    }

    #[test]
    fn a_device_sign_in_waits_for_a_try_under_way() {
        let root = tempfile::tempdir().unwrap();
        let backend = RealBackend::new(Profile::new(root.path(), "d"), None);
        on_runtime(async {
            let trying = backend.resuming.lock().await;
            let code = backend.start_device_sign_in(Some("http://localhost:1".into()));
            tokio::pin!(code);
            let wait = std::time::Duration::from_millis(200);
            assert!(tokio::time::timeout(wait, &mut code).await.is_err());
            drop(trying);
            assert!(code.await.is_err());
        });
    }

    #[test]
    fn what_may_pass_is_tried_again() {
        let api = |status| ChatError::Api {
            status,
            code: ChatErrorCode::Unsupported,
            message: String::new(),
            details: serde_json::Value::Null,
            retry_after: None,
        };
        for passing_one in [
            ChatError::Transport("x".into()),
            ChatError::Timeout("x".into()),
            api(500),
            api(503),
        ] {
            assert!(passing(&passing_one), "{passing_one}");
        }
        assert!(!passing(&api(403)));
        assert!(!passing(&ChatError::SessionExpired));

        let why = || BackendError("The server did not answer in time.".into());
        assert_eq!(goes_on(why(), false, true), Ok(LoginStatus::Unreachable));
        assert!(goes_on(why(), false, false).is_err());
        assert_eq!(goes_on(why(), true, false), Ok(LoginStatus::ClockWrong));
        let over = describe(&ChatError::SessionExpired);
        assert_eq!(
            goes_on(over.clone(), true, false),
            Ok(LoginStatus::ClockWrong)
        );
        assert!(goes_on(over, false, true).is_err());
    }
}
