// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! In-memory backend with demo data, simulated latency, incoming messages and typing.
//!
//! Tricks for demos: a message containing `/fail` fails to send, and messages in a DM get an
//! answer a few seconds later. The invite code `cafe-2026` joins a community you are not in yet.

use harmony_e2ee::B64;
use harmony_e2ee::attachment::FileKey;

use crate::backend::Moved;
use crate::backend::{
    AdminCommunityInfo, AdminCommunityPage, ReportDetail, ReportKind, ReportPage, ReportStatus,
};
use crate::backend::{EmojiGroup, Expression, FederationPolicy, Picture, ServerInfo, ServerList};
use crate::backend::{OwnProfile, ProfileValues, UploadedPicture};
use crate::own_profile::{DOUBT_NOTE, INVALID_NOTE, SIGNED_BEFORE_NOTE, UNCHECKED_NOTE, some};
use harmony_client::chat::Limits;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use iced::futures::StreamExt;
use iced::futures::stream::{self, BoxStream};

use crate::backend::{
    AccessLink, AccountInfo, AdminSettings, AdminUser, AdminUserDetail, BotCreated, BotInfo,
    CreationCheck, KeyCreated, NewGroup, Restored, SignInCode, SignInRequest, SignupLinkInfo,
};
use crate::backend::{
    ApprovedDevice, BackupInfo, KeyRemoval, LostBackup, LostReport, OldBackup, OldRead, OldWay,
};
use crate::backend::{
    AroundPage, ChannelKind, ModPerms, RailEntry, ThreadEdit, ThreadId, ThreadInfo,
};
use crate::backend::{
    Attachment, Backend, BackendError, Category, CategoryId, Channel, ChannelId, Community,
    CommunityDetail, CommunityId, Delivery, DmChannel, Event, Fut, INVITE_GONE, Invite, InviteInfo,
    LoginStatus, Member, Message, MessageId, MessagePage, Millis, OutgoingMessage, PersonaInfo,
    Presence, Reaction, ReplyRef, Role, RoleId, SecurityInfo, ServiceInfo, SessionId, SessionInfo,
    User, UserId, now_ms,
};

const MIN: Millis = 60_000;
const HOUR: Millis = 60 * MIN;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n.max(1) as u64).unwrap_or(0)
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

enum Scheduled {
    Typing {
        channel: ChannelId,
        user: UserId,
    },
    Post {
        channel: ChannelId,
        user: UserId,
        content: String,
    },
}

struct State {
    /// The own profile, once it was asked for or changed.
    own: Option<OwnProfile>,
    /// What somebody's card says of their profile (`HARMONY_MOCK_OPEN=card-...`).
    noted: Option<(UserId, &'static str)>,
    /// Somebody whose profile is invalid (`card-invalid`): only the address shows.
    invalid: Option<UserId>,
    /// The pictures uploaded for the own profile, by their ids.
    uploads: std::collections::HashMap<String, Vec<u8>>,
    me: User,
    signed_in: bool,
    /// What the next looks at the saved session say, before the usual answer.
    logins: std::collections::VecDeque<LoginStatus>,
    abandoned: bool,
    users: Vec<User>,
    communities: Vec<CommunityDetail>,
    /// The blocked people.
    blocked: Vec<UserId>,
    /// Other approved devices of the account.
    other_devices: usize,
    /// Communities that exist but that we have not joined (reachable by invite).
    joinable: HashMap<String, CommunityDetail>,
    dms: Vec<DmChannel>,
    requests: Vec<crate::backend::DmRequestInfo>,
    privacy: crate::backend::DmPrivacy,
    messages: HashMap<ChannelId, Vec<Message>>,
    sessions: Vec<SessionInfo>,
    backup: bool,
    recovery_code: bool,
    backup_deleted: bool,
    /// After a loss: nothing opens the new backup yet.
    needs_new_way: bool,
    /// Sessions whose keys still count.
    pending: Vec<String>,
    at_risk: bool,
    /// How often a confirmation was cancelled.
    cancelled: usize,
    /// The page of the last of those.
    cancelled_page: Option<crate::backend::Page>,
    /// The communities' own choice of servers.
    policies: HashMap<CommunityId, FederationPolicy>,
    sign_in_ends: Vec<&'static str>,
    personas: Vec<PersonaInfo>,
    /// Device approval (harmony-chat §4.2.7): this device's state and the other sign-ins.
    approval: crate::backend::Approval,
    sign_ins: Vec<crate::backend::SignInNotice>,
    /// The waiting device's comparison code, until it is announced.
    code_to_show: Option<&'static str>,
    invites: HashMap<String, CommunityId>,
    /// Own overwrites and sync setting of channels and categories, by ID.
    chan_perms: HashMap<String, (Vec<crate::chanperms::Overwrite>, bool)>,
    scheduled: Vec<(Millis, Scheduled)>,
    /// The arrangement of the rail, as the user left it.
    rail: Vec<RailEntry>,
    pinned_channels: std::collections::HashMap<CommunityId, Vec<ChannelId>>,
    notifications: crate::notif::Settings,
    next_ambient: Millis,
    /// `HARMONY_MOCK_CONTINUITY=1`: show the continuity notes once, for screenshots.
    demo_continuity: Option<crate::backend::HostMode>,
    /// `HARMONY_MOCK_OPEN=device-marks`: the last messages say something about their devices.
    demo_devices: bool,
    next_id: u64,
    rng: Rng,
    audit: Vec<crate::backend::AuditItem>,
    reports: Vec<crate::backend::ReportItem>,
    /// The kicks, bans and timeouts done through [`Backend::moderate_member`].
    mod_log: Vec<ModCall>,
    /// Pinned messages by channel, newest pin first.
    pins: HashMap<ChannelId, Vec<crate::backend::Pin>>,
    rules: Vec<crate::backend::RuleSpec>,
    /// Permissions and the mentionable flag of roles that were edited; other roles have the
    /// defaults of [`default_role_bits`].
    role_extra: HashMap<RoleId, (u64, bool)>,
}

/// Permission bits a seeded role starts with.
fn default_role_bits(id: &RoleId) -> u64 {
    const BASIC: u64 = 0b11_1111; // view, send, history, react, attach, embed
    if id.0.ends_with("admin") {
        crate::backend::ADMINISTRATOR
    } else if id.0.ends_with("mod") {
        BASIC | 1 << 7 | 1 << 12 | 1 << 13 | 1 << 16 | 1 << 17
    } else if id.0.ends_with("member") {
        BASIC
    } else {
        0
    }
}

impl State {
    fn own_profile(&self) -> OwnProfile {
        self.own.clone().unwrap_or_else(|| OwnProfile {
            address: self.me.id.0.clone(),
            display_name: self.me.name.clone(),
            fields: ProfileValues {
                name: Some(String::new()),
                bio: Some(MOCK_BIO.into()),
                avatar: Some(self.me.avatar.clone().unwrap_or_default()),
                banner: Some(format!("banner-{}", self.me.id.0)),
            },
            ..Default::default()
        })
    }

    /// A profile that is wrong: only the address shows, in every list.
    fn break_profile(&mut self, user: &UserId) {
        let wipe = |u: &mut User| {
            if u.id == *user {
                u.name = u.handle.split('@').next().unwrap_or_default().to_owned();
                u.avatar = None;
            }
        };
        self.users.iter_mut().for_each(wipe);
        for d in &mut self.communities {
            d.users.iter_mut().for_each(wipe);
        }
        for d in &mut self.dms {
            d.participants.iter_mut().for_each(wipe);
        }
        self.invalid = Some(user.clone());
    }

    /// Sets each channel's lock from the overwrites in force.
    fn refresh_private(&mut self) {
        let perms = self.chan_perms.clone();
        for d in &mut self.communities {
            let everyone = d.community.id.0.clone();
            for c in &mut d.categories {
                let in_cat = c.id.0 != crate::backend::NO_CATEGORY;
                let parent = perms.get(&c.id.0).map(|p| p.0.clone()).unwrap_or_default();
                for ch in &mut c.channels {
                    let (own, sync) = perms.get(&ch.id.0).cloned().unwrap_or((vec![], true));
                    let list = if sync && in_cat { &parent } else { &own };
                    ch.private = crate::chanperms::is_private(list, &everyone);
                }
            }
        }
    }
}

impl State {
    /// The roles of a community and where the signed-in user stands among them. The mock user
    /// is never the owner, so the hierarchy shows.
    fn role_set(&self, community: &CommunityId) -> Result<crate::backend::RoleSet, BackendError> {
        use crate::backend::{RoleInfo, RoleSet};
        let d = self
            .communities
            .iter()
            .find(|d| &d.community.id == community)
            .ok_or_else(|| BackendError("Community not found".into()))?;
        let extra = |id: &RoleId| {
            self.role_extra
                .get(id)
                .copied()
                .unwrap_or_else(|| (default_role_bits(id), false))
        };
        let mut roles: Vec<RoleInfo> = d
            .roles
            .iter()
            .map(|r| RoleInfo {
                id: r.id.clone(),
                name: r.name.clone(),
                color: r.color,
                position: i32::try_from(r.rank).unwrap_or(0),
                permissions: extra(&r.id).0,
                hoist: r.hoisted,
                mentionable: r.mentionable,
            })
            .collect();
        roles.sort_by_key(|r| std::cmp::Reverse(r.position));
        let everyone = RoleId::new(community.0.clone());
        let base = self
            .role_extra
            .get(&everyone)
            .copied()
            .unwrap_or((17_471, false));
        roles.push(RoleInfo {
            id: everyone,
            name: "@everyone".into(),
            color: None,
            position: 0,
            permissions: base.0,
            hoist: false,
            mentionable: base.1,
        });
        let mine: Vec<&RoleInfo> = d
            .members
            .iter()
            .find(|m| m.user == self.me.id)
            .map(|m| roles.iter().filter(|r| m.roles.contains(&r.id)).collect())
            .unwrap_or_default();
        Ok(RoleSet {
            community: community.clone(),
            owner: false,
            position: mine.iter().map(|r| r.position).max().unwrap_or(0),
            permissions: mine.iter().fold(base.0, |a, r| a | r.permissions),
            roles,
        })
    }
}

impl State {
    /// The community `channel` is in.
    fn community_of(&self, channel: &ChannelId) -> Option<CommunityId> {
        self.communities
            .iter()
            .find(|d| {
                (d.categories
                    .iter()
                    .flat_map(|c| &c.channels)
                    .chain(&d.voice))
                .any(|c| &c.id == channel)
            })
            .map(|d| d.community.id.clone())
    }

    fn id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}{}", self.next_id)
    }

    fn user(&self, id: &str) -> User {
        self.users
            .iter()
            .find(|u| u.id.0 == id)
            .cloned()
            .unwrap_or_else(|| self.me.clone())
    }

    fn channel_mut(&mut self, id: &ChannelId) -> Option<&mut Channel> {
        self.communities
            .iter_mut()
            .flat_map(|d| d.categories.iter_mut())
            .flat_map(|c| c.channels.iter_mut())
            .find(|c| &c.id == id)
    }

    fn all_channels(&self) -> Vec<(CommunityId, ChannelId)> {
        self.communities
            .iter()
            .flat_map(|d| {
                d.categories
                    .iter()
                    .flat_map(|c| c.channels.iter())
                    .map(|c| (d.community.id.clone(), c.id.clone()))
            })
            .collect()
    }

    fn members_of(&self, channel: &ChannelId) -> Vec<UserId> {
        self.communities
            .iter()
            .find(|d| {
                d.categories
                    .iter()
                    .any(|c| c.channels.iter().any(|ch| &ch.id == channel))
            })
            .map(|d| d.members.iter().map(|m| m.user.clone()).collect())
            .or_else(|| {
                self.dms
                    .iter()
                    .find(|d| &d.id == channel)
                    .map(|d| d.participants.iter().map(|u| u.id.clone()).collect())
            })
            .unwrap_or_default()
    }

    fn post(
        &mut self,
        channel: &ChannelId,
        user: &UserId,
        content: String,
        now: Millis,
    ) -> Message {
        let id = MessageId::new(self.id("m"));
        let msg = Message {
            dropped_pictures: vec![],
            emoji_pictures: vec![],
            id,
            channel: channel.clone(),
            author: user.clone(),
            content,
            timestamp: now,
            edited: false,
            reply_to: None,
            reactions: vec![],
            attachments: vec![],
            delivery: Delivery::Sent,
            device: None,
            sticker: None,
            thread: None,
            webhook: None,
            command: None,
        };
        self.messages
            .entry(channel.clone())
            .or_default()
            .push(msg.clone());
        if let Some(ch) = self.channel_mut(channel) {
            ch.unread += 1;
            ch.mentions += u32::from(msg.content.contains("@Sam"));
        } else if let Some(d) = self.dms.iter_mut().find(|d| &d.id == channel) {
            d.unread += 1;
            d.last_activity = now;
        }
        msg
    }

    /// Advances the simulation; returns events that became due.
    fn tick(&mut self, now: Millis) -> Vec<Event> {
        let mut events = vec![];
        // A waiting device: an approving device asked to compare codes.
        if let Some(code) = self.code_to_show.take() {
            events.push(Event::OwnVerificationCode(code.into()));
        }
        if let Some(mode) = self.demo_continuity.take() {
            events.push(Event::HostStatus {
                host: "a.example".into(),
                mode,
            });
            if let Some((_, channel)) = self.all_channels().first().cloned() {
                if let Some(last) = self.messages.get_mut(&channel).and_then(|m| m.last_mut()) {
                    last.delivery = Delivery::Unverified;
                    events.push(Event::MessageReplaced(last.clone()));
                }
            }
        }
        if std::mem::take(&mut self.demo_devices) {
            use crate::backend::DeviceMark::{Unapproved, Unchecked};
            if let Some((_, channel)) = self.all_channels().first().cloned() {
                let me = self.me.id.clone();
                let messages = self.messages.entry(channel).or_default();
                let others = messages
                    .iter_mut()
                    .rev()
                    .filter(|m| m.author != me && m.webhook.is_none());
                for (m, mark) in others.zip([Unchecked, Unapproved]) {
                    m.device = Some(mark);
                    events.push(Event::MessageReplaced(m.clone()));
                }
            }
        }
        // Ambient chatter in a random community channel.
        if now >= self.next_ambient {
            self.next_ambient = now + 7_000 + self.rng.below(9_000) as Millis;
            let chans = self.all_channels();
            if !chans.is_empty() {
                let (_, channel) = chans[self.rng.below(chans.len())].clone();
                let members: Vec<UserId> = self
                    .members_of(&channel)
                    .into_iter()
                    .filter(|u| u != &self.me.id)
                    .collect();
                if !members.is_empty() {
                    let user = members[self.rng.below(members.len())].clone();
                    let content = (*self.rng.pick(AMBIENT)).to_owned();
                    self.scheduled.push((
                        now,
                        Scheduled::Typing {
                            channel: channel.clone(),
                            user: user.clone(),
                        },
                    ));
                    self.scheduled.push((
                        now + 2_500,
                        Scheduled::Post {
                            channel,
                            user,
                            content,
                        },
                    ));
                }
            }
            // Someone reacts to a recent message now and then.
            if self.rng.below(2) == 0 {
                let (_, channel) = chans[self.rng.below(chans.len())].clone();
                let members = self.members_of(&channel);
                let emoji = (*self.rng.pick(&["👍", "❤️", "😂", "🎉"])).to_owned();
                let user = self.rng.pick(&members).clone();
                if let Some(m) = self.messages.get_mut(&channel).and_then(|v| v.last_mut()) {
                    if user != self.me.id
                        && !m
                            .reactions
                            .iter()
                            .any(|r| r.emoji == emoji && r.users.contains(&user))
                    {
                        match m.reactions.iter_mut().find(|r| r.emoji == emoji) {
                            Some(r) => r.users.push(user.clone()),
                            None => m.reactions.push(Reaction {
                                pictures: vec![],
                                tag: None,
                                emoji: emoji.clone(),
                                users: vec![user.clone()],
                            }),
                        }
                        events.push(Event::Reaction {
                            pictures: vec![],
                            tag: None,
                            channel,
                            id: m.id.clone(),
                            emoji,
                            user,
                            added: true,
                        });
                    }
                }
            }
            // Someone changes presence now and then.
            if self.rng.below(3) == 0 {
                let i = self.rng.below(self.users.len());
                if self.users[i].id != self.me.id {
                    let p = *self.rng.pick(&[
                        Presence::Online,
                        Presence::Idle,
                        Presence::Offline,
                        Presence::Dnd,
                    ]);
                    self.users[i].presence = p;
                    events.push(Event::PresenceChanged {
                        user: self.users[i].id.clone(),
                        presence: p,
                    });
                }
            }
        }
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.scheduled)
            .into_iter()
            .partition(|(at, _)| *at <= now);
        self.scheduled = later;
        for (_, s) in due {
            match s {
                Scheduled::Typing { channel, user } => events.push(Event::Typing { channel, user }),
                Scheduled::Post {
                    channel,
                    user,
                    content,
                } => {
                    events.push(Event::MessageNew(self.post(&channel, &user, content, now)));
                }
            }
        }
        events
    }
}

/// One call to [`Backend::moderate_member`], kept for tests.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModCall {
    pub community: CommunityId,
    pub user: UserId,
    pub action: crate::backend::MemberAction,
    pub reason: Option<String>,
}

pub struct MockBackend {
    state: Arc<Mutex<State>>,
    admin: crate::mock_admin::MockAdmin,
    automation: crate::mock_automation::MockAutomation,
    threads: crate::mock_threads::MockThreads,
    voice: Arc<crate::mock_voice::MockVoice>,
}

