// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The running part of a session: the chat client, the cache that maps its state to the UI's,
//! and the task that turns SDK events into UI events.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use harmony_client::certs::HttpCertResolver;
use harmony_client::chat::{self as sdk, ChatEvents, Renewals, RenewingTokenSource, SessionEvent};
use harmony_client::login::{EndVerdict, Hsat, SessionsClient};
use iced::futures::future::join_all;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

#[path = "live_profiles.rs"]
pub mod profiles;

use super::invite::InviteTarget;
use super::map::{self, Counts, People};
use super::profile::{Profile, SavedSession, SignedOutNote};
use super::{Client, sdk as call};
use crate::backend::LOCAL_ID;
use crate::backend::{
    ChannelId, Community, CommunityDetail, CommunityId, DmChannel, Event, HostMode, Message,
    MessageId, Presence, RailEntry, ReplyRef, Result, User, UserId,
};

#[derive(Default)]
struct Cache {
    ready: bool,
    home: Vec<sdk::CommunityView>,
    foreign: Vec<sdk::CommunityView>,
    dms: Vec<sdk::Channel>,
    counts: Counts,
    people: People,
    /// The personas verified last, by scope and who presents them: shown on while another check
    /// cannot be made.
    personas: HashMap<(String, String), profiles::Verified>,
    /// The emoji of a reaction tag, by `(message, tag)`: removals only carry the tag.
    emoji: HashMap<(String, String), String>,
    /// Author and first line of messages seen, to show what a reply refers to.
    /// By message: its author, its snippet, and whether a webhook wrote it.
    snippets: HashMap<String, (String, String, bool)>,
    /// Messages shown as unreadable, to try again when keys arrive.
    pending: Vec<(String, String)>,
    /// How to reach other servers, by domain.
    urls: HashMap<String, String>,
    /// The other servers that said `ready`.
    ready_hosts: HashSet<String>,
    /// The files of messages seen, by attachment id: they carry the keys to read them.
    attachments: HashMap<String, (String, harmony_e2ee::attachment::AttachmentRef)>,
    /// The compiled content rules of channels read so far (`None`: it has none).
    rules: HashMap<String, Option<Arc<sdk::CompiledRules>>>,
    /// The names of the voice channels seen, by channel id.
    voice_names: HashMap<String, String>,
    /// The incoming calls ringing this account (harmony-voice §3.2).
    rings: Vec<crate::calls::Ring>,
    /// The connections last left on purpose (not lost ones), oldest first.
    left: Vec<crate::voice::LeftRoom>,
    /// The calls last told as over, oldest first.
    ended: Vec<crate::calls::CallInfo>,
}

/// The statement of who signed this device out comes up to 31 s after the end of the session.
const TOLD_WAIT: std::time::Duration = std::time::Duration::from_secs(35);
/// When to ask the server again whether the session is over ([`harmony_client::login::END_APART`]).
const ASK_AGAIN: std::time::Duration = std::time::Duration::from_secs(35);

/// Asks the server whether the session `saved` is over; what it says is kept in the profile.
pub async fn ask_end(profile: &Profile, saved: &SavedSession) -> EndVerdict {
    let sessions = harmony_client::tls::http_client().ok().and_then(|http| {
        SessionsClient::new(http, &saved.server, Hsat::new(saved.hsat.clone())).ok()
    });
    let Some(sessions) = sessions else {
        return EndVerdict::Unknown;
    };
    let mut check = profile.end_check(&saved.session_id);
    let said = check.ask(&sessions).await;
    // Another sign-in may have taken the place of this one meanwhile.
    if matches!(profile.load(), Ok(Some(now)) if now.session_id == saved.session_id) {
        profile.note_end_check(&saved.session_id, check);
    }
    said
}