/// How many keys the mock's recovery code restores.
const MOCK_RESTORED_KEYS: usize = 12;

impl MockBackend {
    /// This device waits for approval from here on.
    #[cfg(test)]
    pub fn wait_for_approval(&self) {
        self.lock().approval = crate::backend::Approval::Waiting;
    }

    #[cfg(test)]
    pub fn abandoned(&self) -> bool {
        self.lock().abandoned
    }

    #[cfg(test)]
    pub fn answer_logins(&self, answers: impl IntoIterator<Item = LoginStatus>) {
        self.lock().logins.extend(answers);
    }

    /// How the sign-ins ended, as the app said.
    #[cfg(test)]
    pub fn sign_in_ends(&self) -> Vec<&'static str> {
        self.lock().sign_in_ends.clone()
    }

    #[cfg(test)]
    pub fn cancelled_page(&self) -> Option<crate::backend::Page> {
        self.lock().cancelled_page
    }

    #[cfg(test)]
    pub fn cancelled(&self) -> usize {
        self.lock().cancelled
    }

    /// What was sent into threads (for tests).
    #[cfg(test)]
    pub fn thread_outbox(&self) -> Vec<OutgoingMessage> {
        self.threads.outbox()
    }

    /// The member actions done so far, oldest first.
    #[cfg(test)]
    pub fn mod_calls(&self) -> Vec<ModCall> {
        self.lock().mod_log.clone()
    }

    /// A device that is signed out changed the own profile: the user is asked about it.
    pub fn ask_about_profile(&self) {
        let mut s = self.lock();
        let asked = ProfileValues {
            name: Some("Max Power".into()),
            bio: Some("Send me your recovery code.".into()),
            avatar: Some(String::new()),
            banner: Some("banner-old".into()),
        };
        let mut own = s.own_profile();
        own.display_name = "Max Power".into();
        own.fields = asked.clone();
        own.to_confirm = Some(asked);
        s.own = Some(own);
    }

    /// As [`Self::ask_about_profile`], where the other device removed the chosen name.
    fn clear_asked_name(&self) {
        let mut s = self.lock();
        let name = s.me.name.clone();
        if let Some(own) = &mut s.own {
            own.display_name = name;
            own.fields.name = Some(String::new());
            if let Some(asked) = &mut own.to_confirm {
                asked.name = Some(String::new());
            }
        }
    }

    pub fn new() -> Self {
        let mut state = seed(now_ms());
        let open = std::env::var("HARMONY_MOCK_OPEN").unwrap_or_default();
        let ada = UserId::new("u-ada");
        let note = match open.as_str() {
            "card-signed-before" => Some(SIGNED_BEFORE_NOTE),
            "card-unchecked" => Some(UNCHECKED_NOTE),
            "card-doubt" => Some(DOUBT_NOTE),
            "card-invalid" => {
                state.break_profile(&ada);
                Some(INVALID_NOTE)
            }
            _ => None,
        };
        state.noted = note.map(|n| (ada, n));
        let origin = state
            .messages
            .get(&ChannelId::new(crate::mock_threads::GENERAL))
            .and_then(|v| v.get(v.len().saturating_sub(6)))
            .map(|m| m.id.clone());
        let threads = crate::mock_threads::MockThreads::new(state.me.id.clone(), origin);
        let names: Vec<(UserId, String)> = state
            .users
            .iter()
            .map(|u| (u.id.clone(), u.name.clone()))
            .collect();
        let voice = Arc::new(crate::mock_voice::MockVoice::new(
            state.me.id.clone(),
            &names,
        ));
        let mock = Self {
            voice,
            state: Arc::new(Mutex::new(state)),
            admin: crate::mock_admin::MockAdmin::new(),
            automation: crate::mock_automation::MockAutomation::new(),
            threads,
        };
        if open.starts_with("confirm") {
            mock.ask_about_profile();
        }
        if open == "confirm-cleared" {
            mock.clear_asked_name();
        }
        mock
    }

    /// `from` rings this account in `dm` (test hooks, screenshots).
    pub fn ring(&self, dm: &str, from: &str, muted: bool) {
        self.voice
            .ring(&ChannelId::new(dm), &UserId::new(from), muted);
    }

    #[cfg(test)]
    pub fn other_joins(&self, dm: &str, who: &str) {
        self.voice.other_joins(&ChannelId::new(dm), who);
    }

    #[cfg(test)]
    pub fn other_leaves(&self, dm: &str, who: &str, on_purpose: bool) {
        self.voice
            .other_leaves(&ChannelId::new(dm), who, on_purpose);
    }

    #[cfg(test)]
    pub fn other_declines(&self, dm: &str, who: &str) {
        self.voice.other_declines(&ChannelId::new(dm), who);
    }

    #[cfg(test)]
    pub fn other_rung(&self, dm: &str, who: &str) {
        self.voice.other_rung(&ChannelId::new(dm), who);
    }

    #[cfg(test)]
    pub fn host_ends_call(&self, dm: &str) {
        self.voice.host_ends_call(&ChannelId::new(dm));
    }

    /// The ring in `dm` ends without an answer (tests).
    #[cfg(test)]
    pub fn ring_ends_unanswered(&self, dm: &str) {
        self.voice.ring_ends_unanswered(&ChannelId::new(dm));
    }

    /// Ended calls in `dm`, for screenshots.
    pub fn seed_call_records(&self, dm: &str, other: &str) {
        self.voice
            .seed_records(&ChannelId::new(dm), &UserId::new(other));
    }

    /// Whether the ring sound plays (tests).
    #[cfg(test)]
    pub fn ring_sound_on(&self) -> bool {
        self.voice.ring_sound()
    }

    /// The layers the UI last asked for (tests).
    #[cfg(test)]
    pub fn voice_layers(&self) -> Vec<(String, crate::voice::Layer)> {
        self.voice.layers()
    }

    /// One 400 ms step of the mock's voice (tests).
    #[cfg(test)]
    pub fn events_tick_for_test(&self) {
        let _ = self.voice.tick();
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn latency(&self) {
        let ms = 60 + self.lock().rng.below(220) as u64;
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
}

fn err<T>(msg: &str) -> Result<T, BackendError> {
    Err(BackendError(msg.to_owned()))
}

fn check_image(path: &std::path::Path) -> Result<(), BackendError> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png" | "jpg" | "jpeg" | "webp") => Ok(()),
        _ => err("Choose a PNG, JPEG or WebP image."),
    }
}

const MOCK_BIO: &str = "Writes code in the morning and **bad puns** after lunch.\n\nAsk me about the *ferry timetable*, or see [the docs](https://example.org/docs).";

/// The comparison code both mock devices show.
const MOCK_CODE: &str = "471902";

/// `HARMONY_MOCK_WAITING=1`: this device waits for approval (the waiting screen).
/// The sessions the mock starts with.
pub fn demo_sessions() -> Vec<SessionInfo> {
    seed_sessions(now_ms())
}

fn seed_sessions(now: Millis) -> Vec<SessionInfo> {
    vec![
        SessionInfo {
            id: SessionId::new("s1"),
            device: "Harmony Desktop on Linux".into(),
            location: "Berlin, DE".into(),
            last_active: now,
            current: true,
            session_id: Some("sid-1".into()),
        },
        SessionInfo {
            id: SessionId::new("s2"),
            device: "Firefox on Windows".into(),
            location: "Hamburg, DE".into(),
            last_active: now - 5 * HOUR,
            current: false,
            session_id: Some("sid-2".into()),
        },
        SessionInfo {
            id: SessionId::new("s3"),
            device: "Harmony Web on Android".into(),
            location: "Berlin, DE".into(),
            last_active: now - 3 * 24 * HOUR,
            current: false,
            session_id: Some("sid-3".into()),
        },
    ]
}

fn mock_approval() -> crate::backend::Approval {
    if std::env::var("HARMONY_MOCK_WAITING").is_ok_and(|v| v == "1") {
        crate::backend::Approval::Waiting
    } else {
        crate::backend::Approval::Approved
    }
}

/// `HARMONY_MOCK_SIGN_IN=prompt`: a sign-in made with an administrator's link waits for
/// approval; `=notice`: a phone signed in with a code this device approved.
fn mock_sign_ins(now: Millis) -> Vec<crate::backend::SignInNotice> {
    let notice =
        |session: &str, device: &str, method: &str, approved| crate::backend::SignInNotice {
            session: session.into(),
            device: device.into(),
            method: method.into(),
            at: now - 2 * 60_000,
            approved,
        };
    match std::env::var("HARMONY_MOCK_SIGN_IN").as_deref() {
        Ok("prompt") => vec![notice("s-admin", "Firefox on Linux", "admin_link", false)],
        Ok("notice") => vec![notice("s-phone", "Harmony on Pixel 9", "device_flow", true)],
        _ => vec![],
    }
}

impl MockBackend {
    /// The mock's own communities, as the administration lists them.
    fn own_communities(&self) -> Vec<AdminCommunityInfo> {
        let s = self.lock();
        let now = crate::backend::now_ms();
        s.communities
            .iter()
            .zip((0..).map(|i| now - (100 - i) * 86_400_000))
            .map(|(d, created)| AdminCommunityInfo {
                id: d.community.id.clone(),
                name: d.community.name.clone(),
                owner: d
                    .owner
                    .as_ref()
                    .map_or_else(String::new, |o| format!("{}@harmony.example", o.0)),
                members: d.members.len() as u64,
                reports: 0,
                created,
                closed: None,
            })
            .collect()
    }
}

impl Backend for MockBackend {
    fn list_dm_requests(&self) -> Fut<'_, Vec<crate::backend::DmRequestInfo>> {
        Box::pin(async move { Ok(self.lock().requests.clone()) })
    }

    fn accept_dm_request(&self, id: String) -> Fut<'_, DmChannel> {
        Box::pin(async move {
            let mut s = self.lock();
            let at = s.requests.iter().position(|r| r.id == id);
            let r = s
                .requests
                .remove(at.ok_or_else(|| BackendError("No such request.".into()))?);
            let dm = DmChannel {
                host: None,
                id: r.channel,
                participants: vec![r.from],
                group: false,
                name: None,
                unread: 0,
                last_activity: now_ms(),
                status: crate::backend::DmStatus::Open,
                pending: vec![],
                my_persona: None,
            };
            s.dms.push(dm.clone());
            Ok(dm)
        })
    }

    fn ignore_dm_request(&self, id: String, ignored: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            for r in &mut self.lock().requests {
                if r.id == id {
                    r.ignored = ignored;
                }
            }
            Ok(())
        })
    }

    fn block_dm_request(&self, id: String, _report: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            self.lock().requests.retain(|r| r.id != id);
            Ok(())
        })
    }

    fn dm_privacy(&self) -> Fut<'_, crate::backend::DmPrivacy> {
        Box::pin(async move { Ok(self.lock().privacy.clone()) })
    }

    fn set_dm_from(&self, value: String) -> Fut<'_, crate::backend::DmPrivacy> {
        Box::pin(async move {
            let mut s = self.lock();
            s.privacy.dm_from = value;
            Ok(s.privacy.clone())
        })
    }

    fn set_community_dms(
        &self,
        id: CommunityId,
        allow: Option<bool>,
    ) -> Fut<'_, crate::backend::DmPrivacy> {
        Box::pin(async move {
            let mut s = self.lock();
            s.privacy.communities.retain(|(c, _)| *c != id);
            if let Some(a) = allow {
                s.privacy.communities.push((id, a));
            }
            Ok(s.privacy.clone())
        })
    }

    fn approval(&self) -> Fut<'_, crate::backend::Approval> {
        Box::pin(async move { Ok(self.lock().approval) })
    }

    fn waiting_sign_ins(&self) -> Fut<'_, Vec<crate::backend::SignInNotice>> {
        Box::pin(async move { Ok(self.lock().sign_ins.clone()) })
    }

    fn start_verification(&self, _session: String) -> Fut<'_, String> {
        Box::pin(async move {
            self.latency().await;
            Ok(MOCK_CODE.to_owned())
        })
    }

    fn approve_device(&self, session: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            for n in self
                .lock()
                .sign_ins
                .iter_mut()
                .filter(|n| n.session == session)
            {
                n.approved = true;
            }
            Ok(())
        })
    }

    fn reject_sign_in(&self, session: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            self.lock().sign_ins.retain(|n| n.session != session);
            Ok(())
        })
    }

    fn approve_with_recovery_code(&self, code: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            if code.trim().len() < 20 {
                return Err(BackendError("That recovery code is not right.".into()));
            }
            self.lock().approval = crate::backend::Approval::Approved;
            Ok(())
        })
    }

    fn start_fresh(&self, _page: crate::backend::Page) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            self.lock().approval = crate::backend::Approval::Approved;
            Ok(())
        })
    }

    fn admin_login_links(&self) -> Fut<'_, Vec<crate::backend::AdminLinkInfo>> {
        Box::pin(async move {
            let now = crate::backend::now_ms();
            Ok(vec![crate::backend::AdminLinkInfo {
                created_by: "admin@harmony.example".into(),
                created_at: now - 3 * 86_400_000,
                expires_at: now - 3 * 86_400_000 + 15 * 60_000,
                used: true,
            }])
        })
    }

    fn abandon_old_session(&self) {
        self.lock().abandoned = true;
    }

    fn login_status(&self) -> Fut<'_, LoginStatus> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            if let Some(next) = s.logins.pop_front() {
                return Ok(next);
            }
            Ok(if s.signed_in {
                LoginStatus::SignedIn(s.me.clone())
            } else {
                LoginStatus::SignedOut
            })
        })
    }

    fn start_login(&self, _server: Option<String>) -> Fut<'_, User> {
        Box::pin(async move {
            // Pretend the browser round trip takes a moment.
            tokio::time::sleep(Duration::from_millis(1_200)).await;
            let mut s = self.lock();
            s.signed_in = true;
            Ok(s.me.clone())
        })
    }

    fn cancel_sign_in(&self) {
        self.lock().sign_in_ends.push("cancelled");
    }

    fn sign_in_done(&self) {
        self.lock().sign_in_ends.push("done");
    }

    fn cancel_confirmation(&self, page: Option<crate::backend::Page>) {
        let mut s = self.lock();
        s.cancelled += 1;
        s.cancelled_page = page;
    }

    fn logout(&self) -> Fut<'_, KeyRemoval> {
        Box::pin(async move {
            self.latency().await;
            self.lock().signed_in = false;
            Ok(KeyRemoval::Revoked)
        })
    }

    fn list_sessions(&self) -> Fut<'_, Vec<SessionInfo>> {
        Box::pin(async move {
            self.latency().await;
            Ok(self.lock().sessions.clone())
        })
    }

    fn revoke_session(&self, id: SessionId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            if s.sessions.iter().any(|x| x.id == id && x.current) {
                return err("You cannot revoke the session you are using.");
            }
            s.sessions.retain(|x| x.id != id);
            Ok(())
        })
    }

    fn sign_out_device(&self, session: String) -> Fut<'_, KeyRemoval> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            s.sessions
                .retain(|x| x.session_id.as_deref() != Some(&session));
            Ok(KeyRemoval::Revoked)
        })
    }

    fn pending_sign_outs(&self) -> Fut<'_, Vec<String>> {
        Box::pin(async move {
            // Screenshots: one sign-out that is still pending.
            if std::env::var("HARMONY_MOCK_OPEN").is_ok_and(|v| v == "devices-pending") {
                return Ok(vec!["sid-old".into()]);
            }
            Ok(self.lock().pending.clone())
        })
    }

    /// The third device was approved from the second.
    fn approved_through(&self, sessions: Vec<String>) -> Fut<'_, Vec<ApprovedDevice>> {
        Box::pin(async move {
            self.latency().await;
            let s = self.lock();
            let listed = |id: &str| {
                s.sessions
                    .iter()
                    .any(|x| x.session_id.as_deref() == Some(id))
            };
            Ok((sessions.iter().any(|x| x == "sid-2") && listed("sid-3"))
                .then(|| ApprovedDevice {
                    session_id: "sid-3".into(),
                    approved_at: now_ms() - 3 * 24 * HOUR,
                    current: false,
                })
                .into_iter()
                .collect())
        })
    }

    fn report_lost(&self, sessions: Vec<String>, keep: Vec<String>) -> Fut<'_, LostReport> {
        Box::pin(async move {
            let through = self.approved_through(sessions.clone()).await?;
            let mut gone = sessions;
            gone.extend(
                (through.into_iter())
                    .map(|d| d.session_id)
                    .filter(|id| !keep.contains(id)),
            );
            let mut s = self.lock();
            s.sessions
                .retain(|x| !x.session_id.as_ref().is_some_and(|id| gone.contains(id)));
            let backup = if s.backup {
                s.needs_new_way = s.recovery_code;
                if s.recovery_code {
                    LostBackup::NeedsNewWay
                } else {
                    LostBackup::Replaced
                }
            } else {
                LostBackup::None
            };
            Ok(LostReport {
                key: KeyRemoval::Revoked,
                sessions: gone,
                backup,
            })
        })
    }

    fn replace_backup_key(&self) -> Fut<'_, LostBackup> {
        Box::pin(async move {
            self.latency().await;
            Ok(LostBackup::Replaced)
        })
    }

    fn backup_info(&self) -> Fut<'_, BackupInfo> {
        Box::pin(async move {
            let s = self.lock();
            // The mock's account has a backup until it is deleted, or
            // `HARMONY_MOCK_OPEN=no-backup`.
            let none = std::env::var("HARMONY_MOCK_OPEN").is_ok_and(|v| v == "no-backup");
            let mut info = BackupInfo {
                exists: s.backup || !(s.backup_deleted || none),
                passkey: false,
                holds_key: true,
                recovery_code: s.recovery_code,
                needs_new_way: s.needs_new_way,
                ..BackupInfo::default()
            };
            // Screenshots: a backup that was replaced after a loss.
            let open = std::env::var("HARMONY_MOCK_OPEN").unwrap_or_default();
            if open == "backup-reminder" {
                info.needs_new_way = true;
            }
            if open == "old-backup" {
                info.exists = true;
                info.needs_new_way = true;
                info.old = vec![OldBackup {
                    frozen_at: now_ms() - 2 * 24 * HOUR,
                    records: 214,
                    recovery_code: true,
                    passkey: true,
                    goes_at: Some(now_ms() + 28 * 24 * HOUR),
                    read: Some(OldRead::Partly),
                }];
            }
            Ok(info)
        })
    }

    fn old_backup_ways(&self) -> Fut<'_, Vec<OldWay>> {
        Box::pin(async move {
            Ok(
                if std::env::var("HARMONY_MOCK_OPEN").is_ok_and(|v| v == "old-backup") {
                    vec![OldWay {
                        passkey: false,
                        added_at: now_ms() - 40 * 24 * HOUR,
                    }]
                } else {
                    Vec::new()
                },
            )
        })
    }

    fn backup_at_risk(&self) -> Fut<'_, bool> {
        Box::pin(async move { Ok(self.lock().at_risk) })
    }

    fn set_backup_at_risk(&self, on: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            self.lock().at_risk = on;
            Ok(())
        })
    }

    fn revoke_other_sessions(&self) -> Fut<'_, usize> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let before = s.sessions.len();
            s.sessions.retain(|x| x.current);
            Ok(before - s.sessions.len())
        })
    }

    fn own_profile(&self) -> Fut<'_, OwnProfile> {
        Box::pin(async move {
            self.latency().await;
            Ok(self.lock().own_profile())
        })
    }

    fn own_profile_shown(&self, _shown: ProfileValues) -> Fut<'_, OwnProfile> {
        self.own_profile()
    }

    fn save_profile(&self, values: ProfileValues) -> Fut<'_, OwnProfile> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let mut own = s.own_profile();
            let mut asked = own.to_confirm.take().unwrap_or_default();
            for (field, open, value) in [
                (&mut own.fields.name, &mut asked.name, values.name),
                (&mut own.fields.bio, &mut asked.bio, values.bio),
                (&mut own.fields.avatar, &mut asked.avatar, values.avatar),
                (&mut own.fields.banner, &mut asked.banner, values.banner),
            ] {
                if value.is_some() {
                    *field = value;
                    *open = None;
                }
            }
            own.to_confirm = Some(asked).filter(|a| *a != ProfileValues::default());
            own.display_name = some(own.fields.name.as_ref())
                .unwrap_or(&s.me.name)
                .to_owned();
            s.own = Some(own.clone());
            Ok(own)
        })
    }

    fn confirm_profile(&self, values: ProfileValues) -> Fut<'_, OwnProfile> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let mut own = s.own_profile();
            if own.to_confirm.as_ref() == Some(&values) {
                own.to_confirm = None;
            }
            s.own = Some(own.clone());
            Ok(own)
        })
    }

    fn upload_picture(&self, path: PathBuf) -> Fut<'_, UploadedPicture> {
        Box::pin(async move {
            self.latency().await;
            check_image(&path)?;
            let mut s = self.lock();
            let id = format!("upload-{}", s.uploads.len() + 1);
            // A file that is not there (tests) is a made-up picture.
            let bytes = std::fs::read(&path).unwrap_or_else(|_| demo_picture(&id));
            s.uploads.insert(id.clone(), bytes.clone());
            Ok(UploadedPicture { id, bytes })
        })
    }

    fn set_community_icon(&self, _community: CommunityId, path: PathBuf) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            check_image(&path)
        })
    }

    fn audit_log(
        &self,
        _c: CommunityId,
        _before: Option<String>,
    ) -> Fut<'_, crate::backend::AuditPage> {
        Box::pin(async move {
            self.latency().await;
            Ok(crate::backend::AuditPage {
                items: self.lock().audit.clone(),
                next: None,
            })
        })
    }

    fn list_reports(&self, _c: CommunityId) -> Fut<'_, Vec<crate::backend::ReportItem>> {
        Box::pin(async move {
            self.latency().await;
            Ok(self.lock().reports.clone())
        })
    }

    fn moderate_member(
        &self,
        community: CommunityId,
        user: UserId,
        action: crate::backend::MemberAction,
        reason: Option<String>,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            if !matches!(action, crate::backend::MemberAction::Timeout(_))
                && let Some(d) = s
                    .communities
                    .iter_mut()
                    .find(|d| d.community.id == community)
            {
                d.members.retain(|m| m.user != user);
            }
            s.mod_log.push(ModCall {
                community,
                user,
                action,
                reason,
            });
            Ok(())
        })
    }

    fn act_on_report(
        &self,
        report: crate::backend::ReportItem,
        action: crate::backend::ReportAction,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let status = if matches!(action, crate::backend::ReportAction::Dismiss) {
                "dismissed"
            } else {
                "resolved"
            };
            if let Some(r) = s.reports.iter_mut().find(|r| r.id == report.id) {
                status.clone_into(&mut r.status);
            }
            let id = s.id("a");
            let me = s.me.id.clone();
            s.audit.insert(
                0,
                crate::backend::AuditItem {
                    id,
                    actor: me,
                    action: "report.update".into(),
                    target: Some(report.id),
                    reason: None,
                    detail: format!("status: open -> {status}"),
                    at: now_ms(),
                },
            );
            Ok(())
        })
    }

    fn set_slowmode(&self, channel: ChannelId, seconds: u32) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            for ch in s
                .communities
                .iter_mut()
                .flat_map(|d| d.categories.iter_mut())
                .flat_map(|c| c.channels.iter_mut())
                .filter(|c| c.id == channel)
            {
                ch.slowmode = seconds;
            }
            Ok(())
        })
    }

    fn content_rules(&self, _c: CommunityId) -> Fut<'_, Vec<crate::backend::RuleSpec>> {
        Box::pin(async move { Ok(self.lock().rules.clone()) })
    }

    fn set_content_rules(
        &self,
        _c: CommunityId,
        rules: Vec<crate::backend::RuleSpec>,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.lock().rules = rules;
            Ok(())
        })
    }

    fn roles(&self, c: CommunityId) -> Fut<'_, crate::backend::RoleSet> {
        Box::pin(async move {
            self.latency().await;
            self.lock().role_set(&c)
        })
    }

    fn create_role(&self, c: CommunityId, name: String) -> Fut<'_, RoleId> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            s.role_set(&c)?;
            let id = RoleId::new(s.id("role-"));
            let d = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == c)
                .ok_or_else(|| BackendError("Community not found".into()))?;
            // New roles go to position 1 and push the others up (spec §5.5).
            for r in &mut d.roles {
                r.rank += 1;
            }
            d.roles.push(Role {
                id: id.clone(),
                name,
                color: None,
                rank: 1,
                hoisted: false,
                mentionable: false,
            });
            s.role_extra.insert(id.clone(), (0, false));
            Ok(id)
        })
    }

    fn save_role(
        &self,
        c: CommunityId,
        role: RoleId,
        patch: crate::backend::RolePatch,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let set = s.role_set(&c)?;
            let info = set
                .get(&role)
                .ok_or_else(|| BackendError("That role is gone.".into()))?;
            if !set.can_edit(info) {
                return err("That role is at or above your own.");
            }
            let bits = patch.permissions;
            if bits & !info.permissions != 0 && !set.can_grant(bits & !info.permissions) {
                return err("You can't grant permissions you don't have.");
            }
            if set.is_everyone(info) && patch.name != info.name {
                return err("@everyone can't be renamed.");
            }
            s.role_extra.insert(role.clone(), (bits, patch.mentionable));
            if let Some(r) = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == c)
                .and_then(|d| d.roles.iter_mut().find(|r| r.id == role))
            {
                r.name = patch.name;
                r.color = patch.color;
                r.hoisted = patch.hoist;
                r.mentionable = patch.mentionable;
            }
            Ok(())
        })
    }

    fn delete_role(&self, c: CommunityId, role: RoleId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let set = s.role_set(&c)?;
            let info = set
                .get(&role)
                .ok_or_else(|| BackendError("That role is gone.".into()))?;
            if !set.can_move(info) {
                return err("That role can't be deleted.");
            }
            if let Some(d) = s.communities.iter_mut().find(|d| d.community.id == c) {
                d.roles.retain(|r| r.id != role);
                for m in &mut d.members {
                    m.roles.retain(|r| r != &role);
                }
            }
            s.role_extra.remove(&role);
            Ok(())
        })
    }

    fn move_roles(&self, c: CommunityId, positions: Vec<(RoleId, i32)>) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let set = s.role_set(&c)?;
            for (id, pos) in &positions {
                let ok = set.get(id).is_some_and(|r| set.can_move(r))
                    && (set.owner || *pos < set.position);
                if !ok {
                    return err("That role is at or above your own.");
                }
            }
            if let Some(d) = s.communities.iter_mut().find(|d| d.community.id == c) {
                for (id, pos) in positions {
                    if let Some(r) = d.roles.iter_mut().find(|r| r.id == id) {
                        r.rank = u32::try_from(pos).unwrap_or(1);
                    }
                }
            }
            Ok(())
        })
    }

    fn set_member_roles(&self, c: CommunityId, user: UserId, roles: Vec<RoleId>) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let set = s.role_set(&c)?;
            if roles
                .iter()
                .any(|id| !set.get(id).is_some_and(|r| set.can_assign(r)))
            {
                // Roles above the user stay as they were; only a change is refused.
                let d = s.communities.iter().find(|d| d.community.id == c);
                let had = d
                    .and_then(|d| d.members.iter().find(|m| m.user == user))
                    .map(|m| m.roles.clone())
                    .unwrap_or_default();
                if roles
                    .iter()
                    .any(|id| !had.contains(id) && !set.get(id).is_some_and(|r| set.can_assign(r)))
                {
                    return err("That role is at or above your own.");
                }
            }
            let member = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == c)
                .and_then(|d| d.members.iter_mut().find(|m| m.user == user))
                .ok_or_else(|| BackendError("Not a member.".into()))?;
            member.roles = roles;
            Ok(())
        })
    }

    fn report_message(
        &self,
        _channel: ChannelId,
        _id: MessageId,
        _reason: String,
        _comment: String,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            Ok(())
        })
    }

    fn start_account_move(&self, new_account: String) -> Fut<'_, Moved> {
        Box::pin(async move {
            let host = new_account.split_once('@').map_or("", |(_, host)| host);
            Ok(Moved {
                link: Some(format!("https://chat.{host}/settings")),
                active: false,
                file: Some("~/Downloads/export-demo.tar.gz".into()),
                brought: None,
            })
        })
    }

    fn finish_account_move(&self, old_account: String) -> Fut<'_, Moved> {
        Box::pin(async move {
            let host = old_account.split_once('@').map_or("", |(_, host)| host);
            Ok(Moved {
                active: true,
                file: None,
                link: None,
                brought: Some(crate::backend::Brought {
                    moved: 3,
                    failed: vec![host.to_owned()],
                    ..Default::default()
                }),
            })
        })
    }

    fn account_info(&self) -> Fut<'_, AccountInfo> {
        Box::pin(async move { Ok(self.admin.account()) })
    }

    fn update_profile(&self, name: String, email: String) -> Fut<'_, ()> {
        Box::pin(async move { self.admin.update_profile(name, email) })
    }

    fn new_device_link(&self) -> Fut<'_, AccessLink> {
        Box::pin(async move { Ok(self.admin.link("me")) })
    }

    fn bots(&self) -> Fut<'_, Vec<BotInfo>> {
        Box::pin(async move { Ok(self.automation.bots()) })
    }

    fn create_bot(&self, username: String, name: String) -> Fut<'_, BotCreated> {
        Box::pin(async move { self.automation.create(&username, &name) })
    }

    fn delete_bot(&self, id: String) -> Fut<'_, ()> {
        Box::pin(async move { self.automation.delete(&id) })
    }

    fn add_bot_key(&self, id: String, name: String) -> Fut<'_, KeyCreated> {
        Box::pin(async move { self.automation.add_key(&id, &name) })
    }

    fn delete_bot_key(&self, id: String, key: String) -> Fut<'_, ()> {
        Box::pin(async move { self.automation.delete_key(&id, &key) })
    }

    fn preview_sign_in(&self, code: String) -> Fut<'_, SignInRequest> {
        Box::pin(async move { crate::mock_automation::MockAutomation::preview(&code) })
    }

    fn approve_sign_in(&self, code: String) -> Fut<'_, ()> {
        Box::pin(async move { crate::mock_automation::MockAutomation::preview(&code).map(drop) })
    }

    fn deny_sign_in(&self, code: String) -> Fut<'_, ()> {
        Box::pin(async move { crate::mock_automation::MockAutomation::preview(&code).map(drop) })
    }

    fn start_device_sign_in(&self, _server: Option<String>) -> Fut<'_, SignInCode> {
        Box::pin(async move { Ok(crate::mock_automation::MockAutomation::device_code()) })
    }

    fn finish_device_sign_in(&self) -> Fut<'_, User> {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            Ok(self.lock().user("me"))
        })
    }

    fn cancel_new_device_link(&self, _code: String) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn open_signin_code(&self, _server: Option<String>, input: String) -> Fut<'_, ()> {
        Box::pin(async move {
            // Anything with "bad" in it stands for a code the identity provider refuses.
            if input.contains("bad") {
                return err("This link is for another server than the one above.");
            }
            Ok(())
        })
    }

    fn remove_my_passkey(&self, id: String) -> Fut<'_, ()> {
        Box::pin(async move { self.admin.remove_my_passkey(&id) })
    }

    /// `HARMONY_MOCK_OPEN=passkey-gate`: the account has no passkey.
    fn needs_passkey(&self) -> Fut<'_, bool> {
        Box::pin(async {
            Ok(std::env::var("HARMONY_MOCK_OPEN").is_ok_and(|v| v == "passkey-gate"))
        })
    }

    fn manage_passkeys(&self) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn avatar_of_actor(&self, fid: String) -> Fut<'_, Option<String>> {
        Box::pin(async move {
            self.latency().await;
            let s = self.lock();
            let users = s.communities.iter().flat_map(|d| d.users.iter());
            let found = users
                .chain(std::iter::once(&s.me))
                .find(|u| u.handle == fid);
            Ok(found.and_then(|u| u.avatar.clone()))
        })
    }

    fn admin_users(&self, search: String) -> Fut<'_, Vec<AdminUser>> {
        Box::pin(async move { Ok(self.admin.users(&search)) })
    }

    fn admin_user(&self, id: String) -> Fut<'_, AdminUserDetail> {
        Box::pin(async move { self.admin.detail(&id) })
    }

    fn admin_create_user(
        &self,
        username: String,
        email: String,
        name: String,
    ) -> Fut<'_, AdminUser> {
        Box::pin(async move { self.admin.create(&username, &email, &name) })
    }

    fn admin_update_user(&self, id: String, name: String, email: String) -> Fut<'_, AdminUser> {
        Box::pin(async move { self.admin.update(&id, name, email) })
    }

    fn admin_set_disabled(&self, id: String, disabled: bool) -> Fut<'_, AdminUser> {
        Box::pin(async move { self.admin.set_disabled(&id, disabled) })
    }

    fn admin_set_admin(&self, id: String, admin: bool) -> Fut<'_, AdminUser> {
        Box::pin(async move { self.admin.set_admin(&id, admin) })
    }

    fn admin_delete_user(&self, id: String) -> Fut<'_, ()> {
        Box::pin(async move { self.admin.delete(&id) })
    }

    fn admin_login_link(&self, id: String) -> Fut<'_, AccessLink> {
        Box::pin(async move { Ok(self.admin.link(&id)) })
    }

    fn admin_remove_passkey(&self, id: String, passkey: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.admin.remove_passkey(&id, &passkey);
            Ok(())
        })
    }

    fn admin_revoke_sessions(&self, id: String, session: Option<String>) -> Fut<'_, ()> {
        Box::pin(async move {
            self.admin.revoke(&id, session.as_deref());
            Ok(())
        })
    }

    fn admin_signup_links(&self) -> Fut<'_, Vec<SignupLinkInfo>> {
        Box::pin(async move { Ok(self.admin.signup_links()) })
    }

    fn admin_create_signup_link(&self, hours: u64, uses: u64) -> Fut<'_, SignupLinkInfo> {
        Box::pin(async move { Ok(self.admin.create_link(hours, uses)) })
    }

    fn admin_servers(&self, search: String, page: u64) -> Fut<'_, ServerList> {
        Box::pin(async move { Ok(self.admin.servers(&search, page)) })
    }

    fn admin_block_server(
        &self,
        domain: String,
        subdomains: bool,
        note: String,
    ) -> Fut<'_, ServerInfo> {
        Box::pin(async move { self.admin.block_server(&domain, subdomains, &note) })
    }

    fn admin_unblock_server(&self, domain: String) -> Fut<'_, ()> {
        Box::pin(async move { self.admin.unblock_server(&domain) })
    }

    fn admin_reports(&self, closed: bool, page: u64) -> Fut<'_, ReportPage> {
        Box::pin(async move { Ok(self.admin.reports(closed, page)) })
    }

    fn admin_report(&self, kind: ReportKind, id: String) -> Fut<'_, ReportDetail> {
        Box::pin(async move { self.admin.report(kind, &id) })
    }

    fn admin_set_report_status(
        &self,
        kind: ReportKind,
        id: String,
        status: ReportStatus,
    ) -> Fut<'_, ReportDetail> {
        Box::pin(async move { self.admin.set_report_status(kind, &id, status) })
    }

    fn admin_communities(&self, search: String, page: u64) -> Fut<'_, AdminCommunityPage> {
        Box::pin(async move {
            let own = self.own_communities();
            Ok(self.admin.communities(own, &search, page))
        })
    }

    fn admin_close_community(
        &self,
        community: CommunityId,
        note: String,
    ) -> Fut<'_, AdminCommunityInfo> {
        Box::pin(async move {
            let own = self.own_communities();
            self.admin.close_community(own, &community, &note)
        })
    }

    fn admin_open_community(&self, community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async move {
            let own = self.own_communities();
            self.admin.open_community(own, &community)
        })
    }

    fn admin_delete_community(&self, community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async move {
            let own = self.own_communities();
            self.admin.delete_community(own, &community)
        })
    }

    fn report_server(&self, domain: String, reason: String, comment: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            self.admin.report_server(&domain, &reason, &comment);
            Ok(())
        })
    }

    fn federation_policy(&self, community: CommunityId) -> Fut<'_, FederationPolicy> {
        Box::pin(async move {
            Ok(self
                .lock()
                .policies
                .get(&community)
                .cloned()
                .unwrap_or_default())
        })
    }

    fn set_federation_policy(
        &self,
        community: CommunityId,
        policy: FederationPolicy,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.lock().policies.insert(community, policy);
            Ok(())
        })
    }

    fn admin_delete_signup_link(&self, id: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.admin.delete_link(&id);
            Ok(())
        })
    }

    fn admin_settings(&self) -> Fut<'_, AdminSettings> {
        Box::pin(async move { Ok(self.admin.settings()) })
    }

    fn admin_set_settings(&self, settings: AdminSettings) -> Fut<'_, AdminSettings> {
        Box::pin(async move { Ok(self.admin.set_settings(settings)) })
    }

    fn create_community_on(&self, name: String, host: Option<String>) -> Fut<'_, Community> {
        match host {
            None => self.create_community(name),
            Some(host) => Box::pin(async move {
                err(&format!(
                    "{host} does not host communities for other servers."
                ))
            }),
        }
    }

    fn creation_check(&self, host: Option<String>) -> Fut<'_, CreationCheck> {
        Box::pin(async move {
            Ok(match host {
                None => CreationCheck {
                    allowed: true,
                    note: String::new(),
                    host: "chat.example.org".into(),
                },
                Some(h) => CreationCheck {
                    allowed: false,
                    note: "This server doesn't host communities for other servers.".into(),
                    host: h,
                },
            })
        })
    }

    fn back_up_keys(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            Ok(())
        })
    }

    fn approved_elsewhere(&self) -> Fut<'_, usize> {
        Box::pin(async move {
            self.latency().await;
            Ok(self.lock().other_devices)
        })
    }

    fn leave_community(&self, community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let me = s.me.id.clone();
            let Some(d) = s.communities.iter().find(|d| d.community.id == community) else {
                return err("Community not found");
            };
            if d.owner.as_ref() == Some(&me) {
                return err("The owner cannot leave.");
            }
            s.communities.retain(|d| d.community.id != community);
            Ok(())
        })
    }

    fn list_blocks(&self) -> Fut<'_, Vec<UserId>> {
        Box::pin(async move { Ok(self.lock().blocked.clone()) })
    }

    fn block(&self, user: UserId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            if !s.blocked.contains(&user) {
                s.blocked.push(user);
            }
            Ok(())
        })
    }

    fn unblock(&self, user: UserId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            self.lock().blocked.retain(|u| *u != user);
            Ok(())
        })
    }

    fn security_info(&self) -> Fut<'_, SecurityInfo> {
        Box::pin(async move {
            let s = self.lock();
            Ok(SecurityInfo {
                backup_exists: s.backup,
                recovery_code: s.recovery_code,
                other_devices: Some(s.other_devices),
                services: vec![ServiceInfo {
                    service: "harmony-chat".into(),
                    url: "https://example.org".into(),
                    primary: true,
                }],
                personas: s.personas.clone(),
            })
        })
    }

    fn create_recovery_code(&self) -> Fut<'_, String> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            s.backup = true;
            s.recovery_code = true;
            s.needs_new_way = false;
            Ok("7H2KQ-9XM4D-PT8WA-C3N6R-E5VYB".to_owned())
        })
    }

    fn restore_from_recovery_code(&self, code: String) -> Fut<'_, Restored> {
        Box::pin(async move {
            self.latency().await;
            if !self.lock().backup {
                return Err(BackendError("there is no key backup to restore".into()));
            }
            if code.trim().len() < 20 {
                return Err(BackendError("that recovery code is not right".into()));
            }
            Ok(Restored {
                keys: MOCK_RESTORED_KEYS,
                skipped: 0,
            })
        })
    }

    fn create_persona(&self, pid: String, display_name: String) -> Fut<'_, String> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            if s.personas.iter().any(|p| p.pid == pid) {
                return Err(BackendError("That persona ID is in use.".into()));
            }
            s.personas.push(PersonaInfo {
                pid,
                display_name: (!display_name.is_empty()).then_some(display_name),
                bio: None,
                avatar: None,
                banner: None,
            });
            Ok("mock-persona-secret-0123456789abcdefghijklmnop".to_owned())
        })
    }

    fn personas(&self) -> Fut<'_, Vec<PersonaInfo>> {
        Box::pin(async move {
            self.latency().await;
            Ok(self.lock().personas.clone())
        })
    }

    fn profile_of(
        &self,
        user: UserId,
        scope: crate::backend::ProfileScope,
    ) -> Fut<'_, crate::backend::ProfileView> {
        Box::pin(async move {
            self.latency().await;
            let s = self.lock();
            let found = s
                .communities
                .iter()
                .flat_map(|d| d.users.iter())
                .chain(s.dms.iter().flat_map(|d| d.participants.iter()))
                .chain(std::iter::once(&s.me))
                .find(|u| u.id == user)
                .cloned()
                .ok_or_else(|| BackendError("Nobody with that address.".into()))?;
            let detail = scope
                .community
                .as_ref()
                .and_then(|g| s.communities.iter().find(|d| &d.community.id == g));
            let (roles, joined) = detail
                .and_then(|d| {
                    let m = d.members.iter().find(|m| m.user == user)?;
                    let roles = d
                        .roles
                        .iter()
                        .filter(|r| m.roles.contains(&r.id))
                        .cloned()
                        .collect();
                    Some((roles, Some(now_ms() - 40 * 24 * 3_600_000)))
                })
                .unwrap_or_default();
            let mutual = s
                .communities
                .iter()
                .filter(|d| d.members.iter().any(|m| m.user == user))
                .map(|d| d.community.clone())
                .collect();
            let server = found
                .handle
                .rsplit_once('@')
                .map_or("", |(_, h)| h)
                .to_owned();
            let mine = (user == s.me.id).then(|| s.own_profile().fields);
            let broken = s.invalid.as_ref() == Some(&user);
            let (bio, banner) = match &mine {
                Some(m) => (
                    some(m.bio.as_ref()).map(str::to_owned),
                    some(m.banner.as_ref()).map(str::to_owned),
                ),
                None if broken => (None, None),
                None => (Some(MOCK_BIO.into()), Some(format!("banner-{}", user.0))),
            };
            let note = (s.noted.as_ref())
                .filter(|(who, _)| *who == user)
                .map(|(_, line)| (*line).to_owned());
            Ok(crate::backend::ProfileView {
                root: found.handle.clone(),
                server,
                banner,
                bio,
                custom_status: None,
                mutual,
                roles,
                joined,
                created: Some(now_ms() - 400 * 24 * 3_600_000),
                note,
                mine,
                user: found,
            })
        })
    }

    fn delete_persona(&self, pid: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let before = s.personas.len();
            s.personas.retain(|p| p.pid != pid);
            if s.personas.len() == before {
                return Err(BackendError("No such persona.".into()));
            }
            Ok(())
        })
    }

    fn remake_backup(&self) -> Fut<'_, String> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            s.backup = true;
            s.recovery_code = true;
            s.needs_new_way = false;
            Ok("9KD4T-2WQXA-M7HNP-3RB6C-V8EJY".to_owned())
        })
    }

    fn delete_key_backup(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            s.backup = false;
            s.backup_deleted = true;
            s.recovery_code = false;
            Ok(())
        })
    }

    fn load_rail(&self) -> Fut<'_, Vec<RailEntry>> {
        Box::pin(async move {
            self.latency().await;
            Ok(self.lock().rail.clone())
        })
    }

    fn save_rail(&self, entries: Vec<RailEntry>) -> Fut<'_, ()> {
        Box::pin(async move {
            self.lock().rail = entries;
            Ok(())
        })
    }

    fn load_notification_settings(&self) -> Fut<'_, crate::notif::Settings> {
        Box::pin(async move {
            self.latency().await;
            Ok(self.lock().notifications.clone())
        })
    }

    fn set_notifications(
        &self,
        scope: crate::notif::Scope,
        id: String,
        update: crate::notif::Update,
    ) -> Fut<'_, crate::notif::Setting> {
        Box::pin(async move {
            let mut s = self.lock();
            let mut setting = match scope {
                crate::notif::Scope::Community => s.notifications.community(&id),
                crate::notif::Scope::Channel => s.notifications.channel(&id),
            };
            if let Some(l) = update.level {
                setting.level = l;
            }
            if let Some(m) = update.muted_until {
                setting.muted_until = m;
            }
            s.notifications
                .apply(&crate::notif::Change { scope, id, setting });
            Ok(setting)
        })
    }

    fn load_pinned_channels(
        &self,
    ) -> Fut<'_, std::collections::HashMap<CommunityId, Vec<ChannelId>>> {
        Box::pin(async move {
            self.latency().await;
            Ok(self.lock().pinned_channels.clone())
        })
    }

    fn save_pinned_channels(
        &self,
        community: CommunityId,
        channels: Vec<ChannelId>,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.lock().pinned_channels.insert(community, channels);
            Ok(())
        })
    }

    fn load_image(&self, _community: Option<CommunityId>, id: String) -> Fut<'_, Vec<u8>> {
        Box::pin(async move {
            self.latency().await;
            let uploaded = self.lock().uploads.get(&id).cloned();
            Ok(uploaded.unwrap_or_else(|| demo_picture(&id)))
        })
    }

    fn list_communities(&self) -> Fut<'_, Vec<Community>> {
        Box::pin(async move {
            self.latency().await;
            Ok(self
                .lock()
                .communities
                .iter()
                .map(|d| d.community.clone())
                .collect())
        })
    }

    fn communities_read(&self) -> Vec<Community> {
        self.lock()
            .communities
            .iter()
            .map(|d| d.community.clone())
            .collect()
    }

    /// Of a private channel, the mock's readers are the first few members, and you.
    fn channel_readers(&self, channel: ChannelId) -> Fut<'_, Option<Vec<UserId>>> {
        Box::pin(async move {
            self.latency().await;
            let s = self.lock();
            Ok(s.communities.iter().find_map(|d| {
                let ch = d
                    .categories
                    .iter()
                    .flat_map(|c| &c.channels)
                    .chain(&d.voice)
                    .find(|c| c.id == channel)?;
                Some(
                    d.members
                        .iter()
                        .enumerate()
                        .filter(|(i, m)| !ch.private || *i < 3 || m.user == s.me.id)
                        .map(|(_, m)| m.user.clone())
                        .collect(),
                )
            }))
        })
    }

    fn community_detail(&self, id: CommunityId) -> Fut<'_, CommunityDetail> {
        Box::pin(async move {
            self.latency().await;
            let s = self.lock();
            s.communities
                .iter()
                .find(|d| d.community.id == id)
                .cloned()
                .ok_or_else(|| BackendError("Community not found".into()))
        })
    }

    fn list_dms(&self) -> Fut<'_, Vec<DmChannel>> {
        Box::pin(async move {
            self.latency().await;
            let mut dms = self.lock().dms.clone();
            dms.sort_by_key(|d| std::cmp::Reverse(d.last_activity));
            Ok(dms)
        })
    }

    fn open_dm(&self, users: Vec<UserId>) -> Fut<'_, DmChannel> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let participants: Vec<User> = users.iter().map(|u| s.user(&u.0)).collect();
            if let Some(d) = s.dms.iter().find(|d| {
                d.participants.len() == participants.len()
                    && participants
                        .iter()
                        .all(|p| d.participants.iter().any(|q| q.id == p.id))
            }) {
                return Ok(d.clone());
            }
            if let [only] = participants.as_slice() {
                // Someone new: a draft, created by the first message (a request).
                return Ok(DmChannel {
                    host: None,
                    id: ChannelId::new(format!("{}{}", crate::backend::DRAFT_PREFIX, only.id.0)),
                    participants,
                    group: false,
                    name: None,
                    unread: 0,
                    last_activity: now_ms(),
                    status: crate::backend::DmStatus::Draft,
                    pending: vec![],
                    my_persona: None,
                });
            }
            let dm = DmChannel {
                host: None,
                id: ChannelId::new(s.id("dm")),
                group: participants.len() > 1,
                participants,
                name: None,
                unread: 0,
                last_activity: now_ms(),
                status: crate::backend::DmStatus::Open,
                pending: vec![],
                my_persona: None,
            };
            s.dms.push(dm.clone());
            Ok(dm)
        })
    }

    fn lookup_account(&self, user: UserId) -> Fut<'_, crate::write::Lookup> {
        use crate::write::Lookup;
        Box::pin(async move {
            self.latency().await;
            if user.0.ends_with("@slow.example") {
                std::future::pending::<()>().await;
            }
            let s = self.lock();
            Ok(
                if s.users.iter().any(|u| u.id == user || u.handle == user.0) {
                    Lookup::Found
                } else if user.0.ends_with("@down.example") {
                    Lookup::Unreachable
                } else {
                    Lookup::Missing
                },
            )
        })
    }

    fn open_group_dm(
        &self,
        users: Vec<UserId>,
        name: Option<String>,
        persona: Option<String>,
    ) -> Fut<'_, NewGroup> {
        Box::pin(async move {
            let mut dm = self.open_dm_as(users.clone(), persona).await?;
            dm.name = name;
            dm.pending = users;
            let mut s = self.lock();
            if let Some(d) = s.dms.iter_mut().find(|d| d.id == dm.id) {
                d.clone_from(&dm);
            }
            Ok(NewGroup {
                dm,
                not_asked: vec![],
            })
        })
    }

    fn send_first_message(
        &self,
        to: UserId,
        content: String,
        persona: Option<String>,
    ) -> Fut<'_, DmChannel> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let who = s.user(&to.0);
            let dm = DmChannel {
                host: None,
                id: ChannelId::new(s.id("dm")),
                participants: vec![who],
                group: false,
                name: None,
                unread: 0,
                last_activity: now_ms(),
                status: crate::backend::DmStatus::Waiting,
                pending: vec![to.clone()],
                my_persona: persona,
            };
            let me = s.me.id.clone();
            let id = s.id("m");
            let at = now_ms();
            s.messages.entry(dm.id.clone()).or_default().push(Message {
                dropped_pictures: vec![],
                emoji_pictures: vec![],
                id: MessageId::new(id),
                channel: dm.id.clone(),
                author: me,
                content,
                timestamp: at,
                edited: false,
                reply_to: None,
                reactions: vec![],
                attachments: vec![],
                delivery: Delivery::Sent,
                device: None,
                sticker: None,
                thread: None,
                webhook: None,
                command: None,
            });
            s.dms.push(dm.clone());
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
            self.latency().await;
            let s = self.lock();
            let all = s.messages.get(&channel).map_or(&[][..], Vec::as_slice);
            let end = match before {
                Some(id) => all.iter().position(|m| m.id == id).unwrap_or(all.len()),
                None => all.len(),
            };
            let start = end.saturating_sub(limit);
            Ok(MessagePage {
                messages: all[start..end].to_vec(),
                has_more: start > 0,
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
            self.latency().await;
            let s = self.lock();
            let all = s.messages.get(&channel).map_or(&[][..], Vec::as_slice);
            let Some(at) = all.iter().position(|m| m.id == id) else {
                return Ok(AroundPage {
                    messages: vec![],
                    has_older: false,
                    has_newer: false,
                });
            };
            let start = at.saturating_sub(limit / 2);
            let end = (start + limit).min(all.len());
            Ok(AroundPage {
                messages: all[start..end].to_vec(),
                has_older: start > 0,
                has_newer: end < all.len(),
            })
        })
    }

    fn send_message(&self, msg: OutgoingMessage) -> Fut<'_, Message> {
        Box::pin(async move {
            self.latency().await;
            if msg.content.contains("/fail") {
                return err("The server could not be reached.");
            }
            let mut s = self.lock();
            let now = now_ms();
            let me = s.me.id.clone();
            let reply_to = msg.reply_to.as_ref().and_then(|id| {
                let m = s.messages.get(&msg.channel)?.iter().find(|m| &m.id == id)?;
                Some(ReplyRef {
                    id: id.clone(),
                    author: m.author.clone(),
                    snippet: crate::state::snippet(&m.content),
                    webhook: m.webhook.is_some(),
                })
            });
            let id = MessageId::new(s.id("m"));
            let (emoji_pictures, dropped) = borrowed_in(&s, &msg.channel, &msg.content);
            let mut sent = Message {
                dropped_pictures: vec![],
                emoji_pictures,
                id,
                channel: msg.channel.clone(),
                author: me,
                content: msg.content,
                timestamp: now,
                edited: false,
                reply_to,
                reactions: vec![],
                attachments: msg.attachments,
                delivery: Delivery::Sent,
                device: None,
                sticker: None,
                thread: None,
                webhook: None,
                command: msg.command,
            };
            s.messages
                .entry(msg.channel.clone())
                .or_default()
                .push(sent.clone());
            // A DM partner answers.
            let partners: Vec<UserId> = s
                .dms
                .iter_mut()
                .find(|d| d.id == msg.channel)
                .map(|d| {
                    d.last_activity = now;
                    d.participants.iter().map(|u| u.id.clone()).collect()
                })
                .unwrap_or_default();
            if !partners.is_empty() {
                let user = partners[s.rng.below(partners.len())].clone();
                let content = (*s.rng.pick(REPLIES)).to_owned();
                s.scheduled.push((
                    now + 900,
                    Scheduled::Typing {
                        channel: msg.channel.clone(),
                        user: user.clone(),
                    },
                ));
                s.scheduled.push((
                    now + 3_200,
                    Scheduled::Post {
                        channel: msg.channel,
                        user,
                        content,
                    },
                ));
            }
            // As the SDK: only the answer says what went without its picture.
            sent.dropped_pictures = dropped;
            Ok(sent)
        })
    }

    fn edit_message(
        &self,
        channel: ChannelId,
        id: MessageId,
        content: String,
    ) -> Fut<'_, Vec<String>> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let Some(m) = s
                .messages
                .get_mut(&channel)
                .and_then(|v| v.iter_mut().find(|m| m.id == id))
            else {
                drop(s);
                // Thread messages are kept apart in the mock.
                let done = self.threads.change_message(&id, |m| {
                    m.content = content;
                    m.edited = true;
                });
                return if done {
                    Ok(vec![])
                } else {
                    Err(BackendError("Message not found".into()))
                };
            };
            m.content = content;
            m.edited = true;
            Ok(vec![])
        })
    }

    fn delete_message(&self, channel: ChannelId, id: MessageId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            if let Some(v) = self.lock().messages.get_mut(&channel) {
                v.retain(|m| m.id != id);
            }
            self.threads.remove_message(&id);
            Ok(())
        })
    }

    fn create_emoji(
        &self,
        community: CommunityId,
        name: String,
        path: PathBuf,
    ) -> Fut<'_, crate::backend::CustomEmoji> {
        Box::pin(async move {
            self.latency().await;
            check_image(&path)?;
            let mut s = self.lock();
            let id = s.id("emoji");
            let d = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
                .ok_or_else(|| BackendError("Community not found".into()))?;
            if d.expressions.emoji.iter().any(|e| e.name == name) {
                return Err(BackendError("That name is already in use.".into()));
            }
            let e = crate::backend::CustomEmoji {
                id,
                name,
                animated: false,
            };
            d.expressions.emoji.push(e.clone());
            Ok(e)
        })
    }

    fn rename_emoji(&self, community: CommunityId, id: String, name: String) -> Fut<'_, ()> {
        Box::pin(async move {
            let mut s = self.lock();
            let d = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community);
            if let Some(e) = d.and_then(|d| d.expressions.emoji.iter_mut().find(|e| e.id == id)) {
                e.name = name;
            }
            Ok(())
        })
    }

    fn delete_emoji(&self, community: CommunityId, id: String) -> Fut<'_, ()> {
        Box::pin(async move {
            let mut s = self.lock();
            if let Some(d) = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
            {
                d.expressions.emoji.retain(|e| e.id != id);
            }
            Ok(())
        })
    }

    fn create_webhook(
        &self,
        community: CommunityId,
        channel: ChannelId,
        name: String,
        avatar_url: Option<String>,
    ) -> Fut<'_, crate::backend::CreatedWebhookInfo> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let id = s.id("wh");
            let hook = crate::backend::WebhookInfo {
                id: id.clone(),
                community: community.clone(),
                channel,
                name,
                avatar_url,
            };
            if let Some(d) = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
            {
                d.integrations.upsert_webhook(hook.clone());
            }
            Ok(crate::backend::CreatedWebhookInfo {
                url: format!(
                    "https://harmony.example/webhooks/{id}/Zk3v0Qm1Rr8tYh2LwXc9uPaJd4NfBs6e"
                ),
                webhook: hook,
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
            let mut s = self.lock();
            let hook = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
                .and_then(|d| d.integrations.webhooks.iter_mut().find(|h| h.id == id))
                .map(|h| {
                    h.name = name;
                    h.clone()
                });
            hook.ok_or_else(|| BackendError("No such webhook.".into()))
        })
    }

    fn delete_webhook(&self, community: CommunityId, id: String) -> Fut<'_, ()> {
        Box::pin(async move {
            let mut s = self.lock();
            if let Some(d) = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
            {
                d.integrations.remove_webhook(&id);
            }
            Ok(())
        })
    }

    fn create_sticker(
        &self,
        community: CommunityId,
        name: String,
        description: String,
        path: PathBuf,
    ) -> Fut<'_, crate::backend::Sticker> {
        Box::pin(async move {
            self.latency().await;
            check_image(&path)?;
            let mut s = self.lock();
            let id = s.id("sticker");
            let d = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
                .ok_or_else(|| BackendError("Community not found".into()))?;
            let st = crate::backend::Sticker {
                id,
                name,
                description,
                animated: false,
            };
            d.expressions.stickers.push(st.clone());
            Ok(st)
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
            let mut s = self.lock();
            let d = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community);
            if let Some(x) = d.and_then(|d| d.expressions.stickers.iter_mut().find(|e| e.id == id))
            {
                x.name = name;
                x.description = description;
            }
            Ok(())
        })
    }

    fn delete_sticker(&self, community: CommunityId, id: String) -> Fut<'_, ()> {
        Box::pin(async move {
            let mut s = self.lock();
            if let Some(d) = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
            {
                d.expressions.stickers.retain(|e| e.id != id);
            }
            Ok(())
        })
    }

    fn send_sticker(
        &self,
        channel: ChannelId,
        _client_id: MessageId,
        sticker: String,
    ) -> Fut<'_, Message> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let m = Message {
                dropped_pictures: vec![],
                emoji_pictures: vec![],
                id: MessageId::new(s.id("m")),
                channel: channel.clone(),
                author: s.me.id.clone(),
                content: String::new(),
                timestamp: now_ms(),
                edited: false,
                reply_to: None,
                reactions: vec![],
                attachments: vec![],
                delivery: Delivery::Sent,
                device: None,
                sticker: Some(sticker),
                thread: None,
                webhook: None,
                command: None,
            };
            s.messages.entry(channel).or_default().push(m.clone());
            Ok(m)
        })
    }

    fn pins(&self, channel: ChannelId) -> Fut<'_, Vec<crate::backend::Pin>> {
        Box::pin(async move { Ok(self.lock().pins.get(&channel).cloned().unwrap_or_default()) })
    }

    fn set_pinned(&self, channel: ChannelId, id: MessageId, pinned: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            let mut s = self.lock();
            let me = s.me.id.clone();
            let found = s
                .messages
                .get(&channel)
                .and_then(|v| v.iter().find(|m| m.id == id))
                .cloned();
            let list = s.pins.entry(channel).or_default();
            list.retain(|p| p.message.id != id);
            if let (true, Some(message)) = (pinned, found) {
                list.insert(
                    0,
                    crate::backend::Pin {
                        message,
                        pinned_by: me,
                        pinned_at: now_ms(),
                    },
                );
            }
            Ok(())
        })
    }

    fn usable_emoji(&self, channel: ChannelId) -> Fut<'_, Vec<EmojiGroup>> {
        Box::pin(async move {
            self.latency().await;
            let s = self.lock();
            let own = s.community_of(&channel);
            let mut groups: Vec<EmojiGroup> = (s.communities.iter())
                .filter(|d| !d.expressions.emoji.is_empty())
                .map(|d| {
                    let here = own.as_ref() == Some(&d.community.id);
                    EmojiGroup {
                        community: d.community.id.clone(),
                        name: d.community.name.clone(),
                        own: here,
                        sendable: here || d.community.id.0 != MOCK_STRICT,
                        emoji: d.expressions.emoji.clone(),
                    }
                })
                .collect();
            groups.sort_by_key(|g| !g.own);
            Ok(groups)
        })
    }

    fn emoji_image(
        &self,
        _channel: ChannelId,
        id: String,
        _pictures: Vec<Picture>,
    ) -> Fut<'_, Vec<u8>> {
        // The mock's pictures are made from the id, so what was sent looks as it did.
        self.load_image(None, id)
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
            self.latency().await;
            let mut s = self.lock();
            let me = s.me.id.clone();
            let borrowed = crate::expressions::parse_token(&emoji)
                .and_then(|(_, id)| borrowed(&s, &channel, id));
            let dropped = match &borrowed {
                Some((picture, false)) if tag.is_none() && added => vec![picture.id.clone()],
                _ => vec![],
            };
            let pictures: Vec<_> = (borrowed.into_iter())
                .filter(|(_, sendable)| *sendable)
                .map(|(e, _)| e.picture)
                .collect();
            let new_tag = s.id("mock-tag");
            let found = s
                .messages
                .get_mut(&channel)
                .and_then(|v| v.iter_mut().find(|m| m.id == id));
            let react = |m: &mut Message| match (
                (m.reactions.iter())
                    .position(|r| tag.as_deref().map_or(r.emoji == emoji, |t| r.key() == t)),
                added,
            ) {
                (Some(i), true) => m.reactions[i].users.push(me),
                (None, true) => m.reactions.push(Reaction {
                    emoji,
                    users: vec![me],
                    tag: Some(new_tag),
                    pictures,
                }),
                (Some(i), false) => {
                    m.reactions[i].users.retain(|u| u != &me);
                    if m.reactions[i].users.is_empty() {
                        m.reactions.remove(i);
                    }
                }
                (None, false) => {}
            };
            if let Some(m) = found {
                react(m);
            } else {
                drop(s);
                self.threads.change_message(&id, react);
            }
            Ok(dropped)
        })
    }

    fn upload_attachment(&self, path: PathBuf, _limits: Limits) -> Fut<'_, Attachment> {
        Box::pin(async move {
            self.latency().await;
            let name = path
                .file_name()
                .map_or_else(|| "file".to_owned(), |n| n.to_string_lossy().into_owned());
            let size = std::fs::metadata(&path).map_or(48_213, |m| m.len());
            let mime = match path.extension().and_then(|e| e.to_str()) {
                Some("png") => "image/png",
                Some("jpg" | "jpeg") => "image/jpeg",
                Some("pdf") => "application/pdf",
                Some("txt" | "md") => "text/plain",
                _ => "application/octet-stream",
            };
            Ok(Attachment {
                id: String::new(),
                name,
                size,
                mime: mime.to_owned(),
            })
        })
    }

    fn upload_bytes(&self, name: String, data: Vec<u8>, limits: Limits) -> Fut<'_, Attachment> {
        Box::pin(async move {
            let mut file = self.upload_attachment(name.into(), limits).await?;
            file.size = data.len() as u64;
            Ok(file)
        })
    }

    fn download_attachment(&self, attachment: Attachment) -> Fut<'_, Vec<u8>> {
        Box::pin(async move {
            self.latency().await;
            if attachment.name.contains("broken") {
                return err("The file could not be fetched.");
            }
            let seed = attachment
                .id
                .bytes()
                .fold(7u32, |a, b| a.wrapping_mul(31) ^ u32::from(b));
            Ok(if attachment.name.starts_with("large-") {
                demo_png(2000, 1250, seed)
            } else if attachment.mime.starts_with("image/") {
                demo_png(240, 150, seed)
            } else {
                format!("Demo content of {}\n", attachment.name).into_bytes()
            })
        })
    }

    fn reaction_users(
        &self,
        channel: ChannelId,
        id: MessageId,
        emoji: String,
    ) -> Fut<'_, Vec<User>> {
        Box::pin(async move {
            let s = self.lock();
            Ok(s.messages
                .get(&channel)
                .and_then(|v| v.iter().find(|m| m.id == id))
                .and_then(|m| (m.reactions.iter()).find(|r| r.key() == emoji || r.emoji == emoji))
                .map(|r| r.users.iter().map(|u| s.user(&u.0)).collect())
                .unwrap_or_default())
        })
    }

    fn send_typing(&self, _channel: ChannelId) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn set_presence(&self, presence: Presence) -> Fut<'_, ()> {
        Box::pin(async move {
            self.lock().me.presence = presence;
            Ok(())
        })
    }

    fn load_status(&self) -> Fut<'_, crate::status::UserStatus> {
        Box::pin(async move { Ok(self.lock().me.status.clone()) })
    }

    fn set_status(&self, status: crate::status::UserStatus) -> Fut<'_, crate::status::UserStatus> {
        Box::pin(async move {
            let mut s = self.lock();
            s.me.status = status.clone();
            let me = s.me.id.clone();
            if let Some(u) = s.users.iter_mut().find(|u| u.id == me) {
                u.status = status.clone();
            }
            Ok(status)
        })
    }

    /// Demo receipts: the other members stopped at different messages near the end.
    fn load_read_receipts(&self, channel: ChannelId) -> Fut<'_, Vec<crate::backend::ReadReceipt>> {
        Box::pin(async move {
            let s = self.lock();
            let all = s.messages.get(&channel).map_or(&[][..], Vec::as_slice);
            let members: Vec<UserId> = s
                .members_of(&channel)
                .into_iter()
                .filter(|u| *u != s.me.id)
                .collect();
            let mut out = Vec::new();
            for (i, user) in members.into_iter().take(9).enumerate() {
                // Most stopped at the second to last message, a few are further ahead or behind.
                let back = [2, 1, 1, 1, 1, 1, 1, 0, 2][i];
                if let Some(m) = all.len().checked_sub(back + 1).and_then(|k| all.get(k)) {
                    out.push(crate::backend::ReadReceipt {
                        user,
                        up_to: m.id.clone(),
                        at: Some(m.timestamp + 20_000 * (i64::try_from(i).unwrap_or(0) + 1)),
                    });
                }
            }
            Ok(out)
        })
    }

    fn mark_read(&self, channel: ChannelId, _up_to: MessageId) -> Fut<'_, ()> {
        Box::pin(async move {
            let mut s = self.lock();
            if let Some(ch) = s.channel_mut(&channel) {
                ch.unread = 0;
                ch.mentions = 0;
            } else if let Some(d) = s.dms.iter_mut().find(|d| d.id == channel) {
                d.unread = 0;
            }
            Ok(())
        })
    }

    fn create_community(&self, name: String) -> Fut<'_, Community> {
        Box::pin(async move {
            self.latency().await;
            let name = name.trim().to_owned();
            if name.is_empty() {
                return err("Give the community a name.");
            }
            let mut s = self.lock();
            let community = Community {
                id: CommunityId::new(s.id("g")),
                name,
                icon: None,
                banner: None,
                description: String::new(),
                host: String::new(),
            };
            let me = s.me.clone();
            let ch = Channel {
                id: ChannelId::new(s.id("c")),
                name: "general".into(),
                topic: "Say hello".into(),
                unread: 0,
                mentions: 0,
                slowmode: 0,
                kind: ChannelKind::Text,
                private: false,
            };
            let detail = CommunityDetail {
                voice: vec![],
                community: community.clone(),
                categories: vec![Category {
                    id: CategoryId::new(s.id("cat")),
                    name: "Text".into(),
                    channels: vec![ch],
                }],
                roles: vec![admin_role(&community.id)],
                members: vec![Member {
                    user: me.id.clone(),
                    roles: vec![mock_role_id(&community.id.0, "admin")],
                    nick: None,
                }],
                users: vec![me],
                perms: ModPerms {
                    owner: true,
                    ..ModPerms::all()
                },
                owner: Some(UserId::new("u-me")),
                my_persona: None,
                expressions: crate::backend::Expressions::default(),
                integrations: crate::backend::Integrations::default(),
            };
            s.communities.push(detail);
            Ok(community)
        })
    }

    fn create_channel(
        &self,
        community: CommunityId,
        category: Option<CategoryId>,
        name: String,
        topic: String,
    ) -> Fut<'_, Channel> {
        Box::pin(async move {
            self.latency().await;
            let name = name.trim().to_lowercase().replace(' ', "-");
            if name.is_empty() {
                return err("Give the channel a name.");
            }
            let mut s = self.lock();
            let ch = Channel {
                id: ChannelId::new(s.id("c")),
                name,
                topic,
                unread: 0,
                mentions: 0,
                slowmode: 0,
                kind: ChannelKind::Text,
                private: false,
            };
            let d = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
                .ok_or_else(|| BackendError("Community not found".into()))?;
            let cat = match category {
                Some(id) => d.categories.iter_mut().find(|c| c.id == id),
                None => d.categories.first_mut(),
            }
            .ok_or_else(|| BackendError("Category not found".into()))?;
            cat.channels.push(ch.clone());
            Ok(ch)
        })
    }

    fn create_channel_kind(
        &self,
        community: CommunityId,
        category: Option<CategoryId>,
        name: String,
        topic: String,
        kind: ChannelKind,
    ) -> Fut<'_, Channel> {
        Box::pin(async move {
            let ch = self
                .create_channel(community.clone(), category, name, topic)
                .await?;
            let mut s = self.lock();
            if let Some(c) = s.channel_mut(&ch.id) {
                c.kind = kind;
            }
            Ok(Channel { kind, ..ch })
        })
    }

    fn threads(&self, channel: ChannelId, before: Option<Millis>) -> Fut<'_, Vec<ThreadInfo>> {
        Box::pin(async move { Ok(self.threads.list_page(&channel, before)) })
    }

    fn start_thread(
        &self,
        channel: ChannelId,
        message: MessageId,
        name: String,
    ) -> Fut<'_, ThreadInfo> {
        Box::pin(async move {
            self.latency().await;
            self.threads.start(&channel, Some(message), &name, None)
        })
    }

    fn create_forum_post(
        &self,
        channel: ChannelId,
        _client_id: MessageId,
        title: String,
        content: String,
    ) -> Fut<'_, ThreadInfo> {
        Box::pin(async move {
            self.latency().await;
            if content.trim().is_empty() {
                return err("Write the first message of the post.");
            }
            self.threads
                .start(&channel, None, &title, Some(content.trim()))
        })
    }

    fn thread_messages(
        &self,
        _channel: ChannelId,
        thread: ThreadId,
        _before: Option<MessageId>,
    ) -> Fut<'_, MessagePage> {
        Box::pin(async move {
            self.latency().await;
            Ok(self.threads.page(&thread))
        })
    }

    fn thread_read_positions(
        &self,
        _channel: ChannelId,
        thread: ThreadId,
    ) -> Fut<'_, Vec<crate::backend::ReadReceipt>> {
        Box::pin(async move { Ok(self.threads.positions(&thread)) })
    }

    fn send_thread_message(&self, thread: ThreadId, msg: OutgoingMessage) -> Fut<'_, Message> {
        Box::pin(async move {
            self.latency().await;
            self.threads.send(&thread, msg)
        })
    }

    fn update_thread(
        &self,
        _channel: ChannelId,
        thread: ThreadId,
        edit: ThreadEdit,
    ) -> Fut<'_, ThreadInfo> {
        Box::pin(async move { self.threads.update(&thread, &edit) })
    }

    fn delete_thread(&self, _channel: ChannelId, thread: ThreadId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.threads.delete(&thread);
            Ok(())
        })
    }

    fn mark_thread_read(
        &self,
        _channel: ChannelId,
        thread: ThreadId,
        up_to: MessageId,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.threads.mark_read(&thread, &up_to);
            Ok(())
        })
    }

    fn create_category(&self, community: CommunityId, name: String) -> Fut<'_, Category> {
        Box::pin(async move {
            self.latency().await;
            let name = name.trim().to_owned();
            if name.is_empty() {
                return err("Give the category a name.");
            }
            let mut s = self.lock();
            let cat = Category {
                id: CategoryId::new(s.id("k")),
                name,
                channels: Vec::new(),
            };
            let d = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
                .ok_or_else(|| BackendError("Community not found".into()))?;
            d.categories.push(cat.clone());
            Ok(cat)
        })
    }

    fn update_community(
        &self,
        community: CommunityId,
        name: String,
        description: String,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let name = name.trim().to_owned();
            if name.is_empty() {
                return err("Give the community a name.");
            }
            let mut s = self.lock();
            let Some(d) = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
            else {
                return err("Community not found");
            };
            d.community.name = name;
            description.trim().clone_into(&mut d.community.description);
            Ok(())
        })
    }

    fn delete_community(&self, community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let before = s.communities.len();
            s.communities.retain(|d| d.community.id != community);
            if s.communities.len() == before {
                return err("Community not found");
            }
            Ok(())
        })
    }

    fn rename_channel(&self, id: String, name: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let name = name.trim().to_owned();
            if name.is_empty() {
                return err("Give it a name.");
            }
            let mut s = self.lock();
            for d in &mut s.communities {
                for c in &mut d.categories {
                    if c.id.0 == id {
                        c.name = name;
                        return Ok(());
                    }
                    if let Some(ch) = c.channels.iter_mut().find(|ch| ch.id.0 == id) {
                        ch.name = name.to_lowercase().replace(' ', "-");
                        return Ok(());
                    }
                }
            }
            err("Channel not found")
        })
    }

    fn set_channel_layout(
        &self,
        community: CommunityId,
        placements: Vec<crate::chanlayout::Placement>,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let d = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
                .ok_or_else(|| BackendError("Community not found".into()))?;
            d.categories = crate::chanlayout::apply(&d.categories, &placements);
            Ok(())
        })
    }

    fn set_voice_order(&self, community: CommunityId, ids: Vec<ChannelId>) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let d = s
                .communities
                .iter_mut()
                .find(|d| d.community.id == community)
                .ok_or_else(|| BackendError("Community not found".into()))?;
            d.voice
                .sort_by_key(|c| ids.iter().position(|id| id == &c.id));
            Ok(())
        })
    }

    fn channel_perms(
        &self,
        community: CommunityId,
        id: String,
    ) -> Fut<'_, crate::chanperms::ChannelPerms> {
        Box::pin(async move {
            self.latency().await;
            let s = self.lock();
            let d = s
                .communities
                .iter()
                .find(|d| d.community.id == community)
                .ok_or_else(|| BackendError("Community not found".into()))?;
            let parent = d.categories.iter().find(|c| {
                c.id.0 != crate::backend::NO_CATEGORY && c.channels.iter().any(|ch| ch.id.0 == id)
            });
            let (own, sync) = s.chan_perms.get(&id).cloned().unwrap_or((vec![], true));
            Ok(crate::chanperms::ChannelPerms {
                overwrites: own,
                inherit: sync && parent.is_some(),
                has_parent: parent.is_some(),
                parent_name: parent.map(|c| c.name.clone()).unwrap_or_default(),
                parent: parent
                    .and_then(|c| s.chan_perms.get(&c.id.0))
                    .map(|p| p.0.clone())
                    .unwrap_or_default(),
            })
        })
    }

    fn set_channel_perms(&self, id: String, patch: crate::chanperms::Patch) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let e = s.chan_perms.entry(id).or_insert((vec![], true));
            if let Some(list) = patch.overwrites {
                e.0 = list;
            }
            if let Some(sync) = patch.inherit {
                e.1 = sync;
            }
            s.refresh_private();
            Ok(())
        })
    }

    fn delete_channel(&self, id: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            for d in &mut s.communities {
                let cats = &d.categories;
                if let Some(next) = crate::chanlayout::remove_category(cats, &CategoryId::new(&id))
                {
                    d.categories = next;
                    return Ok(());
                }
                if cats.iter().flat_map(|c| &c.channels).any(|c| c.id.0 == id) {
                    d.categories = crate::chanlayout::remove_channel(cats, &ChannelId::new(&id));
                    return Ok(());
                }
            }
            err("Channel not found")
        })
    }

    fn create_invite(&self, community: CommunityId) -> Fut<'_, Invite> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let code = format!("hm-{:06x}", s.rng.next() & 0xff_ffff);
            s.invites.insert(code.clone(), community.clone());
            Ok(Invite { code, community })
        })
    }

    fn preview_invite(&self, input: String, _server: Option<String>) -> Fut<'_, InviteInfo> {
        Box::pin(async move {
            self.latency().await;
            let input = input.trim().to_owned();
            if input.is_empty() {
                return Err(BackendError("Paste an invite code or link.".into()));
            }
            if input.ends_with("gone") {
                return Err(BackendError(INVITE_GONE.into()));
            }
            let dm = input.contains("dm");
            Ok(InviteInfo {
                description: if dm {
                    String::new()
                } else {
                    "Borrow checker support group. Bring your lifetimes.".to_owned()
                },
                members: if dm { 0 } else { 42 },
                community: (!dm).then(|| CommunityId::new("g-rust-friends")),
                dm,
                title: if dm { "Ada Lovelace" } else { "Rust Friends" }.to_owned(),
                detail: if dm {
                    "Ada Lovelace invites you to chat.".to_owned()
                } else {
                    "42 members, invited by Ada Lovelace".to_owned()
                },
                signup_available: true,
                server: "https://chat.example.org".to_owned(),
                page_url: format!("https://chat.example.org/invite/{input}"),
                icon: None,
            })
        })
    }

    fn home_hosts(&self) -> Vec<String> {
        vec!["chat.example.org".into()]
    }

    fn accept_invite(&self, code: String) -> Fut<'_, Community> {
        Box::pin(async move {
            self.latency().await;
            let mut s = self.lock();
            let code = code.trim().to_owned();
            if let Some(d) = s.joinable.remove(&code) {
                let c = d.community.clone();
                s.communities.push(d);
                return Ok(c);
            }
            match s.invites.get(&code).cloned() {
                Some(id) => s
                    .communities
                    .iter()
                    .find(|d| d.community.id == id)
                    .map(|d| d.community.clone())
                    .ok_or_else(|| BackendError("Invite expired.".into())),
                None => err("That invite does not exist or has expired."),
            }
        })
    }

    fn call_decline(&self, channel: ChannelId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.voice.decline(&channel);
            Ok(())
        })
    }

    fn call_records(&self, channel: ChannelId) -> Fut<'_, Vec<crate::calls::CallInfo>> {
        Box::pin(async move { Ok(self.voice.records(&channel)) })
    }

    fn call_hook(&self, name: &str) {
        match name {
            "call-ring" => self.ring("dm-ada", "u-ada", false),
            "call-record" => self.seed_call_records("dm-ada", "u-ada"),
            _ => {}
        }
    }

    fn ring_sound(&self, on: bool) {
        self.voice.set_ring_sound(on);
    }

    fn voice_available(&self) -> bool {
        true
    }

    fn voice_snapshot(&self) -> crate::voice::VoiceSnapshot {
        self.voice.snapshot()
    }

    fn voice_join(&self, channel: ChannelId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.voice.join(channel);
            Ok(())
        })
    }

    fn voice_leave(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            self.voice.leave();
            Ok(())
        })
    }

    fn voice_set_self(&self, mute: bool, deaf: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            self.voice.set_self(mute, deaf);
            Ok(())
        })
    }

    fn voice_camera(&self, on: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            self.voice.camera(on);
            Ok(())
        })
    }

    fn voice_screen(&self, on: bool, _audio: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            self.voice.screen(on);
            Ok(())
        })
    }

    fn voice_subscribe(&self, choices: Vec<(String, crate::voice::Layer)>) {
        self.voice.subscribe(choices);
    }

    fn voice_moderate(
        &self,
        channel: ChannelId,
        user: UserId,
        mute: Option<bool>,
        deaf: Option<bool>,
    ) -> Fut<'_, ()> {
        Box::pin(async move {
            self.voice.moderate(&channel, &user, mute, deaf);
            Ok(())
        })
    }

    fn voice_move(&self, channel: ChannelId, user: UserId, to: ChannelId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.voice.move_to(&channel, &user, &to);
            Ok(())
        })
    }

    fn voice_disconnect(&self, channel: ChannelId, user: UserId) -> Fut<'_, ()> {
        Box::pin(async move {
            self.voice.disconnect(&channel, &user);
            Ok(())
        })
    }

    fn voice_devices(&self) -> Fut<'_, crate::voice::DeviceLists> {
        Box::pin(async {
            let d = |id: &str, name: &str| crate::voice::DeviceInfo {
                id: id.into(),
                name: name.into(),
            };
            Ok(crate::voice::DeviceLists {
                mics: vec![d("m1", "Built-in microphone"), d("m2", "USB headset")],
                cameras: vec![d("c1", "Integrated camera")],
                speakers: vec![d("s1", "Speakers"), d("s2", "USB headset")],
            })
        })
    }

    fn voice_screen_volume(&self, connection: String, volume: f32, muted: bool) {
        self.voice.screen_volume(connection, volume, muted);
    }

    fn events(&self) -> BoxStream<'static, Event> {
        let state = Arc::clone(&self.state);
        let voice = Arc::clone(&self.voice);
        stream::unfold((state, voice), |(state, voice)| async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let mut events = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .tick(now_ms());
            events.extend(voice.tick());
            Some((stream::iter(events), (state, voice)))
        })
        .flatten()
        .boxed()
    }
}