pub struct Live {
    pub client: Client,
    pub saved: SavedSession,
    /// The home domain: what the account's FID ends with.
    pub domain: String,
    /// The host the server is reached at (differs from `domain` only in tests and tunnels).
    pub server_host: String,
    pub http: reqwest::Client,
    resolver: Option<HttpCertResolver>,
    profile: Profile,
    renewing: Arc<RenewingTokenSource>,
    ui: mpsc::UnboundedSender<Event>,
    cache: Mutex<Cache>,
    first: Mutex<Option<oneshot::Sender<std::result::Result<(), String>>>>,
    /// The servers whose connection is lost.
    offline: Mutex<HashSet<String>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// The status chosen on this computer, as the core takes it (also when it cannot be
    /// written).
    status: Mutex<String>,
    /// Saves of the rail arrangement under way; events about the space list are not ours then.
    saving: std::sync::atomic::AtomicUsize,
    /// Counts the space-list updates seen, to show only the last of a burst.
    rail_gen: Arc<std::sync::atomic::AtomicU64>,
    /// Ends the writing of the key file, which the client would make again after its deletion.
    keys: sdk::FileStoreStop,
    /// The session ended and the profile was deleted.
    forgotten: std::sync::atomic::AtomicBool,
    /// Who signed this device out is known.
    told: Arc<tokio::sync::Notify>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Live {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        client: Client,
        saved: SavedSession,
        domain: String,
        http: reqwest::Client,
        resolver: Option<HttpCertResolver>,
        ui: mpsc::UnboundedSender<Event>,
        events: ChatEvents,
        first: oneshot::Sender<std::result::Result<(), String>>,
        profile: Profile,
        renewing: Arc<RenewingTokenSource>,
        renewals: Renewals,
        keys: sdk::FileStoreStop,
    ) -> Arc<Self> {
        let server_host = reqwest::Url::parse(&saved.server)
            .ok()
            .and_then(|u| {
                // `host:port` when the URL has a port: a ported server is named with it.
                u.host_str().map(|h| {
                    u.port()
                        .map_or_else(|| h.to_owned(), |p| format!("{h}:{p}"))
                })
            })
            .unwrap_or_default();
        let saved_fid = saved.fid.clone();
        let live = Arc::new(Self {
            client,
            saved,
            domain,
            server_host,
            http,
            resolver: resolver.clone(),
            status: Mutex::new(
                profile
                    .status(&saved_fid)
                    .unwrap_or_else(|| "online".to_owned()),
            ),
            profile,
            renewing,
            ui,
            cache: Mutex::new(Cache::default()),
            first: Mutex::new(Some(first)),
            offline: Mutex::new(HashSet::new()),
            tasks: Mutex::new(Vec::new()),
            saving: std::sync::atomic::AtomicUsize::new(0),
            rail_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            keys,
            forgotten: std::sync::atomic::AtomicBool::new(false),
            told: Arc::default(),
        });
        let mut tasks = vec![tokio::spawn(pump(Arc::clone(&live), events))];
        // Weak: the client holds this for as long as it lives, and `Live` holds the client.
        let for_session = Arc::downgrade(&live);
        live.client
            .keep_session(Arc::clone(&live.renewing), renewals, move |event| {
                if let Some(live) = for_session.upgrade() {
                    live.on_session(event);
                }
            });
        if let Some(resolver) = resolver {
            // A certificate that arrived may unlock messages that were waiting for it.
            let (client, updated) = (live.client.clone(), resolver.updated());
            tasks.push(tokio::spawn(async move {
                loop {
                    updated.notified().await;
                    client.retry_pending().await;
                }
            }));
        }
        // Persona certificates end after 14 days: give them new ones when half is spent (chat
        // spec §2.11.4), a little after start and then every hour.
        let for_personas = Arc::clone(&live);
        tasks.push(tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            loop {
                for_personas.reissue_personas(None).await;
                tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
            }
        }));
        *lock(&live.tasks) = tasks;
        live
    }

    /// What the client says of the session: a renewed certificate (already given to the
    /// encryption engine) goes into the profile; a session that is over ends the app's session
    /// with a plain message.
    fn on_session(&self, event: SessionEvent) {
        let over = match event {
            SessionEvent::CertRenewed(cert) => {
                // Not into a session that was saved after this one.
                let id = self.saved.session_id.clone();
                store_cert(self.profile.clone(), id, cert.to_pem(), CERT_AGAIN);
                return;
            }
            SessionEvent::Expired => "Your certificate expired and could not be renewed.",
            SessionEvent::Refused => "Your session is no longer valid on the server.",
        };
        self.emit(Event::SessionEnded(format!(
            "{over} Sign in again to continue."
        )));
    }

    /// Asks the server whether the session is over, and again later until that is clear. The
    /// profile goes once it said so twice; else the next start goes on with that.
    pub async fn settle_end(live: std::sync::Weak<Self>) {
        while let Some(live) = live.upgrade() {
            if live.forgotten.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            match ask_end(&live.profile, &live.saved).await {
                EndVerdict::GoesOn => return,
                EndVerdict::EndedForGood => {
                    live.forget().await;
                    return;
                }
                EndVerdict::Ended | EndVerdict::Unknown => {}
            }
            drop(live);
            tokio::time::sleep(ASK_AGAIN).await;
        }
    }

    /// Deletes the profile of a session that is over, once, unless a later sign-in has saved
    /// another one by then. The client stays open to hear who signed this device out
    /// ([`Self::close_once_told`]) and writes nothing any more. What is needed to ask at the next
    /// start stays, without a key.
    async fn forget(&self) {
        if self
            .forgotten
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        let trace = async {
            let trace = self.client.signed_out_trace().await.map(Box::new);
            self.keys.stop();
            trace.ok()
        };
        forget_profile(&self.profile, &self.saved.session_id, trace).await;
    }

    /// Closes the client of a session that ended once it is known who ended it, or nobody said
    /// so in time. A new sign-in closes it at once.
    pub async fn close_once_told(live: std::sync::Weak<Self>) {
        let Some(told) = live.upgrade().map(|l| Arc::clone(&l.told)) else {
            return;
        };
        let _ = tokio::time::timeout(TOLD_WAIT, told.notified()).await;
        if let Some(live) = live.upgrade() {
            live.client.close();
        }
    }

    /// Ends this client for good: nothing of it reaches the profile any more.
    /// Writes no key file any more.
    pub fn stop_saving(&self) {
        self.keys.stop();
    }

    pub fn end(&self) {
        self.shutdown();
    }

    pub fn shutdown(&self) {
        // The client first: nothing of it may take a write that no longer happens for done.
        self.client.close();
        for t in lock(&self.tasks).drain(..) {
            t.abort();
        }
        // Also gives up the file, for a next client of this process. After a sign-out, which has
        // stopped it already, this changes nothing.
        self.keys.close();
    }

    pub fn me(&self) -> User {
        let mut me = lock(&self.cache).people.user(&self.saved.fid);
        // Unless another device is heard to be more active: the choice made here.
        if me.presence == Presence::Offline {
            me.presence = map::presence_from(&self.chosen_status());
        }
        me
    }

    /// Remembers the user's own custom status (a later `me()` and member lists show it).
    pub fn remember_own_status(&self, status: crate::status::UserStatus) {
        lock(&self.cache)
            .people
            .statuses
            .insert(self.saved.fid.clone(), status);
    }

    /// Shows `text` to the user as a notice.
    pub fn notice(&self, text: &str) {
        self.emit(Event::Notice(text.to_owned()));
    }

    pub(super) fn emit(&self, e: Event) {
        let _ = self.ui.send(e);
    }

    /// Tells the UI that voice changed (a room, the connection, a picture).
    pub(super) fn notify_voice(&self) {
        self.emit(Event::VoiceChanged);
    }

    /// The rings on screen now.
    pub(super) fn rings(&self) -> Vec<crate::calls::Ring> {
        lock(&self.cache).rings.clone()
    }

    /// The connections last left on purpose.
    pub(super) fn left_rooms(&self) -> Vec<crate::voice::LeftRoom> {
        lock(&self.cache).left.clone()
    }

    /// The calls last told as over.
    pub(super) fn ended_calls(&self) -> Vec<crate::calls::CallInfo> {
        lock(&self.cache).ended.clone()
    }

    /// Takes a call event into the rings (the same rules as the web's `reduceIncoming`).
    fn call_event(&self, e: &crate::calls::CallEvent) {
        let me = UserId::new(&self.saved.fid);
        let mut c = lock(&self.cache);
        c.rings = crate::calls::reduce_incoming(&c.rings, e, &me);
        if let crate::calls::CallEvent::Changed { name, call } = e
            && name == "call.end"
        {
            c.ended.push(call.clone());
            if c.ended.len() > 16 {
                c.ended.remove(0);
            }
        }
    }

    /// The name shown for someone in a voice room.
    pub(super) fn display_name(&self, fid: &str) -> String {
        lock(&self.cache).people.user(fid).name
    }

    /// The name of a voice channel of a community seen so far.
    pub(super) fn voice_channel_name(&self, id: &str) -> String {
        lock(&self.cache)
            .voice_names
            .get(id)
            .cloned()
            .unwrap_or_else(|| "Voice".to_owned())
    }

    /// Looks at `community` (typing and presence of its members are sent for it).
    pub fn set_focus(&self, community: Option<&str>) {
        self.client.focus(community);
    }

    pub fn set_status(&self, status: &'static str) {
        status.clone_into(&mut lock(&self.status));
        self.client.set_presence(status);
        if let Err(e) = self.profile.keep_status(&self.saved.fid, status) {
            self.notice(&format!(
                "Your status could not be saved on this computer: {e}"
            ));
        }
    }

    /// The status chosen on this computer, as the core takes it.
    pub fn chosen_status(&self) -> String {
        lock(&self.status).clone()
    }

    /// Forgets what a server said of who is online and takes what its new `ready` says: a
    /// break may have hidden that somebody left.
    fn replace_presences(&self, r: &sdk::Ready) -> Vec<Event> {
        let offline = lock(&self.offline).clone();
        let mut c = lock(&self.cache);
        if !r.is_home {
            c.ready_hosts.insert(r.host.clone());
        }
        let others = c
            .ready_hosts
            .iter()
            .filter(|h| **h != self.domain && !offline.contains(*h))
            .cloned()
            .collect();
        let gone = map::stale_presences(
            &c.people.presence,
            &self.saved.fid,
            &r.host,
            r.is_home,
            &others,
        );
        let mut told = Vec::new();
        for fid in gone {
            c.people.presence.remove(&fid);
            if !r.presences.iter().any(|p| p.fid == fid) {
                told.push((fid, Presence::Offline));
            }
        }
        for p in &r.presences {
            let presence = map::presence_from(&p.status);
            c.people.presence.insert(p.fid.clone(), presence);
            told.push((p.fid.clone(), presence));
        }
        told.into_iter()
            .map(|(fid, presence)| Event::PresenceChanged {
                user: UserId::new(fid),
                presence,
            })
            .collect()
    }

    /// Asks the UI to list its channels again, now and twice more: a message sent just before
    /// a new connection was up is not pushed to it, and the keys for it may arrive late.
    pub fn resync_soon(&self, host: Option<String>) {
        self.emit(Event::Resync(host.clone()));
        let ui = self.ui.clone();
        tokio::spawn(async move {
            for secs in [3, 8] {
                tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                let _ = ui.send(Event::Resync(host.clone()));
            }
        });
    }

    /// The file of an attachment, decrypted.
    pub async fn download(&self, id: &str) -> Result<Vec<u8>> {
        let found = lock(&self.cache).attachments.get(id).cloned();
        let Some((channel, file)) = found else {
            return Err(crate::backend::BackendError(
                "This file is not available any more. Open the channel again.".to_owned(),
            ));
        };
        call(self.client.download_attachment(&channel, &file).await)
    }

    /// The people who reacted to a message with the reaction `key`: its tag, else its emoji.
    pub async fn reactors(&self, channel: &str, id: &str, key: &str) -> Result<Vec<User>> {
        let message = call(self.client.get_message(channel, id).await)?;
        let Some(tag) = message
            .reactions
            .iter()
            .find(|r| r.tag == key || r.emoji.as_deref() == Some(key))
            .map(|r| r.tag.clone())
        else {
            return Ok(vec![]);
        };
        let fids = call(self.client.list_reactors(channel, id, &tag).await)?;
        self.learn_names(fids.clone()).await;
        let c = lock(&self.cache);
        Ok(fids.iter().map(|f| c.people.user(f)).collect())
    }

    // ---- state from the server ----------------------------------------------------

    fn apply_ready(&self, r: &sdk::Ready) -> bool {
        let mut c = lock(&self.cache);
        let first = !c.ready;
        c.ready = true;
        c.home.clone_from(&r.communities);
        c.dms.clone_from(&r.dms);
        let channels = r
            .communities
            .iter()
            .flat_map(|v| v.channels.iter())
            .chain(r.dms.iter());
        c.counts = map::counts(channels, &r.read_states);
        for p in &r.presences {
            c.people
                .presence
                .insert(p.fid.clone(), map::presence_from(&p.status));
            c.people.statuses.insert(
                p.fid.clone(),
                map::status_from(p.custom_status.as_ref(), p.activity.as_ref(), Some(&p.host)),
            );
        }
        if let Some(name) = r.profile.as_ref().and_then(|p| p.display_name.clone()) {
            c.people.names.insert(r.fid.clone(), name);
        }
        match r.profile.as_ref().and_then(|p| p.avatar.clone()) {
            Some(a) => c.people.avatars.insert(r.fid.clone(), a),
            None => c.people.avatars.remove(&r.fid),
        };
        first
    }

    /// Keeps the counts for what is loaded later in step with a read on another device, and
    /// gives the newest message of the conversation as last listed.
    fn note_read(&self, r: &sdk::ReadState) -> Option<String> {
        let mut c = lock(&self.cache);
        let newest = c
            .home
            .iter()
            .chain(c.foreign.iter())
            .flat_map(|v| v.channels.iter())
            .chain(c.dms.iter())
            .find(|ch| ch.id == r.channel_id)
            .and_then(|ch| ch.last_message_id.clone());
        if r.last_read_id >= newest {
            c.counts.remove(&r.channel_id);
        }
        newest
    }

    pub fn remember_view(&self, view: sdk::CommunityView) {
        let mut c = lock(&self.cache);
        let list = if view.community.host.is_empty() || view.community.host == self.domain {
            &mut c.home
        } else {
            &mut c.foreign
        };
        match list
            .iter_mut()
            .find(|v| v.community.id == view.community.id)
        {
            Some(old) => *old = view,
            None => list.push(view),
        }
    }

    /// The cached view of a community, or the server's when the cache has none yet.
    pub(super) async fn view_or_fetch(&self, id: &str) -> Result<sdk::CommunityView> {
        if let Some(v) = self.view(id) {
            return Ok(v);
        }
        let view = call(self.client.get_community(id).await)?;
        self.remember_view(view.clone());
        Ok(view)
    }

    pub(super) fn views(&self) -> Vec<sdk::CommunityView> {
        let c = lock(&self.cache);
        c.home.iter().chain(c.foreign.iter()).cloned().collect()
    }

    #[allow(clippy::option_option)]
    pub(super) fn cached_rules(&self, channel: &str) -> Option<Option<Arc<sdk::CompiledRules>>> {
        lock(&self.cache).rules.get(channel).cloned()
    }

    pub(super) fn cache_rules(&self, channel: &str, rules: Option<Arc<sdk::CompiledRules>>) {
        lock(&self.cache).rules.insert(channel.to_owned(), rules);
    }

    fn view(&self, id: &str) -> Option<sdk::CommunityView> {
        let c = lock(&self.cache);
        c.home
            .iter()
            .chain(c.foreign.iter())
            .find(|v| v.community.id == id)
            .cloned()
    }

    pub fn communities(&self) -> Vec<Community> {
        let c = lock(&self.cache);
        c.home
            .iter()
            .chain(c.foreign.iter())
            .map(|v| map::community(&v.community))
            .collect()
    }

    /// The communities, with stand-ins for those of other servers that are not loaded. Fails
    /// without the space list: the list would lack those, and they would seem to be left.
    pub async fn all_communities(&self) -> Result<Vec<Community>> {
        let spaces = call(self.client.list_spaces().await)?;
        let mut list = self.communities();
        let missing = super::rail::placeholders(&spaces, &list, &self.domain);
        list.extend(missing);
        Ok(list)
    }

    /// The other servers that do not answer.
    pub fn unavailable_hosts(&self) -> Vec<String> {
        let mut hosts: BTreeSet<String> = lock(&self.offline)
            .iter()
            .filter(|h| **h != self.domain)
            .cloned()
            .collect();
        hosts.extend(self.client.unavailable_hosts().into_iter().map(|u| u.host));
        hosts.into_iter().collect()
    }

    /// Loads the communities of other servers that are not loaded yet (those of `host`, or
    /// all), and says that each changed.
    async fn load_foreign(&self, host: Option<&str>) -> Result<Vec<Event>> {
        let spaces = call(self.client.list_spaces().await)?;
        let mut out = vec![];
        for c in super::rail::placeholders(&spaces, &self.communities(), &self.domain) {
            if host.is_some_and(|h| h != c.host) {
                continue;
            }
            if let Ok(view) = self.client.get_community(&c.id.0).await {
                self.remember_view(view);
                out.push(Event::CommunityChanged(c.id));
            }
        }
        Ok(out)
    }

    /// A move brought communities along: loads those the cache lacks, then has them listed.
    pub(super) async fn load_brought(&self) {
        if let Ok(list) = self.client.list_communities().await {
            for c in list {
                if self.view(&c.id).is_none()
                    && let Ok(view) = self.client.get_community(&c.id).await
                {
                    self.remember_view(view);
                }
            }
        }
        self.emit(Event::CommunitiesChanged);
    }

    /// Another server answers again: loads what is missing of it, then has it listed again.
    async fn after_host_back(&self, host: String) {
        for event in self.load_foreign(Some(&host)).await.unwrap_or_default() {
            self.emit(event);
        }
        self.emit(Event::Resync(Some(host)));
    }

    /// The rail arrangement the home server remembers.
    pub async fn rail_layout(&self) -> Result<Vec<RailEntry>> {
        Ok(super::rail::layout(&call(self.client.list_spaces().await)?))
    }

    /// Stores the rail arrangement in the space list: folders first, then communities, then
    /// the folders that are gone (deleting a folder keeps its communities).
    pub async fn save_rail(&self, entries: &[RailEntry]) -> Result<()> {
        let current = call(self.client.list_spaces().await)?;
        let host_of = |c: &CommunityId| {
            let view = self.view(&c.0).map(|v| v.community.host);
            super::rail::host_for(c, &current, view.as_deref(), &self.domain)
        };
        let mut wanted = super::rail::spaces(entries, host_of);
        super::rail::keep_pins(&mut wanted, &current);
        // The echo of our own changes must not undo the next ones.
        self.saving.fetch_add(1, Ordering::AcqRel);
        let done = self.apply_spaces(&wanted, &current).await;
        self.saving.fetch_sub(1, Ordering::AcqRel);
        done
    }

    /// Every notification setting of the user.
    pub async fn notification_settings(&self) -> Result<crate::notif::Settings> {
        Ok(map::notif_settings(&call(
            self.client.notification_settings().await,
        )?))
    }

    /// Changes the notification setting of a community or channel.
    pub async fn set_notifications(
        &self,
        scope: crate::notif::Scope,
        id: &str,
        update: &crate::notif::Update,
    ) -> Result<crate::notif::Setting> {
        let update = map::notif_update(update);
        let set = match scope {
            crate::notif::Scope::Community => {
                call(self.client.set_community_notifications(id, &update).await)?
            }
            crate::notif::Scope::Channel => {
                call(self.client.set_channel_notifications(id, &update).await)?
            }
        };
        Ok(map::notif_setting(&set))
    }

    /// The channels the user pinned, per community.
    pub async fn pinned_channels(&self) -> Result<HashMap<CommunityId, Vec<ChannelId>>> {
        Ok(super::rail::pins(&call(self.client.list_spaces().await)?))
    }

    /// Stores the pinned channels of a community on its space in the list.
    pub async fn save_pinned_channels(
        &self,
        community: &CommunityId,
        channels: &[ChannelId],
    ) -> Result<()> {
        let current = call(self.client.list_spaces().await)?;
        let mut space = if let Some(s) = current
            .iter()
            .find(|s| s.kind == "community" && s.id == community.0)
        {
            s.clone()
        } else {
            let host = self
                .view(&community.0)
                .map(|v| v.community.host)
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| self.domain.clone());
            sdk::Space {
                key: format!("{host}/{community}"),
                host,
                kind: "community".to_owned(),
                id: community.0.clone(),
                ..sdk::Space::default()
            }
        };
        space.pinned = channels.iter().map(|c| c.0.clone()).collect();
        // The echo of our own change must not undo the next one.
        self.saving.fetch_add(1, Ordering::AcqRel);
        let done = self.client.put_space(&space).await;
        self.saving.fetch_sub(1, Ordering::AcqRel);
        call(done).map(|_| ())
    }

    async fn apply_spaces(&self, wanted: &[sdk::Space], current: &[sdk::Space]) -> Result<()> {
        let changed = |s: &&sdk::Space| !current.contains(s);
        for kind in ["folder", "community"] {
            for space in wanted.iter().filter(|s| s.kind == kind).filter(changed) {
                call(self.client.put_space(space).await)?;
            }
        }
        for gone in current
            .iter()
            .filter(|s| s.kind == "folder" && !wanted.iter().any(|w| w.key == s.key))
        {
            call(self.client.delete_space(&gone.key).await)?;
        }
        Ok(())
    }

    /// The bytes of a picture; community icons come from the server of the community.
    pub async fn image(&self, community: Option<&str>, id: &str) -> Result<Vec<u8>> {
        match community {
            Some(c) => call(self.client.download_image_for(c, id).await),
            None => call(self.client.download_image(id).await),
        }
    }

    /// Fetches the display names of people not seen before.
    async fn learn_names(&self, fids: Vec<String>) {
        let unknown: Vec<String> = {
            let c = lock(&self.cache);
            let mut v: Vec<String> = fids
                .into_iter()
                .filter(|f| !c.people.names.contains_key(f))
                .collect();
            v.sort();
            v.dedup();
            v
        };
        let found = join_all(unknown.iter().take(200).map(|f| async move {
            let profile = self.client.get_profile(f).await.ok();
            let name = profile
                .as_ref()
                .and_then(|p| p.display_name.clone())
                .unwrap_or_default();
            let bot = profile.as_ref().is_some_and(|p| p.bot);
            // An answer without a picture forgets the old one; no answer leaves it.
            (f.clone(), name, profile.map(|p| p.avatar), bot)
        }))
        .await;
        let mut c = lock(&self.cache);
        for (fid, name, avatar, bot) in found {
            if bot {
                c.people.bots.insert(fid.clone());
            }
            match avatar {
                Some(avatar) => c.people.learned(&fid, name, avatar),
                None => {
                    c.people.names.insert(fid, name);
                }
            }
        }
    }

    /// Who has a device in the channel's encryption group, if that is known.
    pub async fn channel_readers(&self, channel: &str) -> Option<Vec<UserId>> {
        let readers = self.client.channel_readers(channel).await?;
        Some(readers.into_iter().map(UserId::new).collect())
    }

    pub async fn community_detail(&self, id: &str) -> Result<CommunityDetail> {
        let view = call(self.client.get_community(id).await)?;
        // Not the server's list alone: also whoever can read the encrypted chats without being
        // in it.
        let members = call(self.client.all_members(id).await)?;
        self.learn_names(members.iter().map(|m| m.fid.clone()).collect())
            .await;
        {
            let mut c = lock(&self.cache);
            for ch in view.channels.iter().filter(|ch| ch.kind == "voice") {
                c.voice_names
                    .insert(ch.id.clone(), ch.name.clone().unwrap_or_default());
            }
        }
        self.remember_view(view.clone());
        let personas = self.member_personas(id, &members).await;
        // The emoji and stickers are an extra: a server without them leaves the lists empty.
        let emoji = self.client.list_emoji(id).await.unwrap_or_default();
        let stickers = self.client.list_stickers(id).await.unwrap_or_default();
        // So are webhooks (for those who manage them) and the bots' commands.
        let hooks = if map::perms(&view).manage_webhooks {
            self.client.list_webhooks(id).await.unwrap_or_default()
        } else {
            Vec::new()
        };
        let bots = self.client.list_commands(id).await.unwrap_or_default();
        let c = lock(&self.cache);
        let mut detail = map::detail_as(
            &view,
            &members,
            &c.people,
            &c.counts,
            &self.saved.fid,
            &personas,
        );
        detail.expressions = super::expressions::expressions(&emoji, &stickers);
        detail.integrations = crate::backend::Integrations {
            webhooks: hooks.iter().map(map::webhook).collect(),
            commands: bots
                .iter()
                .flat_map(|b| map::bot_commands(&b.bot, &b.commands))
                .collect(),
        };
        Ok(detail)
    }

    /// The person `fid` as the UI shows them, with the name their server gives.
    pub async fn user_named(&self, fid: &str) -> User {
        self.learn_names(vec![fid.to_owned()]).await;
        lock(&self.cache).people.user(fid)
    }

    pub async fn dm_from(&self, channel: &sdk::Channel) -> Result<DmChannel> {
        let mut channel = channel.clone();
        map::keep_people(
            lock(&self.cache).dms.iter().find(|d| d.id == channel.id),
            &mut channel,
        );
        let channel = &channel;
        self.learn_names(channel.recipients.clone().unwrap_or_default())
            .await;
        let personas = self.dm_personas(channel).await;
        let mut c = lock(&self.cache);
        match c.dms.iter_mut().find(|d| d.id == channel.id) {
            Some(known) => known.clone_from(channel),
            None => c.dms.push(channel.clone()),
        }
        Ok(map::dm_as(
            channel,
            &self.saved.fid,
            &c.people,
            &c.counts,
            &personas,
        ))
    }

    pub async fn dms(&self) -> Result<Vec<DmChannel>> {
        let mut list = call(self.client.all_dms().await)?;
        {
            let c = lock(&self.cache);
            for d in &mut list {
                map::keep_people(c.dms.iter().find(|k| k.id == d.id), d);
            }
        }
        self.learn_names(
            list.iter()
                .flat_map(|d| d.recipients.clone().unwrap_or_default())
                .collect(),
        )
        .await;
        let mut personas = Vec::with_capacity(list.len());
        for d in &list {
            personas.push(self.dm_personas(d).await);
        }
        let mut c = lock(&self.cache);
        c.dms.clone_from(&list);
        let mut out: Vec<DmChannel> = list
            .iter()
            .zip(&personas)
            .map(|(d, p)| map::dm_as(d, &self.saved.fid, &c.people, &c.counts, p))
            .collect();
        out.sort_by_key(|d| std::cmp::Reverse(d.last_activity));
        Ok(out)
    }

    pub fn cleared(&self, channel: &str) {
        lock(&self.cache).counts.remove(channel);
    }

    /// The category new channels go into when none is chosen: the one of the first text channel.
    pub async fn default_category(&self, community: &str) -> Option<String> {
        let view = match self.view(community) {
            Some(v) => v,
            None => self.client.get_community(community).await.ok()?,
        };
        view.channels
            .iter()
            .find(|c| matches!(c.kind.as_str(), "text" | "announcement"))
            .and_then(|c| c.parent_id.clone())
    }

    pub fn invite_link(&self, community: &str, code: &str) -> String {
        let host = self
            .view(community)
            .map(|v| v.community.host)
            .filter(|h| !h.is_empty() && *h != self.domain);
        let base = match host {
            None => self.saved.server.clone(),
            Some(h) => lock(&self.cache)
                .urls
                .get(&h)
                .cloned()
                .unwrap_or_else(|| format!("https://{h}")),
        };
        format!("{}/invite/{code}", base.trim_end_matches('/'))
    }

    /// Remembers how to reach another server.
    fn learn_server(&self, domain: &str, server_url: String) {
        self.client.set_host_url(domain, &server_url);
        if let Some(r) = &self.resolver {
            r.set_server(domain, &server_url);
        }
        lock(&self.cache).urls.insert(domain.to_owned(), server_url);
    }

    /// Uses a personal invite: the host counts it, then the DM with the inviter is started.
    pub async fn accept_dm(&self, target: InviteTarget) -> Result<DmChannel> {
        let channel = match target {
            InviteTarget::Home { code } => {
                call(self.client.accept_dm_invite_on(&self.domain, &code).await)?
            }
            InviteTarget::Foreign {
                domain,
                server_url,
                code,
            } => {
                self.learn_server(&domain, server_url);
                call(self.client.accept_dm_invite_on(&domain, &code).await)?
            }
        };
        self.resync_soon(None);
        self.dm_from(&channel).await
    }

    pub async fn accept(&self, target: InviteTarget, persona: Option<&str>) -> Result<Community> {
        let signer = match persona {
            Some(p) => Some(self.persona_signer(p).await?),
            None => None,
        };
        let sign: Option<harmony_client::chat::PersonaSigner<'_>> = signer.as_ref().map(|f| f as _);
        let joined = match target {
            InviteTarget::Home { code } => {
                let joined = call(self.client.accept_invite_as(None, &code, sign).await)?;
                if let Ok(view) = self.client.get_community(&joined.community.id).await {
                    self.remember_view(view);
                }
                joined
            }
            InviteTarget::Foreign {
                domain,
                server_url,
                code,
            } => {
                self.learn_server(&domain, server_url);
                let joined = call(
                    self.client
                        .accept_invite_as(Some(&domain), &code, sign)
                        .await,
                )?;
                if let Ok(view) = self.client.get_community(&joined.community.id).await {
                    self.remember_view(view);
                }
                joined
            }
        };
        let host = &joined.community.host;
        self.resync_soon((!host.is_empty() && *host != self.domain).then(|| host.clone()));
        Ok(map::community(&joined.community))
    }

    /// Reaches the other servers that the space list names; the client library reports those
    /// that do not answer and keeps trying them. Repeated until the home server says which
    /// they are: without that, none of them is contacted.
    async fn restore_foreign(&self) {
        let events = until_it_works(std::time::Duration::from_secs(1), || async {
            self.client.list_communities().await.ok()?;
            self.load_foreign(None).await.ok()
        })
        .await;
        for event in events {
            self.emit(event);
        }
        self.emit(Event::CommunitiesChanged);
    }

    // ---- messages -----------------------------------------------------------------------

    async fn reply_ref(&self, channel: &str, id: &str) -> ReplyRef {
        let known = lock(&self.cache).snippets.get(id).cloned();
        let (author, snippet, webhook) = match known {
            Some(k) => k,
            None => match self.client.get_message(channel, id).await {
                Ok(m) => {
                    self.remember(&m);
                    lock(&self.cache)
                        .snippets
                        .get(id)
                        .cloned()
                        .unwrap_or_default()
                }
                Err(_) => (
                    String::new(),
                    "Original message not available".to_owned(),
                    false,
                ),
            },
        };
        ReplyRef {
            id: MessageId::new(id),
            author: UserId::new(author),
            snippet,
            webhook,
        }
    }

    fn remember(&self, m: &sdk::Message) {
        let mut c = lock(&self.cache);
        c.snippets.insert(
            m.id.clone(),
            (
                m.author.clone(),
                crate::state::snippet(m.text().unwrap_or("")),
                matches!(&m.content, sdk::MessageContent::Ready(b) if b.webhook.is_some()),
            ),
        );
        for r in &m.reactions {
            if let Some(e) = &r.emoji {
                c.emoji.insert((m.id.clone(), r.tag.clone()), e.clone());
            }
        }
        if let sdk::MessageContent::Ready(b) = &m.content {
            for a in &b.attachments {
                c.attachments
                    .insert(a.id.clone(), (m.channel_id.clone(), a.clone()));
            }
        }
        let key = (m.channel_id.clone(), m.id.clone());
        c.pending.retain(|p| *p != key);
        if matches!(m.content, sdk::MessageContent::Pending(_)) {
            c.pending.push(key);
        }
    }

    pub async fn ui_message(&self, m: &sdk::Message) -> Message {
        self.remember(m);
        let reply = match map::reply_id(m) {
            Some(id) => Some(self.reply_ref(&m.channel_id, &id).await),
            None => None,
        };
        map::message(m, &self.saved.fid, reply)
    }

    /// Tries again to read the messages shown as unreadable.
    async fn recheck_pending(&self) -> Vec<Event> {
        let waiting = std::mem::take(&mut lock(&self.cache).pending);
        let mut out = Vec::new();
        for (channel, id) in waiting {
            match self.client.get_message(&channel, &id).await {
                Ok(m) if matches!(m.content, sdk::MessageContent::Ready(_)) => {
                    out.push(Event::MessageReplaced(self.ui_message(&m).await));
                }
                Ok(_) => lock(&self.cache).pending.push((channel, id)),
                Err(_) => {}
            }
        }
        out
    }

    // ---- events ---------------------------------------------------------------------------

    fn community_of(&self, channel_or_community: Option<&str>) -> Vec<Event> {
        channel_or_community
            .map(|c| vec![Event::CommunityChanged(CommunityId::new(c))])
            .unwrap_or_default()
    }

    async fn closed(&self, reason: &str) -> Vec<Event> {
        // A closed connection is the end of the session only if the server says so. The profile
        // stays until it said so again ([`Self::settle_end`], after the event).
        let said = ask_end(&self.profile, &self.saved).await;
        if matches!(said, EndVerdict::Ended | EndVerdict::EndedForGood) {
            vec![Event::SessionEnded(
                "Your session has ended. Sign in again.".to_owned(),
            )]
        } else {
            vec![Event::Notice(format!("A connection was closed: {reason}"))]
        }
    }

    #[allow(clippy::too_many_lines)]
    /// For a message of this account: the copy that waited for it goes.
    pub(super) fn echo_of(&self, m: &sdk::Message) -> Option<Event> {
        (m.client_ref())
            .filter(|_| m.author == self.saved.fid)
            .map(|name| Event::MessageEcho {
                channel: ChannelId::new(&m.channel_id),
                client_id: MessageId::new(format!("{LOCAL_ID}{name}")),
            })
    }

    pub(super) async fn translate(&self, event: sdk::Event) -> Vec<Event> {
        use sdk::Event as E;
        let me = self.saved.fid.as_str();
        match event {
            E::Connected {
                host,
                home,
                resumed,
            } => {
                let was_offline = lock(&self.offline).remove(&host);
                let mut out = vec![];
                if !home && (was_offline || !resumed) {
                    out.push(Event::HostAvailable(host.clone()));
                }
                if resumed {
                    return out;
                }
                if was_offline && home {
                    out.push(Event::Notice("Back online.".to_owned()));
                }
                out.push(Event::Resync((!home).then_some(host)));
                out
            }
            E::Disconnected { host, home, .. } => {
                lock(&self.offline).insert(host.clone());
                if !home {
                    return vec![Event::HostUnavailable(host)];
                }
                vec![Event::Notice("Connection lost. Reconnecting...".to_owned())]
            }
            E::HostUnavailable { host, .. } => vec![Event::HostUnavailable(host)],
            E::HostAvailable { host } => {
                lock(&self.offline).remove(&host);
                // The rest takes requests to it: see `after_host_back`.
                vec![Event::HostAvailable(host)]
            }
            E::Closed { reason } => {
                if let Some(tx) = lock(&self.first).take() {
                    let _ = tx.send(Err(format!("The server refused the session ({reason}).")));
                    return vec![];
                }
                self.closed(&reason).await
            }
            E::NotificationSettingsUpdated(c) => {
                vec![Event::NotificationSettingsUpdated(map::notif_change(&c))]
            }
            E::SignedOut(by) => {
                let by = super::devices::signed_out(by);
                // Another device of the user signed it: no server can make that up.
                self.forget().await;
                if matches!(self.profile.load(), Ok(None)) {
                    (self.profile).note_signed_out(&SignedOutNote::By {
                        name: by.name.clone(),
                        at: by.at,
                    });
                }
                self.told.notify_one();
                vec![Event::SignedOut(by)]
            }
            E::SignOutsPending { sessions } => vec![Event::SignOutsPending(sessions)],
            E::BackupChanged(status) => {
                let none = matches!(self.client.takes_revocations().await, Ok(false));
                vec![Event::BackupChanged(super::devices::backup_info(
                    status, none,
                ))]
            }
            E::ApprovalNeeded => vec![Event::ApprovalChanged(crate::backend::Approval::Waiting)],
            E::NewSignIn(s) => vec![Event::NewSignIn(super::map::sign_in(s))],
            E::VerificationCode { session_id, code } if session_id == self.saved.session_id => {
                vec![Event::OwnVerificationCode(code)]
            }
            E::DeviceApproved { session_id } => {
                let mut out = Vec::new();
                if session_id == self.saved.session_id {
                    out.push(Event::ApprovalChanged(crate::backend::Approval::Approved));
                }
                out.push(Event::SignInApproved(session_id));
                out
            }
            E::DevicesReset { fid } if fid == me => {
                // Another device of this account started fresh: this one may wait again.
                match self.client.approval_status().await {
                    Ok(status) => vec![Event::ApprovalChanged(super::map::approval(status))],
                    Err(_) => vec![],
                }
            }
            // Nothing is sent in the group meanwhile; the library goes on by itself.
            E::DeviceRefused {
                fid,
                reason,
                call,
                channel_ids,
                ..
            } => vec![Event::Refused {
                channels: channel_ids.into_iter().map(ChannelId::new).collect(),
                text: super::map::refused_text(&fid, fid == me, reason, call.is_some()),
            }],
            E::ParticipantsChanged { channel_id } => {
                vec![Event::PeopleChanged(ChannelId::new(channel_id))]
            }
            E::DevicesReset { fid } => vec![Event::Notice(format!(
                "{fid} started fresh on a new device. If that is unexpected, ask them another way."
            ))],
            // A foreign session carries the home session id, so only `is_home` tells them apart.
            E::Ready(ready) if !ready.is_home => {
                // The state of another server this device is connected to (as a foreign
                // actor): its communities join the list, the account's own state stays.
                let mut out = self.replace_presences(&ready);
                for view in ready.communities.iter().cloned() {
                    out.push(Event::CommunityChanged(CommunityId::new(
                        &view.community.id,
                    )));
                    self.remember_view(view);
                }
                if !ready.dms.is_empty() {
                    out.push(Event::DmsChanged);
                }
                out
            }
            E::Ready(ready) => {
                let presences = self.replace_presences(&ready);
                let first = self.apply_ready(&ready);
                self.learn_names(vec![me.to_owned()]).await;
                if first {
                    if let Some(tx) = lock(&self.first).take() {
                        let _ = tx.send(Ok(()));
                    }
                    return vec![];
                }
                let mut out = presences;
                out.extend(
                    ready
                        .communities
                        .iter()
                        .map(|v| Event::CommunityChanged(CommunityId::new(&v.community.id))),
                );
                out.push(Event::DmsChanged);
                out
            }
            E::SpacesUpdated(items) => {
                if self.saving.load(Ordering::Acquire) > 0 {
                    return vec![];
                }
                // A change arrives as several updates in a row (the folder, then each community
                // in it): show the arrangement once they stop.
                let generation = self.rail_gen.fetch_add(1, Ordering::AcqRel) + 1;
                let (gen_now, ui) = (Arc::clone(&self.rail_gen), self.ui.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    if gen_now.load(Ordering::Acquire) == generation {
                        let _ = ui.send(Event::PinnedChannelsChanged(super::rail::pins(&items)));
                        let _ = ui.send(Event::RailChanged(super::rail::layout(&items)));
                        // A community may have been listed or taken off.
                        let _ = ui.send(Event::CommunitiesChanged);
                    }
                });
                vec![]
            }
            E::ProfileUpdated(p) => self.profile_changed(p),
            E::CommunityCreated(view) => {
                let id = view.community.id.clone();
                self.remember_view(view);
                vec![Event::CommunityChanged(CommunityId::new(id))]
            }
            E::CommunityUpdated(c) => {
                let id = c.id.clone();
                {
                    let mut guard = lock(&self.cache);
                    let cache = &mut *guard;
                    for v in cache.home.iter_mut().chain(cache.foreign.iter_mut()) {
                        if v.community.id == c.id {
                            v.community = c.clone();
                        }
                    }
                }
                vec![Event::CommunityChanged(CommunityId::new(id))]
            }
            E::CommunityRemoved {
                community_id,
                reason,
            } => {
                let name = self.view(&community_id).map(|v| v.community.name);
                let mut cache = lock(&self.cache);
                cache.home.retain(|v| v.community.id != community_id);
                cache.foreign.retain(|v| v.community.id != community_id);
                drop(cache);
                if reason == "deleted" {
                    return vec![Event::CommunityDeleted {
                        community: CommunityId::new(&community_id),
                        name: name.unwrap_or_else(|| "A community".into()),
                    }];
                }
                vec![Event::CommunityRemoved {
                    community: CommunityId::new(&community_id),
                    reason,
                }]
            }
            E::ChannelCreated(c) | E::ChannelUpdated(c) => {
                self.community_of(c.community_id.as_deref())
            }
            E::MemberUpdated(sdk::Member {
                community_id, fid, ..
            }) => {
                // The name may have changed: ask for it again when the list is loaded.
                lock(&self.cache).people.names.remove(&fid);
                self.community_of(Some(&community_id))
            }
            E::ChannelDeleted { community_id, .. }
            | E::RoleCreated(sdk::Role { community_id, .. })
            | E::RoleUpdated(sdk::Role { community_id, .. })
            | E::RoleDeleted { community_id, .. }
            | E::MemberJoined(sdk::Member { community_id, .. })
            | E::MemberRemoved { community_id, .. }
            | E::EmojiCreated(sdk::CustomEmoji { community_id, .. })
            | E::EmojiUpdated(sdk::CustomEmoji { community_id, .. })
            | E::EmojiDeleted { community_id, .. }
            | E::StickerCreated(sdk::Sticker { community_id, .. })
            | E::StickerUpdated(sdk::Sticker { community_id, .. })
            | E::StickerDeleted { community_id, .. } => self.community_of(Some(&community_id)),
            E::WebhookUpdated(hook) => vec![Event::WebhookUpdated(map::webhook(&hook))],
            E::WebhookDeleted { community_id, id } => vec![Event::WebhookDeleted {
                community: CommunityId::new(community_id),
                id,
            }],
            E::CommandsUpdated {
                community_id,
                bot,
                commands,
            } => vec![Event::CommandsUpdated {
                community: CommunityId::new(community_id),
                commands: map::bot_commands(&bot, &commands),
                bot: UserId::new(bot),
            }],
            E::DmCreated(_) | E::DmUpdated(_) | E::DmRemoved { .. } => vec![Event::DmsChanged],
            E::DmRequest(_) => vec![Event::DmRequestsChanged],
            E::ContinuityChanged { host, state } => vec![Event::HostStatus {
                host,
                mode: match state.profile() {
                    None => HostMode::Normal,
                    Some(harmony_core::gateway::ContinuityProfile::Restricted) => {
                        HostMode::Restricted
                    }
                    Some(harmony_core::gateway::ContinuityProfile::Availability) => {
                        HostMode::Availability
                    }
                    Some(harmony_core::gateway::ContinuityProfile::Baseline) => HostMode::Baseline,
                },
            }],
            // The host resolved a message it had accepted as degraded: show it as it is now.
            E::MessageVerified {
                channel_id,
                message_id,
                ..
            } => match self.client.get_message(&channel_id, &message_id).await {
                Ok(m) => vec![Event::MessageReplaced(self.ui_message(&m).await)],
                Err(_) => vec![],
            },
            E::MessageCreated(m) => {
                self.flag_incoming(&m).await;
                // It may come before the answer to the sending, or instead of it.
                let echo = self.echo_of(&m);
                let new = Event::MessageNew(self.ui_message(&m).await);
                echo.into_iter().chain([new]).collect()
            }
            E::ThreadCreated(t) | E::ThreadUpdated(t) => {
                vec![Event::ThreadChanged(map::thread(&t))]
            }
            E::ThreadDeleted {
                channel_id,
                thread_id,
                ..
            } => vec![Event::ThreadRemoved {
                channel: ChannelId::new(channel_id),
                thread: crate::backend::ThreadId::new(thread_id),
            }],
            E::ReadStateUpdated(r) => {
                let newest = self.note_read(&r);
                vec![Event::ReadElsewhere {
                    channel: ChannelId::new(r.channel_id),
                    up_to: r.last_read_id.map(MessageId::new),
                    mentions: u32::try_from(r.mention_count).unwrap_or(u32::MAX),
                    newest: newest.map(MessageId::new),
                }]
            }
            E::ThreadReadStateUpdated(r) => vec![Event::ThreadRead {
                channel: ChannelId::new(r.channel_id),
                thread: crate::backend::ThreadId::new(r.thread_id),
                last_read: r.last_read_id.map(MessageId::new),
                mention_count: r.mention_count,
            }],
            E::PinAdded(sdk::PinRef { channel_id, .. }) | E::PinRemoved { channel_id, .. } => {
                vec![Event::PinsChanged(ChannelId::new(channel_id))]
            }
            E::ContentRulesChanged { channel_id } => {
                lock(&self.cache).rules.remove(&channel_id);
                vec![]
            }
            E::ReportCreated(r) | E::ReportUpdated(r) => r
                .community_id
                .map(|c| Event::ReportsChanged(CommunityId::new(c)))
                .into_iter()
                .collect(),
            E::MessageDecrypted(m) => vec![Event::MessageReplaced(self.ui_message(&m).await)],
            E::MessageUpdated {
                channel_id,
                message_id,
                author,
                edit,
            } => edit
                .map(|body| Event::MessageEdited {
                    channel: ChannelId::new(channel_id),
                    id: MessageId::new(message_id),
                    author: UserId::new(author),
                    content: body.text,
                    pictures: body.expressions,
                    device: map::device_mark(body.verification),
                })
                .into_iter()
                .collect(),
            E::SenderChecked {
                channel_id,
                message_id,
                verification,
            } => vec![Event::MessageChecked {
                channel: ChannelId::new(channel_id),
                id: MessageId::new(message_id),
                device: map::device_mark(verification),
            }],
            E::MessageDeleted { channel_id, id } => vec![Event::MessageDeleted {
                channel: ChannelId::new(channel_id),
                id: MessageId::new(id),
            }],
            E::ReactionAdded {
                channel_id,
                message_id,
                tag,
                emoji,
                pictures,
                fid,
                ..
            } => {
                let mut cache = lock(&self.cache);
                let key = (message_id.clone(), tag.clone());
                let emoji = emoji.or_else(|| cache.emoji.get(&key).cloned());
                let Some(emoji) = emoji else { return vec![] };
                cache.emoji.insert(key, emoji.clone());
                vec![Event::Reaction {
                    channel: ChannelId::new(channel_id),
                    id: MessageId::new(message_id),
                    emoji,
                    tag: Some(tag),
                    pictures,
                    user: UserId::new(fid),
                    added: true,
                }]
            }
            E::ReactionRemoved {
                channel_id,
                message_id,
                tag,
                fid,
                ..
            } => {
                let emoji = lock(&self.cache)
                    .emoji
                    .get(&(message_id.clone(), tag.clone()))
                    .cloned();
                emoji
                    .map(|emoji| Event::Reaction {
                        channel: ChannelId::new(channel_id),
                        id: MessageId::new(message_id),
                        emoji,
                        tag: Some(tag),
                        pictures: vec![],
                        user: UserId::new(fid),
                        added: false,
                    })
                    .into_iter()
                    .collect()
            }
            E::Typing {
                channel_id, fid, ..
            } if fid != me => vec![Event::Typing {
                channel: ChannelId::new(channel_id),
                user: UserId::new(fid),
            }],
            E::ThreadReadReceipt {
                thread_id,
                fid,
                last_read_id,
                ..
            } if fid != me => vec![Event::ThreadReadReceipt {
                thread: crate::backend::ThreadId::new(thread_id),
                user: UserId::new(fid),
                up_to: last_read_id.map(MessageId::new),
            }],
            E::ReadReceipt {
                channel_id,
                fid,
                last_read_id,
                read_at,
            } if fid != me => vec![Event::ReadReceipt {
                channel: ChannelId::new(channel_id),
                user: UserId::new(fid),
                up_to: last_read_id.map(MessageId::new),
                at: read_at.and_then(|t| i64::try_from(t).ok()),
            }],
            E::Presence(p) => {
                let presence = map::presence_from(&p.status);
                let status =
                    map::status_from(p.custom_status.as_ref(), p.activity.as_ref(), Some(&p.host));
                let own = p.fid == self.saved.fid;
                // `offline` about this account, which did not choose it, is the news of its
                // own break.
                if own && presence == Presence::Offline && self.chosen_status() != "invisible" {
                    return Vec::new();
                }
                {
                    let mut c = lock(&self.cache);
                    c.people.presence.insert(p.fid.clone(), presence);
                    // Our own status comes from `StatusUpdated`: presence leaves it out while
                    // we are invisible.
                    if !own {
                        c.people.statuses.insert(p.fid.clone(), status.clone());
                    }
                }
                let mut events = vec![Event::PresenceChanged {
                    user: UserId::new(p.fid.clone()),
                    presence,
                }];
                if !own {
                    events.push(Event::StatusChanged {
                        user: UserId::new(p.fid),
                        status,
                    });
                }
                events
            }
            E::StatusUpdated(s) => {
                let status = map::status_from(s.custom.as_ref(), s.activity.as_ref(), None);
                lock(&self.cache)
                    .people
                    .statuses
                    .insert(self.saved.fid.clone(), status.clone());
                vec![Event::StatusChanged {
                    user: UserId::new(self.saved.fid.clone()),
                    status,
                }]
            }
            E::KeysUpdated => self.recheck_pending().await,
            E::DeviceRemoved { session_id } if session_id == self.saved.session_id => {
                vec![Event::SessionEnded(
                    "This device was signed out from another session.".to_owned(),
                )]
            }
            E::CommandError {
                command, message, ..
            } => vec![Event::Notice(format!("{command}: {message}"))],
            E::Voice { event, .. } => {
                if let Some(call) = super::voice::call_event(&event, || self.client.voice_calls()) {
                    self.call_event(&call);
                }
                if let Some(gone) = super::voice::left_room(&event) {
                    let left = &mut lock(&self.cache).left;
                    left.push(gone);
                    // A few is enough: the app looks at each change.
                    if left.len() > 16 {
                        left.remove(0);
                    }
                }
                vec![Event::VoiceChanged]
            }
            _ => vec![],
        }
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn pump(live: Arc<Live>, mut events: ChatEvents) {
    // Ends with the pump, also when the pump is aborted (a sign-out): the task holds the `Live`.
    let _restore = AbortOnDrop(tokio::spawn({
        let live = Arc::clone(&live);
        async move {
            // Wait for the account's state before reaching for other servers.
            while !lock(&live.cache).ready {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            live.restore_foreign().await;
        }
    }));
    // Loads that may hang are not awaited here, where live messages of all servers pass. Like
    // `_restore`, they end with the pump.
    let mut loads = tokio::task::JoinSet::new();
    while let Some(event) = events.next_event().await {
        let back = match &event {
            sdk::Event::HostAvailable { host } => Some(host.clone()),
            _ => None,
        };
        // Who is in a channel's encryption group may be somebody else now.
        let readers = matches!(
            event,
            sdk::Event::KeysUpdated | sdk::Event::GroupLeft { .. } | sdk::Event::ChannelUpdated(_)
        );
        for out in live.translate(event).await {
            live.emit(out);
        }
        if readers {
            live.emit(Event::ReadersChanged);
        }
        if let Some(host) = back {
            let live = Arc::clone(&live);
            loads.spawn(async move { live.after_host_back(host).await });
        }
        while loads.try_join_next().is_some() {}
    }
    if let Some(tx) = lock(&live.first).take() {
        let _ = tx.send(Err(
            "The connection closed before the server answered.".to_owned()
        ));
    }
}

/// Runs `attempt` until it gives a result, with a pause that doubles from `first` up to a
/// minute.
async fn until_it_works<T, F: Future<Output = Option<T>>>(
    first: std::time::Duration,
    mut attempt: impl FnMut() -> F,
) -> T {
    let mut pause = first;
    loop {
        if let Some(done) = attempt().await {
            return done;
        }
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(std::time::Duration::from_secs(60));
    }
}

/// Deletes the profile of the session that ended, unless a newer sign-in has taken its place
/// by the time `trace` (what is kept to ask who ended it) is there.
pub(super) async fn forget_profile(
    profile: &Profile,
    session_id: &str,
    trace: impl Future<Output = Option<Box<sdk::SignedOutTrace>>>,
) {
    let note = trace.await.map(|trace| SignedOutNote::Ask {
        trace,
        since: crate::backend::now_ms(),
    });
    // The profile checks and deletes in one step: a sign-in saved meanwhile must survive.
    if let Err(e) = profile.forget(Some(session_id), note) {
        eprintln!("harmony-desktop: warning: {e}");
    }
}

#[cfg(test)]
mod repeat_tests {
    use std::time::Duration;

    use super::until_it_works;

    #[tokio::test]
    async fn it_is_repeated_until_it_works() {
        let mut tries = 0;
        let out = until_it_works(Duration::from_millis(1), || {
            tries += 1;
            let n = tries;
            async move { (n == 4).then_some(n) }
        })
        .await;
        assert_eq!(out, 4);
    }
}

/// How long after a failure the storing of a renewed certificate is tried again.
const CERT_AGAIN: std::time::Duration = std::time::Duration::from_secs(60);

/// Stores a renewed certificate in the profile.
/// The profile's lock is given up on before its holder may be done with the keychain, so a
/// failure is tried again, on a thread of its own.
fn store_cert(profile: Profile, session_id: String, cert_pem: String, again: std::time::Duration) {
    std::thread::spawn(move || {
        for _ in 0..10 {
            match profile.renew_cert(&session_id, cert_pem.clone()) {
                Ok(()) => return,
                Err(e) => eprintln!("harmony-desktop: cannot store the renewed certificate: {e}"),
            }
            std::thread::sleep(again);
        }
    });
}

#[cfg(test)]
mod store_cert_tests {
    use super::*;

    /// The profile may be busy for longer than it is waited for.
    #[test]
    fn a_renewed_certificate_is_stored_once_the_profile_is_free() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::new(root.path(), "alice");
        let saved = SavedSession {
            server: "https://localhost".into(),
            fid: "ada@localhost".into(),
            session_id: "s1".into(),
            hsat: "hsat".into(),
            key_pem: "k".into(),
            cert_pem: "old".into(),
        };
        profile.save(&saved).unwrap();
        let lock = profile.exclusive().unwrap();
        let limit = std::time::Duration::from_millis(50);
        store_cert(profile.clone(), "s1".into(), "new".into(), limit);
        // Longer than the lock is waited for.
        std::thread::sleep(std::time::Duration::from_secs(11));
        drop(lock);
        let since = std::time::Instant::now();
        while profile.load().unwrap().unwrap().cert_pem != "new" {
            assert!(since.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}