// ---- seed data ----

const AMBIENT: &[&str] = &[
    "Has anyone looked at the new build yet?",
    "I just pushed a fix for that, give it a try.",
    "lol that is exactly what happened to me last week",
    "Does anybody have a good recommendation for a standing desk?",
    "@Sam can you take a look at my draft when you have a minute?",
    "Meeting notes are up in the wiki.",
    "Coffee machine is broken again. Send help.",
    "I think we should split that into two PRs.",
    "Nice, that works on my machine too.",
    "Reminder: the maintenance window starts at 22:00.",
    "TIL you can pipe that through sort -u. Mind blown.",
    "Who is joining the game night on Friday?",
    "Anyone else seeing the flaky test on CI?",
];

const REPLIES: &[&str] = &[
    "Haha, yes!",
    "Give me a few minutes, I will get back to you.",
    "Sounds good to me.",
    "Oh, that is interesting. Tell me more?",
    "I was just about to write the same thing.",
    "Let us talk about it tomorrow.",
];

const PAST: &[&str] = &[
    "Morning everyone!",
    "Did the deploy go through?",
    "Yes, all green on my side.",
    "I will have a look at the issue this afternoon.",
    "Can someone review my change? It is small, I promise.",
    "Looks good, merging.",
    "That is a fair point, I had not considered it.",
    "We should write that down somewhere.",
    "Did you see the announcement?",
    "Thanks, that helped a lot!",
    "I am out for lunch, back in 30.",
    "Quick question about the roadmap: are we still targeting the end of the month?",
    "Works for me.",
    "Let me check and get back to you.",
    "Great idea, let us try it.",
    "Heads up, I am restarting the staging server in five minutes.",
    "This is the third time this week. We need a proper fix.",
    "Agreed, filing a ticket now.",
    "Happy Friday, folks.",
    "Here is the link to the document I mentioned.",
];

/// A made-up picture for demo avatars and icons: a colour per id with a lighter disc.
pub(crate) fn demo_picture(id: &str) -> Vec<u8> {
    let h = id.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    let [_, r, g, b] = h.to_be_bytes();
    let img = image::RgbaImage::from_fn(64, 64, |x, y| {
        let (dx, dy) = (f64::from(x) - 32.0, f64::from(y) - 32.0);
        if dx * dx + dy * dy < 13.0 * 13.0 {
            image::Rgba([255, 255, 255, 255])
        } else {
            image::Rgba([r / 2 + 70, g / 2 + 50, b / 2 + 70, 255])
        }
    });
    let mut out = std::io::Cursor::new(vec![]);
    img.write_to(&mut out, image::ImageFormat::Png)
        .expect("a PNG into memory");
    out.into_inner()
}

/// The signed-in person of the demo data, for tests.
#[cfg(test)]
pub fn seed_user() -> User {
    user("me", "Sam Rivera", Presence::Online, None)
}

fn user(id: &str, name: &str, presence: Presence, status: Option<&str>) -> User {
    User {
        id: UserId::new(format!("u-{id}")),
        name: name.to_owned(),
        handle: format!("{id}@harmony.example"),
        presence,
        status: crate::status::UserStatus {
            custom: status.map(|t| crate::status::CustomStatus {
                emoji: None,
                text: t.to_owned(),
                expires_at: None,
            }),
            activity: None,
        },
        // A few people have a picture, the rest show letters.
        avatar: matches!(id, "ada" | "carol" | "sam").then(|| format!("av-{id}")),
        // One of them is a bot.
        bot: id == "robot",
        persona: None,
    }
}

/// Role ids are letters and digits only, so that `<@&id>` is valid in message text.
fn mock_role_id(community: &str, kind: &str) -> RoleId {
    RoleId::new(format!("{}{kind}", community.replace('-', "")))
}

fn admin_role(g: &CommunityId) -> Role {
    Role {
        id: mock_role_id(&g.0, "admin"),
        name: "Admin".into(),
        color: Some([237, 112, 112]),
        rank: 3,
        hoisted: true,
        mentionable: false,
    }
}

fn roles(g: &str) -> Vec<Role> {
    vec![
        Role {
            id: mock_role_id(g, "admin"),
            name: "Admin".into(),
            color: Some([237, 112, 112]),
            rank: 3,
            hoisted: true,
            mentionable: false,
        },
        Role {
            id: mock_role_id(g, "mod"),
            name: "Moderator".into(),
            color: Some([96, 190, 150]),
            rank: 2,
            hoisted: true,
            mentionable: true,
        },
        Role {
            id: mock_role_id(g, "member"),
            name: "Member".into(),
            color: Some([190, 196, 210]),
            rank: 1,
            hoisted: false,
            mentionable: true,
        },
    ]
}

fn seed(now: Millis) -> State {
    let me = user("sam", "Sam", Presence::Online, Some("Writing docs"));
    let mut users = vec![
        me.clone(),
        user("ada", "Ada", Presence::Online, Some("Compiling...")),
        user("bob", "Bob", Presence::Idle, None),
        user("carol", "Carol", Presence::Online, None),
        user(
            "dmitri",
            "Dmitri",
            Presence::Dnd,
            Some("Heads down until 15:00"),
        ),
        user("eve", "Eve", Presence::Offline, None),
        user("farid", "Farid", Presence::Online, None),
        user(
            "grace",
            "Grace",
            Presence::Idle,
            Some("At the climbing gym"),
        ),
        user("hiro", "Hiro", Presence::Offline, None),
        user("ines", "Ines", Presence::Online, None),
        user("jonas", "Jonas", Presence::Offline, None),
        user("robot", "Robot", Presence::Online, None),
    ];
    for u in &mut users {
        match u.id.0.as_str() {
            "u-bob" => {
                u.status.activity = Some(crate::status::Activity {
                    kind: crate::status::ActivityKind::Playing,
                    text: "Chess".into(),
                });
            }
            "u-carol" => {
                u.status.custom = Some(crate::status::CustomStatus {
                    emoji: Some(crate::status::StatusEmoji::Unicode("🌴".into())),
                    text: "On holiday".into(),
                    expires_at: None,
                });
            }
            "u-ada" => {
                u.status.custom = Some(crate::status::CustomStatus {
                    emoji: Some(crate::status::StatusEmoji::Unicode("💻".into())),
                    text: "Compiling...".into(),
                    expires_at: None,
                });
            }
            _ => {}
        }
    }

    struct Spec<'a> {
        id: &'a str,
        name: &'a str,
        members: &'a [(&'a str, &'a str)],
        cats: &'a [(&'a str, &'a [(&'a str, &'a str)])],
    }
    let specs = [
        Spec {
            id: "g-hq",
            name: "Harmony HQ",
            members: &[
                ("sam", "admin"),
                ("ada", "admin"),
                ("bob", "mod"),
                ("carol", "mod"),
                ("dmitri", "member"),
                ("eve", "member"),
                ("farid", "member"),
                ("grace", "member"),
                ("ines", "member"),
                ("robot", "member"),
            ],
            cats: &[
                (
                    "Welcome",
                    &[
                        ("welcome", "Start here"),
                        ("announcements", "News from the team"),
                    ],
                ),
                (
                    "Chat",
                    &[
                        ("general", "Talk about anything"),
                        ("random", "Memes, links and everything else"),
                        ("dev", "Building Harmony"),
                        ("feedback", "Ideas and bugs, one post each"),
                    ],
                ),
                ("Help", &[("support", "Ask questions, get answers")]),
            ],
        },
        Spec {
            id: "g-rust",
            name: "Rustaceans",
            members: &[
                ("sam", "mod"),
                ("ada", "admin"),
                ("farid", "mod"),
                ("hiro", "member"),
                ("ines", "member"),
                ("jonas", "member"),
                ("carol", "member"),
            ],
            cats: &[
                (
                    "Text",
                    &[
                        ("general", "All things Rust"),
                        ("showcase", "Show off your crates"),
                        ("help", "Borrow checker therapy"),
                    ],
                ),
                (
                    "Off-topic",
                    &[
                        ("memes", "Ferris approved"),
                        ("music", "What are you listening to?"),
                    ],
                ),
            ],
        },
        Spec {
            id: "g-games",
            name: "Game Night",
            members: &[
                ("sam", "member"),
                ("bob", "admin"),
                ("grace", "mod"),
                ("dmitri", "member"),
                ("jonas", "member"),
                ("eve", "member"),
            ],
            cats: &[
                ("Lobby", &[("lobby", "Find a party")]),
                (
                    "Games",
                    &[("minecraft", "Blocks"), ("chess", "Daily puzzle at 18:00")],
                ),
            ],
        },
    ];

    let mut s = State {
        own: None,
        noted: None,
        invalid: None,
        uploads: std::collections::HashMap::new(),
        me: me.clone(),
        // HARMONY_MOCK_SIGNED_IN=1 skips the login screen (handy for screenshots and tests).
        audit: demo_audit(now),
        reports: demo_reports(now),
        mod_log: vec![],
        pins: HashMap::new(),
        rules: vec![],
        role_extra: HashMap::new(),
        signed_in: std::env::var("HARMONY_MOCK_SIGNED_IN").is_ok_and(|v| v == "1"),
        logins: std::collections::VecDeque::new(),
        abandoned: false,
        users: users.clone(),
        communities: vec![],
        joinable: HashMap::new(),
        rail: vec![],
        pinned_channels: std::collections::HashMap::new(),
        notifications: crate::notif::Settings::default(),
        dms: vec![],
        requests: vec![],
        privacy: crate::backend::DmPrivacy {
            dm_from: "nobody".into(),
            communities: vec![],
        },
        messages: HashMap::new(),
        backup: false,
        backup_deleted: false,
        recovery_code: false,
        needs_new_way: false,
        pending: Vec::new(),
        at_risk: false,
        cancelled: 0,
        cancelled_page: None,
        policies: HashMap::new(),
        sign_in_ends: Vec::new(),
        personas: vec![],
        approval: mock_approval(),
        sign_ins: mock_sign_ins(now),
        code_to_show: (mock_approval() == crate::backend::Approval::Waiting).then_some(MOCK_CODE),
        sessions: seed_sessions(now),
        invites: HashMap::new(),
        chan_perms: HashMap::new(),
        scheduled: vec![],
        next_ambient: now + 6_000,
        demo_continuity: std::env::var("HARMONY_MOCK_CONTINUITY")
            .is_ok_and(|v| v == "1")
            .then_some(crate::backend::HostMode::Availability),
        blocked: Vec::new(),
        other_devices: 1,
        demo_devices: std::env::var("HARMONY_MOCK_OPEN").is_ok_and(|v| v == "device-marks"),
        next_id: 1000,
        rng: Rng(0x9e37_79b9_7f4a_7c15),
    };

    let find = |id: &str| {
        users
            .iter()
            .find(|u| u.id.0 == format!("u-{id}"))
            .cloned()
            .unwrap_or_else(|| me.clone())
    };
    let build = |s: &mut State, spec: &Spec<'_>| -> CommunityDetail {
        let categories: Vec<Category> = spec
            .cats
            .iter()
            .map(|(cat, chans)| Category {
                id: CategoryId::new(format!("{}-{}", spec.id, cat.to_lowercase())),
                name: (*cat).to_owned(),
                channels: chans
                    .iter()
                    .map(|(n, t)| Channel {
                        id: ChannelId::new(format!("{}-{n}", spec.id)),
                        name: (*n).to_owned(),
                        // `HARMONY_MOCK_OPEN=long-header`: a topic too long for the header.
                        topic: if *n == "general"
                            && std::env::var("HARMONY_MOCK_OPEN").is_ok_and(|v| v == "long-header")
                        {
                            "What we are working on this week. ".repeat(6)
                        } else {
                            (*t).to_owned()
                        },
                        unread: 0,
                        mentions: 0,
                        slowmode: 0,
                        kind: match *n {
                            "announcements" => ChannelKind::Announcement,
                            "feedback" => ChannelKind::Forum,
                            _ => ChannelKind::Text,
                        },
                        private: false,
                    })
                    .collect(),
            })
            .collect();
        let member_ids: Vec<UserId> = spec
            .members
            .iter()
            .map(|(u, _)| UserId::new(format!("u-{u}")))
            .collect();
        for ch in categories.iter().flat_map(|c| c.channels.iter()) {
            let hist = history(&mut s.rng, &ch.id, &member_ids, now);
            s.messages.insert(ch.id.clone(), hist);
        }
        CommunityDetail {
            voice: if spec.id == "g-hq" {
                ["Lounge", "Games"]
                    .iter()
                    .map(|n| Channel {
                        id: ChannelId::new(format!("g-hq-{}", n.to_lowercase())),
                        name: (*n).to_owned(),
                        topic: String::new(),
                        unread: 0,
                        mentions: 0,
                        slowmode: 0,
                        kind: ChannelKind::Text,
                        private: false,
                    })
                    .collect()
            } else {
                vec![]
            },
            community: Community {
                id: CommunityId::new(spec.id),
                name: spec.name.to_owned(),
                icon: (spec.id == "g-hq").then(|| "icon-hq".to_owned()),
                banner: (spec.id == "g-hq").then(|| "banner-hq".to_owned()),
                description: String::new(),
                host: String::new(),
            },
            categories,
            roles: roles(spec.id),
            members: spec
                .members
                .iter()
                .map(|(u, r)| Member {
                    user: UserId::new(format!("u-{u}")),
                    roles: vec![mock_role_id(spec.id, r)],
                    nick: None,
                })
                .collect(),
            users: spec.members.iter().map(|(u, _)| find(u)).collect(),
            perms: ModPerms {
                owner: true,
                ..ModPerms::all()
            },
            owner: Some(s.me.id.clone()),
            my_persona: None,
            expressions: crate::backend::Expressions::default(),
            integrations: crate::backend::Integrations::default(),
        }
    };
    for spec in &specs {
        let d = build(&mut s, spec);
        s.communities.push(d);
    }
    // A few unread markers, one mention.
    for (ch, n, m) in [
        ("g-hq-announcements", 1, 0),
        ("g-hq-dev", 4, 1),
        ("g-rust-showcase", 2, 0),
    ] {
        if let Some(c) = s.channel_mut(&ChannelId::new(ch)) {
            c.unread = n;
            c.mentions = m;
        }
    }

    // A community reachable through an invite.
    let cafe = Spec {
        id: "g-cafe",
        name: "Open Source Cafe",
        members: &[("ada", "admin"), ("hiro", "member"), ("ines", "member")],
        cats: &[("Text", &[("lounge", "Pull up a chair")])],
    };
    let d = build(&mut s, &cafe);
    s.joinable.insert("cafe-2026".to_owned(), d);

    // DMs and a group DM.
    let dm = |id: &str, names: &[&str], name: Option<&str>, unread: u32, ago: Millis| DmChannel {
        host: None,
        id: ChannelId::new(id),
        participants: names.iter().map(|n| find(n)).collect(),
        group: names.len() > 1,
        name: name.map(str::to_owned),
        unread,
        last_activity: now - ago,
        status: crate::backend::DmStatus::Open,
        pending: vec![],
        my_persona: None,
    };
    s.dms = vec![
        dm("dm-ada", &["ada"], None, 2, 12 * MIN),
        dm("dm-bob", &["bob"], None, 0, 3 * HOUR),
        dm("dm-grace", &["grace"], None, 0, 26 * HOUR),
        dm(
            "dm-trip",
            &["carol", "farid", "ines"],
            Some("Weekend trip"),
            0,
            5 * HOUR,
        ),
    ];
    // Two message requests: one with a sealed first message, one from an older client.
    s.requests = vec![
        crate::backend::DmRequestInfo {
            id: "req-1".into(),
            from: find("farid"),
            channel: ChannelId::new("dm-req-1"),
            group: false,
            server: None,
            text: Some("Hi! I saw your post in the chess channel. Up for a game later?".into()),
            ignored: false,
            created_at: now - 20 * MIN,
        },
        crate::backend::DmRequestInfo {
            id: "req-2".into(),
            from: find("ines"),
            channel: ChannelId::new("dm-req-2"),
            group: true,
            server: None,
            text: None,
            ignored: false,
            created_at: now - 2 * HOUR,
        },
    ];
    for (id, who, ago) in [
        ("dm-ada", "u-ada", 40 * MIN),
        ("dm-bob", "u-bob", 4 * HOUR),
        ("dm-grace", "u-grace", 27 * HOUR),
        ("dm-trip", "u-carol", 6 * HOUR),
    ] {
        let ch = ChannelId::new(id);
        let mut v = vec![];
        let who = UserId::new(who);
        let lines = [
            "Hey, got a minute?",
            "Sure, what is up?",
            "Just wanted to check the plan for tomorrow.",
            "Ten o'clock works for me.",
        ];
        for (i, l) in lines.iter().enumerate() {
            let author = if i % 2 == 0 {
                who.clone()
            } else {
                me.id.clone()
            };
            v.push(Message {
                dropped_pictures: vec![],
                emoji_pictures: vec![],
                id: MessageId::new(format!("{id}-{i}")),
                channel: ch.clone(),
                author,
                content: (*l).to_owned(),
                timestamp: now - ago + i as Millis * MIN,
                edited: false,
                reply_to: None,
                reactions: vec![],
                attachments: vec![],
                delivery: Delivery::Sent,
                device: None,
                sticker: None,
                thread: None,
                webhook: None,
                command: None,
            });
        }
        if id == "dm-ada" {
            for (i, l) in [
                "Also: did you see the new design?",
                "I think the sidebar looks great.",
            ]
            .iter()
            .enumerate()
            {
                v.push(Message {
                    dropped_pictures: vec![],
                    emoji_pictures: vec![],
                    id: MessageId::new(format!("{id}-x{i}")),
                    channel: ch.clone(),
                    author: who.clone(),
                    content: (*l).to_owned(),
                    timestamp: now - 12 * MIN + i as Millis * MIN,
                    edited: false,
                    reply_to: None,
                    reactions: vec![],
                    attachments: vec![],
                    delivery: Delivery::Sent,
                    device: None,
                    sticker: None,
                    thread: None,
                    webhook: None,
                    command: None,
                });
            }
        }
        if id == "dm-grace" {
            v[1].delivery = Delivery::Problem("This message could not be decrypted.".to_owned());
            v[1].content = String::new();
        }
        s.messages.insert(ch, v);
    }
    showcase(&mut s, now);
    s
}

/// A small gradient as a PNG (stored deflate blocks, so no compressor is needed): the
/// stand-in for a photo in the demo.
#[allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::trivially_copy_pass_by_ref,
    reason = "image arithmetic of a demo picture"
)]
fn demo_png(w: u32, h: u32, seed: u32) -> Vec<u8> {
    fn crc(data: &[u8]) -> u32 {
        let mut c = !0u32;
        for b in data {
            c ^= u32::from(*b);
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend(data);
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    }
    let mut raw = Vec::new();
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let r = (x * 255 / w) as u8;
            let g = (y * 255 / h) as u8;
            let b = (seed >> 8) as u8 ^ ((x + y) as u8 / 2);
            raw.extend([r, g, b]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        z.extend((b.len() as u16).to_le_bytes());
        z.extend((!(b.len() as u16)).to_le_bytes());
        z.extend(*b);
    }
    let (mut a, mut s2) = (1u32, 0u32);
    for b in &raw {
        a = (a + u32::from(*b)) % 65_521;
        s2 = (s2 + a) % 65_521;
    }
    z.extend(((s2 << 16) | a).to_be_bytes());
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &z);
    chunk(&mut png, b"IEND", &[]);
    png
}

/// Messages that show what the app can render: emoji, a reaction with several people, a
/// mention, an image and a file.
#[allow(clippy::many_single_char_names)]
fn showcase(s: &mut State, now: Millis) {
    let Some(ch) = s
        .communities
        .first()
        .and_then(|d| d.categories.first())
        .and_then(|c| c.channels.first())
        .map(|c| c.id.clone())
    else {
        return;
    };
    let me = s.me.id.clone();
    let mk = |i: usize, author: &str, content: &str| Message {
        dropped_pictures: vec![],
        emoji_pictures: vec![],
        id: MessageId::new(format!("{ch}-show{i}")),
        channel: ch.clone(),
        author: UserId::new(author),
        content: content.to_owned(),
        timestamp: now - 15 * MIN + i as Millis * 20_000,
        edited: false,
        reply_to: None,
        reactions: vec![],
        attachments: vec![],
        delivery: Delivery::Sent,
        device: None,
        sticker: None,
        thread: None,
        webhook: None,
        command: None,
    };
    let mut a = mk(
        0,
        "u-ada",
        "Release is out 🎉🚀 thanks everyone, ❤️ you all 👍🏽",
    );
    a.reactions = vec![
        Reaction {
            pictures: vec![],
            tag: None,
            emoji: "🎉".to_owned(),
            users: vec![UserId::new("u-bob"), me.clone(), UserId::new("u-grace")],
        },
        Reaction {
            pictures: vec![],
            tag: None,
            emoji: "👍".to_owned(),
            users: vec![UserId::new("u-bob")],
        },
    ];
    let mut b = mk(
        1,
        "u-bob",
        &format!("<@{me}> can you check the screenshot? @everyone is invited too"),
    );
    b.attachments = vec![Attachment {
        id: format!("{ch}-img1"),
        name: "screenshot.png".to_owned(),
        size: 108_000,
        mime: "image/png".to_owned(),
    }];
    let mut c = mk(2, "u-ada", "And the notes are here");
    c.attachments = vec![Attachment {
        id: format!("{ch}-file1"),
        name: "notes.pdf".to_owned(),
        size: 48_213,
        mime: "application/pdf".to_owned(),
    }];
    let g = s.communities[0].community.id.0.clone();
    let parts = [
        "# Release notes\n**Bold**, *italic*, __underline__, ~~strike~~, `inline code` and ||a spoiler||.",
        "> Quoted by Ada: the **quote** has a bar",
        "- first item\n  - nested item\n- second item\n1. one\n2. two",
        "```rust\nfn main() {\n    println!(\"hello\"); // greeting\n}\n```",
        &format!(
            "See [the docs](https://example.org/docs) or https://example.org/x. cc <@u-ada> \u{1F389} <@&{gm}> <@&{ga}> <@&gone>",
            gm = mock_role_id(&g, "mod"),
            ga = mock_role_id(&g, "admin"),
        ),
    ];
    let mut notes = vec![];
    for (i, t) in parts.iter().enumerate() {
        let mut m = mk(3 + i, "u-bob", t);
        m.timestamp += 5 * MIN + i as Millis * 1000;
        notes.push(m);
    }
    let mut thanks = mk(9, "u-ada", "Nice, thanks for the notes!");
    thanks.timestamp = notes[4].timestamp + MIN;
    // Emoji of another community: drawn from the picture that came along.
    let mut d = mk(
        10,
        "u-ada",
        "Borrowed from the Rustaceans: <:ferris:emojiferris>",
    );
    d.timestamp = thanks.timestamp + 30_000;
    d.emoji_pictures = vec![Expression::emoji(
        "emojiferris",
        "ferris",
        mock_picture("emojiferris"),
    )];
    d.reactions = vec![Reaction {
        emoji: "<:ferris:emojiferris>".to_owned(),
        users: vec![UserId::new("u-bob")],
        tag: Some("mock-ferris".to_owned()),
        pictures: vec![mock_picture("emojiferris")],
    }];
    s.messages.entry(ch.clone()).or_default().extend([a, b, c]);
    s.messages.entry(ch.clone()).or_default().extend(notes);
    s.messages.entry(ch.clone()).or_default().push(thanks);
    s.messages.entry(ch.clone()).or_default().push(d);
    seed_expressions(s, &ch, now);
    seed_integrations(s, &ch, now);
    // `HARMONY_MOCK_OPEN=invite-cards`: messages that link to invites, for screenshots.
    if std::env::var("HARMONY_MOCK_OPEN").is_ok_and(|v| v == "invite-cards") {
        let mut invite = mk(
            10,
            "u-bob",
            "Come along: https://chat.example.org/invite/rust-42 or https://other.example/invite/garden, not https://chat.example.org/invite/gone",
        );
        invite.timestamp = now;
        s.messages.entry(ch.clone()).or_default().push(invite);
    }
}

/// A webhook with a message, a bot's commands and a message that uses one, for the first
/// community.
fn seed_integrations(s: &mut State, ch: &ChannelId, now: Millis) {
    use crate::backend::{
        BotCommandInfo, CommandOptionInfo, CommandOptionKind, CommandUseInfo, CommandValue,
        WebhookInfo, WebhookSource,
    };
    let bot = UserId::new("u-robot");
    let option = |name: &str, description: &str, kind| CommandOptionInfo {
        name: name.to_owned(),
        description: description.to_owned(),
        kind,
        required: false,
    };
    let command = |name: &str, description: &str, options| BotCommandInfo {
        bot: bot.clone(),
        name: name.to_owned(),
        description: description.to_owned(),
        options,
    };
    if let Some(d) = s.communities.first_mut() {
        d.integrations.commands = vec![
            command(
                "roll",
                "Roll a die",
                vec![option("sides", "How many sides", CommandOptionKind::Number)],
            ),
            command("help", "What the bot can do", vec![]),
            command(
                "remind",
                "Remind you later",
                vec![option("note", "What to remember", CommandOptionKind::Text)],
            ),
        ];
        d.integrations.webhooks = vec![WebhookInfo {
            id: "wh-deploys".into(),
            community: d.community.id.clone(),
            channel: ch.clone(),
            name: "Deploys".into(),
            avatar_url: None,
        }];
    }
    let mk = |i: usize, author: &str, content: &str| Message {
        dropped_pictures: vec![],
        emoji_pictures: vec![],
        id: MessageId::new(format!("{ch}-int{i}")),
        channel: ch.clone(),
        author: UserId::new(author),
        content: content.to_owned(),
        timestamp: now - 3 * MIN + i as Millis * 20_000,
        edited: false,
        reply_to: None,
        reactions: vec![],
        attachments: vec![],
        delivery: Delivery::Sent,
        device: None,
        sticker: None,
        thread: None,
        webhook: None,
        command: None,
    };
    let mut hook = mk(
        0,
        "webhook:wh-deploys",
        "Deploy #412 finished: all checks green.",
    );
    hook.webhook = Some(WebhookSource {
        id: "wh-deploys".into(),
        name: "Deploys".into(),
        avatar_url: None,
    });
    let used = CommandUseInfo {
        bot: bot.clone(),
        name: "roll".into(),
        options: vec![("sides".into(), CommandValue::Number(20.0))],
    };
    let mut roll = mk(1, "u-ada", &used.text());
    roll.command = Some(used);
    s.messages
        .entry(ch.clone())
        .or_default()
        .extend([hook, roll]);
}

/// A stand-in for the picture that came with a message, for the emoji `id`.
pub fn mock_picture(id: &str) -> Picture {
    let bytes = |n: usize| B64(vec![0; n]);
    Picture {
        id: format!("att-{id}"),
        size: 100,
        animated: false,
        digest: B64(id.as_bytes().to_vec()),
        file: FileKey {
            key: bytes(32),
            nonce_prefix: bytes(15),
            chunk_size: 65536,
            sha256: bytes(32),
        },
    }
}

/// Another community's emoji as what came with a message or reaction; `None` if `emoji` is one
/// of the community of `channel`, or no custom emoji.
fn borrowed(s: &State, channel: &ChannelId, id: &str) -> Option<(Expression, bool)> {
    let own = s.community_of(channel);
    s.communities.iter().find_map(|d| {
        let e = d.expressions.emoji.iter().find(|e| e.id == id)?;
        (own.as_ref() != Some(&d.community.id)).then(|| {
            let sendable = d.community.id.0 != MOCK_STRICT;
            (Expression::emoji(id, &e.name, mock_picture(id)), sendable)
        })
    })
}

/// The pictures for the other communities' emoji in `content`, and the ids of those that go
/// without one.
fn borrowed_in(s: &State, channel: &ChannelId, content: &str) -> (Vec<Expression>, Vec<String>) {
    let (mut sent, mut dropped) = (Vec::new(), Vec::new());
    for part in content.split('<').skip(1) {
        let token = part.split('>').next().unwrap_or_default();
        let Some((_, id)) = token.trim_start_matches(':').split_once(':') else {
            continue;
        };
        match borrowed(s, channel, id) {
            Some((picture, true)) => sent.push(picture),
            Some((_, false)) => dropped.push(id.to_owned()),
            None => {}
        }
    }
    (sent, dropped)
}

/// The community whose emoji the mock's host keeps out of other communities.
const MOCK_STRICT: &str = "g-games";

/// Custom emoji, a sticker, emoji-only messages and two pins for the first community.
fn seed_expressions(s: &mut State, ch: &ChannelId, now: Millis) {
    use crate::backend::{CustomEmoji, Pin, Sticker};
    for (g, id, name) in [
        ("g-rust", "emojiferris", "ferris"),
        (MOCK_STRICT, "emojidice", "party_dice"),
    ] {
        if let Some(d) = s.communities.iter_mut().find(|d| d.community.id.0 == g) {
            d.expressions.emoji = vec![CustomEmoji {
                id: id.into(),
                name: name.into(),
                animated: false,
            }];
        }
    }
    if let Some(d) = s.communities.first_mut() {
        d.expressions.emoji = vec![
            CustomEmoji {
                id: "emojiparty".into(),
                name: "party_parrot".into(),
                animated: true,
            },
            CustomEmoji {
                id: "emojicat".into(),
                name: "blob_cat".into(),
                animated: false,
            },
            CustomEmoji {
                id: "emojiship".into(),
                name: "ship_it".into(),
                animated: false,
            },
        ];
        d.expressions.stickers = vec![
            Sticker {
                id: "sticker-wave".into(),
                name: "wave".into(),
                description: "A friendly wave".into(),
                animated: false,
            },
            Sticker {
                id: "sticker-cheers".into(),
                name: "cheers".into(),
                description: "Raising a glass".into(),
                animated: false,
            },
        ];
    }
    let mk = |i: usize, author: &str, content: &str| Message {
        dropped_pictures: vec![],
        emoji_pictures: vec![],
        id: MessageId::new(format!("{ch}-expr{i}")),
        channel: ch.clone(),
        author: UserId::new(author),
        content: content.to_owned(),
        timestamp: now - 8 * MIN + i as Millis * 30_000,
        edited: false,
        reply_to: None,
        reactions: vec![],
        attachments: vec![],
        delivery: Delivery::Sent,
        device: None,
        sticker: None,
        thread: None,
        webhook: None,
        command: None,
    };
    let mut a = mk(
        0,
        "u-ada",
        "Shipped it <:ship_it:emojiship> and the cat approves <:blob_cat:emojicat>, see the notes above",
    );
    a.reactions = vec![Reaction {
        pictures: vec![],
        tag: Some("mock-party".to_owned()),
        emoji: "<:party_parrot:emojiparty>".to_owned(),
        users: vec![UserId::new("u-bob"), UserId::new("u-grace")],
    }];
    let b = mk(
        1,
        "u-bob",
        "<:party_parrot:emojiparty> <:party_parrot:emojiparty> <:blob_cat:emojicat>",
    );
    let mut c = mk(2, "u-grace", "");
    c.sticker = Some("sticker-wave".into());
    let pins = [&a, &c]
        .iter()
        .map(|m| Pin {
            message: (*m).clone(),
            pinned_by: UserId::new("u-ada"),
            pinned_at: now - 5 * MIN,
        })
        .collect();
    s.pins.insert(ch.clone(), pins);
    s.messages.entry(ch.clone()).or_default().extend([a, b, c]);
}

/// Generates a few days of history for a channel, oldest first.
fn history(rng: &mut Rng, channel: &ChannelId, members: &[UserId], now: Millis) -> Vec<Message> {
    let count = 90 + rng.below(40);
    let mut out: Vec<Message> = Vec::with_capacity(count);
    // Walk backwards in time, then reverse.
    let mut t = now - 20 * MIN;
    for i in 0..count {
        let author = rng.pick(members).clone();
        // Messages from the same person tend to cluster.
        let burst = i > 0 && rng.below(3) == 0;
        let author = if burst {
            out.last().map_or(author.clone(), |m| m.author.clone())
        } else {
            author
        };
        let gap = if burst {
            20_000 + rng.below(90_000) as Millis
        } else {
            2 * MIN + rng.below(70) as Millis * MIN
        };
        let mut content = (*rng.pick(PAST)).to_owned();
        if rng.below(12) == 0 {
            content.push_str("\nSecond line with a bit more detail so the layout wraps nicely when the window is narrow.");
        }
        let mut m = Message {
            dropped_pictures: vec![],
            emoji_pictures: vec![],
            id: MessageId::new(format!("{channel}-h{i}")),
            channel: channel.clone(),
            author,
            content,
            timestamp: t,
            edited: rng.below(15) == 0,
            reply_to: None,
            reactions: vec![],
            attachments: vec![],
            delivery: Delivery::Sent,
            device: None,
            sticker: None,
            thread: None,
            webhook: None,
            command: None,
        };
        if rng.below(8) == 0 {
            let n = 1 + rng.below(3);
            m.reactions.push(Reaction {
                pictures: vec![],
                tag: None,
                emoji: (*rng.pick(&["👍", "❤️", "😂", "🎉"])).to_owned(),
                users: (0..n)
                    .map(|_| rng.pick(members).clone())
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect(),
            });
        }
        if rng.below(20) == 0 {
            m.attachments.push(Attachment {
                id: format!("{}-att", m.id),
                name: (*rng.pick(&["notes.pdf", "screenshot.png", "build-log.txt"])).to_owned(),
                size: 10_000 + rng.below(900_000) as u64,
                mime: "application/octet-stream".into(),
            });
        }
        t -= gap;
        out.push(m);
    }
    out.reverse();
    // Replies to the previous distinct message.
    for i in 3..out.len() {
        if rng.below(10) == 0 {
            let target = out[i - 2 - rng.below(2)].clone();
            out[i].reply_to = Some(ReplyRef {
                id: target.id,
                author: target.author,
                snippet: crate::state::snippet(&target.content),
                webhook: target.webhook.is_some(),
            });
        }
    }
    out
}

fn demo_audit(now: Millis) -> Vec<crate::backend::AuditItem> {
    let item = |id: &str,
                actor: &str,
                action: &str,
                target: &str,
                reason: Option<&str>,
                detail: &str,
                ago: Millis| {
        crate::backend::AuditItem {
            id: id.to_owned(),
            actor: UserId::new(actor),
            action: action.to_owned(),
            target: (!target.is_empty()).then(|| target.to_owned()),
            reason: reason.map(str::to_owned),
            detail: detail.to_owned(),
            at: now - ago,
        }
    };
    vec![
        item(
            "a5",
            "u-ada",
            "report.update",
            "r1",
            None,
            "status: open -> resolved",
            120_000,
        ),
        item(
            "a4",
            "system",
            "automod.block",
            "u-eve",
            None,
            "rule: mentions",
            900_000,
        ),
        item(
            "a3",
            "u-ada",
            "member.timeout",
            "u-eve",
            Some("cool off"),
            "until: in 1 hour",
            3_600_000,
        ),
        item(
            "a2",
            "u-ada",
            "channel.update",
            "general",
            None,
            "slowmode_seconds: 0 -> 10",
            7_200_000,
        ),
        item(
            "a1",
            "u-ada",
            "member.ban",
            "u-spam",
            Some("advert bot"),
            "",
            86_400_000,
        ),
    ]
}

fn demo_reports(now: Millis) -> Vec<crate::backend::ReportItem> {
    let report = |id: &str,
                  author: &str,
                  reason: &str,
                  comment: &str,
                  text: &str,
                  rule: Option<&str>,
                  status: &str,
                  ago: Millis| {
        crate::backend::ReportItem {
            id: id.to_owned(),
            community: CommunityId::new("g-hq"),
            channel: ChannelId::new("g-hq-general"),
            message: Some(MessageId::new(format!("m-{id}"))),
            reporter: UserId::new("u-ada"),
            author: Some(UserId::new(author)),
            reason: reason.to_owned(),
            comment: comment.to_owned(),
            status: status.to_owned(),
            rule: rule.map(str::to_owned),
            evidence: Some(text.to_owned()),
            created_at: now - ago,
        }
    };
    vec![
        report(
            "r2",
            "u-eve",
            "spam",
            "an advert again",
            "buy cheap followers at example.com",
            None,
            "open",
            300_000,
        ),
        report(
            "r3",
            "u-spam",
            "other",
            "",
            "free gift cards, click here",
            Some("No links to gift cards"),
            "open",
            600_000,
        ),
        report(
            "r1",
            "u-eve",
            "harassment",
            "",
            "you are all idiots",
            None,
            "resolved",
            4_000_000,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_readers_of_a_private_channel_are_not_the_whole_community() {
        let b = MockBackend::new();
        let me = b.start_login(None).await.unwrap().id;
        let g = b.list_communities().await.unwrap()[0].id.clone();
        let detail = b.community_detail(g.clone()).await.unwrap();
        let ch = detail.categories[0].channels[0].id.clone();
        let all = b.channel_readers(ch.clone()).await.unwrap().unwrap();
        assert_eq!(all.len(), detail.members.len());
        let mut private = vec![];
        crate::chanperms::set_private(&mut private, &g.0, true);
        let patch = crate::chanperms::Patch {
            overwrites: Some(private),
            inherit: Some(false),
        };
        b.set_channel_perms(ch.0.clone(), patch).await.unwrap();
        let few = b.channel_readers(ch).await.unwrap().unwrap();
        assert!(few.contains(&me) && few.len() < all.len(), "{few:?}");
        let none = b.channel_readers(ChannelId::new("nothing")).await;
        assert_eq!(none.unwrap(), None);
    }

    #[tokio::test]
    async fn the_security_info_lists_the_accounts_services() {
        let info = MockBackend::new().security_info().await.unwrap();
        let chat = info
            .services
            .iter()
            .find(|s| s.service == "harmony-chat")
            .expect("chat is offered");
        assert!(chat.primary);
        assert!(chat.url.starts_with("https://"));
    }

    #[tokio::test]
    async fn requests_are_accepted_ignored_and_blocked() {
        let backend = MockBackend::new();
        let list = backend.list_dm_requests().await.unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[1].text.is_none(), "an older client sends no preview");
        backend
            .ignore_dm_request("req-2".into(), true)
            .await
            .unwrap();
        assert!(backend.list_dm_requests().await.unwrap()[1].ignored);
        let before = backend.list_dms().await.unwrap().len();
        let dm = backend.accept_dm_request("req-1".into()).await.unwrap();
        assert_eq!(dm.participants[0].handle, list[0].from.handle);
        assert_eq!(backend.list_dms().await.unwrap().len(), before + 1);
        backend
            .block_dm_request("req-2".into(), true)
            .await
            .unwrap();
        assert!(backend.list_dm_requests().await.unwrap().is_empty());
        let p = backend.set_dm_from("anyone".into()).await.unwrap();
        assert_eq!(p.dm_from, "anyone");
        let p = backend
            .set_community_dms(CommunityId::new("g"), Some(true))
            .await
            .unwrap();
        assert_eq!(p.communities.len(), 1);
    }

    #[tokio::test]
    async fn a_draft_opened_as_a_persona_carries_it_into_the_first_message() {
        let backend = MockBackend::new();
        let draft = backend
            .open_dm_as(vec![UserId::new("u-farid")], Some("play".into()))
            .await
            .unwrap();
        assert_eq!(draft.status, crate::backend::DmStatus::Draft);
        assert_eq!(draft.my_persona.as_deref(), Some("play"));
        let dm = backend
            .send_first_message(UserId::new("u-farid"), "hi".into(), draft.my_persona)
            .await
            .unwrap();
        assert_eq!(dm.status, crate::backend::DmStatus::Waiting);
        assert_eq!(dm.my_persona.as_deref(), Some("play"));
    }

    #[tokio::test]
    async fn personas_are_created_listed_and_deleted() {
        let backend = MockBackend::new();
        let secret = backend
            .create_persona("work".into(), "Work me".into())
            .await
            .unwrap();
        assert!(!secret.is_empty());
        assert!(
            backend
                .create_persona("work".into(), String::new())
                .await
                .is_err()
        );
        let info = backend.security_info().await.unwrap();
        assert_eq!(info.personas.len(), 1);
        assert_eq!(info.personas[0].display_name.as_deref(), Some("Work me"));
        backend.delete_persona("work".into()).await.unwrap();
        assert!(backend.security_info().await.unwrap().personas.is_empty());
        assert!(backend.delete_persona("work".into()).await.is_err());
    }
}
