// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The seam between the UI and the protocol client.
//!
//! The UI only ever talks to a [`Backend`]. [`crate::mock::MockBackend`] implements it with
//! in-memory demo data; the real implementation (login, chat, E2EE) plugs in here later.
//! Encryption is invisible: the only trace of it is [`Delivery::Problem`], used when a message
//! cannot be decrypted or verified.

use harmony_client::chat::Limits;
use std::fmt;
use std::path::PathBuf;

use iced::futures::future::BoxFuture;
use iced::futures::stream::BoxStream;

macro_rules! id_type {
    ($($(#[$m:meta])* $name:ident),* $(,)?) => {$(
        $(#[$m])*
        #[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub String);
        impl $name {
            pub fn new(s: impl Into<String>) -> Self { Self(s.into()) }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) }
        }
        impl From<&str> for $name {
            fn from(s: &str) -> Self { Self(s.to_owned()) }
        }
    )*};
}

id_type!(
    UserId,
    CommunityId,
    CategoryId,
    ChannelId,
    MessageId,
    RoleId,
    SessionId,
    FolderId,
    ThreadId
);

/// Milliseconds since the Unix epoch.
pub type Millis = i64;

pub fn now_ms() -> Millis {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| Millis::try_from(d.as_millis()).unwrap_or(0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Presence {
    Online,
    Idle,
    Dnd,
    Offline,
}

impl Presence {
    pub fn label(self) -> &'static str {
        match self {
            Self::Online => "Online",
            Self::Idle => "Idle",
            Self::Dnd => "Do not disturb",
            Self::Offline => "Offline",
        }
    }

    /// The word for one's own choice: what others see as offline is chosen as invisible.
    pub fn own_label(self) -> &'static str {
        match self {
            Self::Offline => "Invisible",
            other => other.label(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: UserId,
    pub name: String,
    /// Federated address, e.g. `ada@example.org`.
    pub handle: String,
    pub presence: Presence,
    /// The custom status and activity (chat spec §2.19).
    pub status: crate::status::UserStatus,
    /// The id of the profile picture, if there is one (see [`Backend::load_image`]).
    pub avatar: Option<String>,
    /// An automated actor (a bot): shown with a marker.
    pub bot: bool,
    /// Set when this is a persona's face (the name and picture above are the persona's, as the
    /// reader verified them), not the root identity's.
    pub persona: Option<PersonaMark>,
}

/// The persona a [`User`] is shown as, and what the root identity looks like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonaMark {
    /// The persona ID.
    pub pid: String,
    /// The root identity's name and picture, which the persona replaces in this place.
    pub root_name: String,
    pub root_avatar: Option<String>,
}

impl User {
    /// The root identity: what is known of the actor outside the place its persona is shown.
    #[must_use]
    pub fn as_root(&self) -> Self {
        let mut u = self.clone();
        if let Some(p) = u.persona.take() {
            u.name = p.root_name;
            u.avatar = p.root_avatar;
        }
        u
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Community {
    pub id: CommunityId,
    pub name: String,
    /// The id of the icon, if there is one (see [`Backend::load_image`]).
    pub icon: Option<String>,
    /// The id of the banner shown above the channel list, if there is one.
    pub banner: Option<String>,
    /// What the community is about; empty if nobody wrote anything.
    pub description: String,
    /// The domain of the server that keeps it; empty or the account's own for the home server.
    pub host: String,
}

/// A folder in the server rail: a name and colour (both optional) around some communities.
#[derive(Debug, Clone, PartialEq)]
pub struct Folder {
    pub id: FolderId,
    pub name: Option<String>,
    /// Colour as RGB.
    pub color: Option<[u8; 3]>,
    pub communities: Vec<CommunityId>,
}

/// One place in the server rail, in the order the user arranged them.
#[derive(Debug, Clone, PartialEq)]
pub enum RailEntry {
    Community(CommunityId),
    Folder(Folder),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Role {
    pub id: RoleId,
    pub name: String,
    /// Display colour as RGB; `None` leaves names in the default colour.
    pub color: Option<[u8; 3]>,
    /// Roles are listed highest first.
    pub rank: u32,
    /// Whether members with this role get their own group in the member list.
    pub hoisted: bool,
    /// Whether anyone may mention the role (spec §2.3); otherwise it takes `MENTION_EVERYONE`.
    pub mentionable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub user: UserId,
    /// The member's roles, in no particular order; @everyone is implied.
    pub roles: Vec<RoleId>,
    /// The nickname in this community, if set: it wins over a persona's name and the profile's.
    pub nick: Option<String>,
}

/// What a channel holds (harmony-chat §2.18): a timeline, announcements, forum posts, or a voice
/// room.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChannelKind {
    #[default]
    Text,
    /// Only members with `POST_ANNOUNCEMENTS` write top-level messages.
    Announcement,
    /// No timeline: threads are the posts.
    Forum,
    /// A voice room (voice, video and screen sharing; no timeline).
    Voice,
}

impl ChannelKind {
    /// What stands before the channel's name in lists and headers.
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Text => "#",
            Self::Announcement => "!",
            Self::Forum => "\u{2261}",
            Self::Voice => "~",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    pub id: ChannelId,
    pub kind: ChannelKind,
    pub name: String,
    pub topic: String,
    pub unread: u32,
    pub mentions: u32,
    /// Slow mode in seconds, 0 for none.
    pub slowmode: u32,
    /// `@everyone` cannot see the channel (shown with a lock).
    pub private: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Category {
    pub id: CategoryId,
    pub name: String,
    pub channels: Vec<Channel>,
}

/// Everything the UI needs to show one community.
#[derive(Debug, Clone, PartialEq)]
pub struct CommunityDetail {
    pub community: Community,
    pub categories: Vec<Category>,
    /// The voice channels, in order (they are not in `categories`: no text code sees them).
    pub voice: Vec<Channel>,
    pub roles: Vec<Role>,
    pub members: Vec<Member>,
    /// Users referenced by `members`. A member who presents a persona here appears as it.
    pub users: Vec<User>,
    /// The persona (its ID) the signed-in user presents in this community.
    pub my_persona: Option<String>,
    /// What this account may do about moderation here.
    pub perms: ModPerms,
    /// Who owns the community, if known (the owner can't be moderated).
    pub owner: Option<UserId>,
    /// The community's custom emoji and stickers (harmony-chat §2.16).
    pub expressions: Expressions,
    /// The community's webhooks (for those who manage them) and the bots' slash commands.
    pub integrations: Integrations,
}

/// The picture sent with a message or reaction, for an emoji of another community.
pub use harmony_e2ee::expression::{Expression, Picture};

/// The custom emoji of one community, as usable in one channel (harmony-chat §2.16.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmojiGroup {
    pub community: CommunityId,
    pub name: String,
    /// Whether the channel is in this community.
    pub own: bool,
    /// Whether these can be used in the channel.
    pub sendable: bool,
    pub emoji: Vec<CustomEmoji>,
}

/// A custom emoji of a community. Its picture has the same id (see [`Backend::load_image`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomEmoji {
    pub id: String,
    /// `a-z0-9_`, written `:name:`.
    pub name: String,
    pub animated: bool,
}

impl CustomEmoji {
    /// The text that goes into a message or a reaction: `<:name:id>`.
    pub fn token(&self) -> String {
        format!("<:{}:{}>", self.name, self.id)
    }
}

/// A sticker of a community. Its picture has the same id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sticker {
    pub id: String,
    pub name: String,
    /// What it shows, for people who cannot see it; may be empty.
    pub description: String,
    pub animated: bool,
}

/// The emoji and stickers of one community.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Expressions {
    pub emoji: Vec<CustomEmoji>,
    pub stickers: Vec<Sticker>,
}

/// Webhooks and bot commands of one community (harmony-chat §2.20).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Integrations {
    /// Only filled for members with `MANAGE_WEBHOOKS`.
    pub webhooks: Vec<WebhookInfo>,
    /// The commands of every bot, one entry per command.
    pub commands: Vec<BotCommandInfo>,
}

/// A webhook of a community. Its secret is never kept: see [`CreatedWebhookInfo`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookInfo {
    pub id: String,
    pub community: CommunityId,
    pub channel: ChannelId,
    pub name: String,
    /// An `https` URL.
    pub avatar_url: Option<String>,
}

/// A webhook just made, with the link that posts to it, shown once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWebhookInfo {
    pub webhook: WebhookInfo,
    pub url: String,
}

/// Who a webhook message is from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookSource {
    pub id: String,
    pub name: String,
    pub avatar_url: Option<String>,
}

/// The author id of a webhook's messages.
pub const WEBHOOK_AUTHOR_PREFIX: &str = "webhook:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOptionKind {
    Text,
    Number,
    User,
    Channel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOptionInfo {
    pub name: String,
    pub description: String,
    pub kind: CommandOptionKind,
    pub required: bool,
}

/// A slash command of a bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCommandInfo {
    pub bot: UserId,
    pub name: String,
    pub description: String,
    pub options: Vec<CommandOptionInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CommandValue {
    Text(String),
    Number(f64),
}

impl CommandValue {
    /// As typed.
    pub fn shown(&self) -> String {
        match self {
            Self::Text(t) => t.clone(),
            Self::Number(n) => n.to_string(),
        }
    }
}

/// A command invocation in a message.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandUseInfo {
    pub bot: UserId,
    pub name: String,
    pub options: Vec<(String, CommandValue)>,
}

impl CommandUseInfo {
    /// The fallback text: `/name key:value ...`.
    pub fn text(&self) -> String {
        let mut parts = vec![format!("/{}", self.name)];
        parts.extend(
            self.options
                .iter()
                .map(|(k, v)| format!("{k}:{}", v.shown())),
        );
        parts.join(" ")
    }
}

/// A pinned message with the pin (harmony-chat §2.17).
#[derive(Debug, Clone, PartialEq)]
pub struct Pin {
    pub message: Message,
    pub pinned_by: UserId,
    pub pinned_at: Millis,
}

/// A thread or forum post (harmony-chat §2.18.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInfo {
    pub id: ThreadId,
    pub channel: ChannelId,
    pub name: String,
    pub owner: UserId,
    /// The channel message it started from (`None` for forum posts).
    pub origin: Option<MessageId>,
    /// Archived by a member; see [`ThreadInfo::is_archived`] for the derived state.
    pub archived: bool,
    pub locked: bool,
    pub auto_archive_minutes: u32,
    pub last_activity: Millis,
    pub last_message: Option<MessageId>,
    pub message_count: u64,
    pub created_at: Millis,
    /// The signed-in member's read position, and the mentions after it.
    pub last_read: Option<MessageId>,
    pub mention_count: u64,
}

impl ThreadInfo {
    /// Archived by a member, or by inactivity (hosts don't push the latter, §2.18.4).
    pub fn is_archived(&self, now: Millis) -> bool {
        self.archived || now - self.last_activity > Millis::from(self.auto_archive_minutes) * 60_000
    }

    /// Whether the thread has messages the member has not read.
    pub fn is_unread(&self) -> bool {
        self.last_message.is_some() && self.last_message != self.last_read
    }
}

/// What to change of a thread; `None` leaves a field alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadEdit {
    pub name: Option<String>,
    pub archived: Option<bool>,
    pub locked: Option<bool>,
}

/// Pins per channel (spec §7).
pub const MAX_PINS: usize = 50;

/// The id of the list group for channels without a category.
pub const NO_CATEGORY: &str = "-";

/// The moderation permissions of this account in one community.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct ModPerms {
    pub audit_log: bool,
    pub reports: bool,
    pub manage_community: bool,
    pub manage_channels: bool,
    pub kick: bool,
    pub ban: bool,
    /// May create, edit, order and assign roles.
    pub manage_roles: bool,
    /// Not held back by slow mode.
    pub bypass_slowmode: bool,
    /// May make, rename and delete the community's emoji and stickers.
    pub manage_expressions: bool,
    /// May pin and unpin messages (in a DM everybody may).
    pub pin_messages: bool,
    /// May delete other people's messages (`MANAGE_MESSAGES`).
    pub manage_messages: bool,
    /// May mention `@everyone` and roles that are not mentionable (`MENTION_EVERYONE`).
    pub mention_everyone: bool,
    /// Owns the community: the only one who may delete it.
    pub owner: bool,
    /// May create invites (`CREATE_INVITE`).
    pub create_invite: bool,
    /// May start threads and forum posts (`CREATE_THREADS`).
    pub create_threads: bool,
    /// May write in threads (`SEND_MESSAGES_IN_THREADS`).
    pub send_in_threads: bool,
    /// May rename, archive, lock and delete any thread (`MANAGE_THREADS`).
    pub manage_threads: bool,
    /// May write top-level messages in announcement channels (`POST_ANNOUNCEMENTS`).
    pub post_announcements: bool,
    /// May make, rename and delete webhooks (`MANAGE_WEBHOOKS`).
    pub manage_webhooks: bool,
    /// May server-mute others in voice (`MUTE_MEMBERS`).
    pub mute_members: bool,
    /// May server-deafen others in voice (`DEAFEN_MEMBERS`).
    pub deafen_members: bool,
    /// May move others between voice channels or disconnect them (`MOVE_MEMBERS`).
    pub move_members: bool,
}

impl ModPerms {
    /// Everything, for the owner and the mock.
    pub fn all() -> Self {
        Self {
            audit_log: true,
            reports: true,
            manage_community: true,
            manage_channels: true,
            kick: true,
            ban: true,
            manage_roles: true,
            bypass_slowmode: true,
            manage_expressions: true,
            pin_messages: true,
            manage_messages: true,
            mention_everyone: true,
            create_invite: true,
            owner: false,
            create_threads: true,
            send_in_threads: true,
            manage_threads: true,
            post_announcements: true,
            manage_webhooks: true,
            mute_members: true,
            deafen_members: true,
            move_members: true,
        }
    }
}

/// The permission that makes a role hold every permission (spec §2.5.1).
pub const ADMINISTRATOR: u64 = 1 << 31;

/// A role with everything the Roles tab edits (spec §2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct RoleInfo {
    pub id: RoleId,
    pub name: String,
    /// `None` for the default grey.
    pub color: Option<[u8; 3]>,
    /// Higher is above; `@everyone` is 0.
    pub position: i32,
    /// The permission bits (spec §2.5.1).
    pub permissions: u64,
    pub hoist: bool,
    pub mentionable: bool,
}

/// The settings of a role as saved from the Roles tab.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct RolePatch {
    pub name: String,
    pub color: Option<[u8; 3]>,
    pub permissions: u64,
    pub hoist: bool,
    pub mentionable: bool,
}

/// The roles of a community and where the signed-in user stands among them, which decides what
/// the UI offers (the host enforces the same rules, spec §2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleSet {
    pub community: CommunityId,
    /// Highest first, `@everyone` last.
    pub roles: Vec<RoleInfo>,
    pub owner: bool,
    /// Position of the user's highest role.
    pub position: i32,
    /// The permissions the user holds.
    pub permissions: u64,
}

impl RoleSet {
    /// `@everyone` has the ID of its community.
    pub fn is_everyone(&self, r: &RoleInfo) -> bool {
        r.id.0 == self.community.0
    }

    pub fn get(&self, id: &RoleId) -> Option<&RoleInfo> {
        self.roles.iter().find(|r| &r.id == id)
    }

    /// Only roles below the user's highest role may be touched, unless they own the community.
    pub fn can_edit(&self, r: &RoleInfo) -> bool {
        self.owner || r.position < self.position
    }

    pub fn can_move(&self, r: &RoleInfo) -> bool {
        !self.is_everyone(r) && self.can_edit(r)
    }

    /// Members can get any role they may edit, except the implicit `@everyone`.
    pub fn can_assign(&self, r: &RoleInfo) -> bool {
        self.can_move(r)
    }

    /// Only permissions the user holds may be granted.
    pub fn can_grant(&self, bit: u64) -> bool {
        self.owner || self.permissions & (ADMINISTRATOR | bit) != 0
    }

    /// The new positions when `id` moves one place up or down, or `None` if it cannot move
    /// there: it is `@everyone`, at the end of the list, or this user may not touch it or the
    /// role it trades places with.
    pub fn moved(&self, id: &RoleId, up: bool) -> Option<Vec<(RoleId, i32)>> {
        let ordered: Vec<&RoleInfo> = self.roles.iter().filter(|r| !self.is_everyone(r)).collect();
        let i = ordered.iter().position(|r| &r.id == id)?;
        let j = if up { i.checked_sub(1)? } else { i + 1 };
        let (a, b) = (*ordered.get(i)?, *ordered.get(j)?);
        (self.can_move(a) && self.can_move(b))
            .then(|| vec![(a.id.clone(), b.position), (b.id.clone(), a.position)])
    }
}

/// One line of a community's audit log.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditItem {
    pub id: String,
    /// Who did it; `system` for the host's own rules.
    pub actor: UserId,
    /// For example `member.ban`.
    pub action: String,
    /// What it was done to, as the host recorded it.
    pub target: Option<String>,
    pub reason: Option<String>,
    /// One line about what changed.
    pub detail: String,
    pub at: Millis,
}

/// A page of the audit log, newest first.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AuditPage {
    pub items: Vec<AuditItem>,
    /// The cursor of the next, older page.
    pub next: Option<String>,
}

/// An abuse report as the moderators see it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportItem {
    pub id: String,
    pub community: CommunityId,
    pub channel: ChannelId,
    /// The reported message.
    pub message: Option<MessageId>,
    pub reporter: UserId,
    /// Who wrote the reported message.
    pub author: Option<UserId>,
    /// `spam`, `harassment`, ...
    pub reason: String,
    pub comment: String,
    /// `open`, `resolved` or `dismissed`.
    pub status: String,
    /// The content rule that caught it, when a moderator's client reported it.
    pub rule: Option<String>,
    /// What the message said, from the evidence.
    pub evidence: Option<String>,
    pub created_at: Millis,
}

impl ReportItem {
    pub fn open(&self) -> bool {
        self.status == "open"
    }
}

/// What a moderator does with a report. Every one of them closes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportAction {
    Dismiss,
    /// Close it as dealt with.
    Resolve,
    DeleteMessage,
    Kick,
    Ban,
    /// Time the author out for this many seconds.
    Timeout(u64),
}

/// What a moderator does to a member from the user menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberAction {
    Kick,
    Ban,
    /// Time out for this many seconds.
    Timeout(u64),
}

/// A content rule of the community (spec §2.15b). Rules are encrypted for the members; the
/// clients enforce them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSpec {
    pub id: String,
    pub name: String,
    /// Patterns are regular expressions, not words.
    pub regex: bool,
    pub patterns: Vec<String>,
    /// Senders' clients refuse the message.
    pub block: bool,
    /// Moderators' clients report it.
    pub flag: bool,
}

/// The text of an accepted message request (harmony-chat §3.3.1), shown until the message itself
/// can be read. Unverified: plain text, nothing is loaded from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestText {
    pub from: UserId,
    pub text: String,
    pub sent_at: i64,
}

/// A direct or group conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct DmChannel {
    pub id: ChannelId,
    /// Other participants (not including the current user).
    pub participants: Vec<User>,
    /// A group conversation: it stays one when all but one have left it.
    pub group: bool,
    /// The server that keeps it, once it was listed.
    pub host: Option<String>,
    /// Name of a group DM, if it has one.
    pub name: Option<String>,
    pub unread: u32,
    pub last_activity: Millis,
    /// Whether this is a conversation, a draft with someone new or a request waiting for an
    /// answer (harmony-chat §3.3.1).
    pub status: DmStatus,
    /// Who has not accepted the request yet, as far as this app was told.
    pub pending: Vec<UserId>,
    /// The persona (its ID) the signed-in user presents in this DM.
    pub my_persona: Option<String>,
}

/// Where a direct conversation stands (harmony-chat §3.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DmStatus {
    #[default]
    Open,
    /// Not created yet: the first message creates it as a request.
    Draft,
    /// The request was sent; nothing more can be sent until the other person accepts.
    Waiting,
}

impl DmStatus {
    /// Whether the composer is closed.
    pub fn locked(self) -> bool {
        self == Self::Waiting
    }
}

/// The id prefix of a draft conversation (`draft:<address>`).
pub const DRAFT_PREFIX: &str = "draft:";

impl DmChannel {
    pub fn is_group(&self) -> bool {
        self.participants.len() > 1
    }

    pub fn title(&self) -> String {
        self.name.clone().unwrap_or_else(|| {
            self.participants
                .iter()
                .map(|u| u.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
    }
}

/// What a restore of the key backup found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restored {
    /// The keys that came back.
    pub keys: usize,
    /// The parts of the backup that could not be opened.
    pub skipped: usize,
}

impl Restored {
    /// What the user is told (the web app says the same).
    pub fn text(self) -> String {
        let Self { keys, skipped } = self;
        let done = format!(
            "Restored {keys} {}.",
            if keys == 1 { "key" } else { "keys" }
        );
        match skipped {
            0 => done,
            n => format!(
                "{done} {n} {} of the backup could not be opened, so some older messages may stay unreadable.",
                if n == 1 { "part" } else { "parts" }
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attachment {
    /// The host's id of the stored file. Until the file is sent: empty, or the backend's id
    /// for the picked file, which starts with [`PICKED`].
    pub id: String,
    pub name: String,
    pub size: u64,
    pub mime: String,
}

/// Starts the id of a picked file that is not sent yet.
pub const PICKED: &str = "picked:";

impl Attachment {
    /// Whether the host has the file, so that it can be downloaded.
    pub fn is_stored(&self) -> bool {
        !self.id.is_empty() && !self.id.starts_with(PICKED)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reaction {
    pub emoji: String,
    pub users: Vec<UserId>,
    /// What the server knows the reaction by (two may show the same emoji); `None` until an
    /// own new one is confirmed.
    pub tag: Option<String>,
    /// The pictures of an emoji from another community.
    pub pictures: Vec<Picture>,
}

/// Prefix of the stand-in ids for reacting users the backend has not named yet. The list of
/// reactions only says how many reacted, so the names are fetched when somebody asks.
pub const PLACEHOLDER_USER: &str = "someone-";

pub fn is_placeholder(user: &UserId) -> bool {
    user.0.starts_with(PLACEHOLDER_USER)
}

impl Reaction {
    /// Whether some of the users are placeholders that [`Backend::reaction_users`] can name.
    pub fn unresolved(&self) -> bool {
        self.users.iter().any(is_placeholder)
    }

    /// What tells the reaction apart: its tag, else its emoji.
    pub fn key(&self) -> &str {
        self.tag.as_deref().unwrap_or(&self.emoji)
    }

    /// Adds pictures, each once.
    pub fn add_pictures(&mut self, more: &[Picture]) {
        for p in more {
            if !self.pictures.contains(p) {
                self.pictures.push(p.clone());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReplyRef {
    pub id: MessageId,
    pub author: UserId,
    pub snippet: String,
    /// A webhook's message: not a person's, so no block hides it.
    pub webhook: bool,
}

/// Per-message delivery state. Encryption never shows up unless something is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    Sending,
    Sent,
    Failed(String),
    /// The message could not be decrypted or its sender could not be verified.
    Problem(String),
    /// The host accepted it while the author's home server could not be reached (core §11.4);
    /// it becomes `Sent` by itself once the home server confirms it.
    Unverified,
}

/// What is said about the device a message was sent from (harmony-chat §4.8.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceMark {
    /// The author never approved it.
    Unapproved,
    /// The author's server has not said so for a minute; it goes when the answer comes.
    Unchecked,
}

/// What a host allows this account while its home server cannot be reached (core §11.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostMode {
    /// Everything works.
    Normal,
    /// Read-only (restricted profile).
    Restricted,
    /// Messages can be sent but stay unverified for now (availability profile).
    Availability,
    /// Only moving messages away is possible (baseline profile).
    Baseline,
}

/// What a message says while this device lacks the keys to read it.
pub const LOCKED_TEXT: &str = "Waiting for the keys to read this message...";

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub id: MessageId,
    pub channel: ChannelId,
    pub author: UserId,
    pub content: String,
    pub timestamp: Millis,
    pub edited: bool,
    pub reply_to: Option<ReplyRef>,
    pub reactions: Vec<Reaction>,
    pub attachments: Vec<Attachment>,
    /// The pictures of emoji from other communities in `content`.
    pub emoji_pictures: Vec<Expression>,
    /// Only on what `send_message` returns: emoji that went without their picture.
    pub dropped_pictures: Vec<String>,
    pub delivery: Delivery,
    /// Set when the device it was sent from is not known to be approved. It is shown all the same.
    pub device: Option<DeviceMark>,
    /// The id of the sticker this message is (harmony-chat §2.16); `content` is then empty.
    pub sticker: Option<String>,
    /// The thread the message is in (harmony-chat §2.18.2); `None` for channel messages.
    pub thread: Option<ThreadId>,
    /// Set when a webhook posted the message (§2.20.2): `author` is then `webhook:<id>`, not a
    /// user, and the message is not encrypted.
    pub webhook: Option<WebhookSource>,
    /// Set when the message invokes a bot command (§2.20.4); `content` is the fallback text.
    pub command: Option<CommandUseInfo>,
}

/// One page of history, oldest message first.
#[derive(Debug, Clone, PartialEq)]
pub struct MessagePage {
    pub messages: Vec<Message>,
    /// Whether older messages exist before the first one in `messages`.
    pub has_more: bool,
}

/// The page of history around one message (jump to message), oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct AroundPage {
    pub messages: Vec<Message>,
    /// Whether older messages exist before the first one.
    pub has_older: bool,
    /// Whether newer messages exist after the last one.
    pub has_newer: bool,
}

/// What the id of a message that waits to be sent starts with; the rest is its `client_ref`
/// (16 random bytes, base64url).
pub const LOCAL_ID: &str = "local-";

/// A message to send. `client_id` is the id of the optimistic local copy.
#[derive(Debug, Clone)]
pub struct OutgoingMessage {
    pub channel: ChannelId,
    pub client_id: MessageId,
    pub content: String,
    pub reply_to: Option<MessageId>,
    pub attachments: Vec<Attachment>,
    /// Users the text mentions with `<@fid>` (sent as cleartext hints too, spec §2.9.2).
    pub mentions: Vec<UserId>,
    /// Roles the text mentions with `<@&id>`.
    pub roles: Vec<RoleId>,
    /// Whether the text has `@everyone`.
    pub everyone: bool,
    /// A bot command this message invokes (§2.20.4); `content` is its fallback text.
    pub command: Option<CommandUseInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Invite {
    pub code: String,
    pub community: CommunityId,
}

/// The preview's error for an invite that does not work any more.
pub const INVITE_GONE: &str = "That invite is not valid any more.";

/// What an invite link is for, as shown before anyone has signed in or joined.
#[derive(Debug, Clone, PartialEq)]
pub struct InviteInfo {
    /// A personal link that opens a DM, not a community.
    pub dm: bool,
    /// The community's name, or the inviter's.
    pub title: String,
    /// One line below it: members, or who invites.
    pub detail: String,
    /// What the community is about; empty if nobody wrote anything.
    pub description: String,
    pub members: u64,
    /// The community's ID, to tell whether the person is a member already.
    pub community: Option<CommunityId>,
    /// Whether the server lets a person without an account create one from this invite.
    pub signup_available: bool,
    /// The server the invite is on (where to sign in).
    pub server: String,
    /// The invite's page in the browser, which starts the signup.
    pub page_url: String,
    /// The community's picture, decoded, when it has one that could be fetched.
    pub icon: Option<Vec<crate::images::Decoded>>,
}

/// What joining with an invite led to.
#[derive(Debug, Clone, PartialEq)]
pub enum Joined {
    Community(Community),
    Dm(DmChannel),
}

/// A message request: somebody wants to start a conversation (harmony-chat §3.3.1). Nothing
/// of it is loaded from the sender's server, and the text is plain and unverified.
#[derive(Debug, Clone, PartialEq)]
pub struct DmRequestInfo {
    pub id: String,
    /// Who asks: the name they show and their address. Not checked until accepted.
    pub from: User,
    pub channel: ChannelId,
    /// Whether it is a group DM.
    pub group: bool,
    /// The server the conversation is on, when it is not the sender's.
    pub server: Option<String>,
    /// The first message; `None` when the sender's client could not seal one (no preview).
    pub text: Option<String>,
    pub ignored: bool,
    pub created_at: Millis,
}

/// Who may message the user without a request (harmony-chat §5.6).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DmPrivacy {
    /// `nobody` (everyone sends a request), `community` or `anyone`.
    pub dm_from: String,
    /// The community toggles that were set explicitly.
    pub communities: Vec<(CommunityId, bool)>,
}

/// A personal invite link of the signed-in user.
#[derive(Debug, Clone, PartialEq)]
pub struct DmInvite {
    pub code: String,
    pub link: String,
    pub expires_at: Option<Millis>,
    pub uses: u64,
    pub max_uses: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub id: SessionId,
    pub device: String,
    pub location: String,
    pub last_active: Millis,
    pub current: bool,
    /// The session's ID, which signing it out and reporting it lost take; `None` for one that
    /// never became active (it has no key either).
    pub session_id: Option<String>,
}

/// What became of the key of a signed-out device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRemoval {
    /// Nobody believes it any more.
    Revoked,
    /// It had no approved key.
    NoKey,
    /// Signed out, but the key still counts; tried again at every connection.
    Pending,
    /// The server is too old to take the key away.
    Unsupported,
    /// This device is not approved and may not take keys away.
    NotApproved,
}

/// Where the key backup stands after a device was lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LostBackup {
    /// There is no backup.
    None,
    /// The lost device knows the backup key, which still counts.
    Known,
    /// A new key; nothing left to do.
    Replaced,
    /// A new key, and a new way into the backup is needed.
    NeedsNewWay,
    /// This device could not look or lacks the current key, so it was left alone.
    Unchecked,
}

/// What reporting a device lost did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostReport {
    pub key: KeyRemoval,
    /// The sessions that were signed out.
    pub sessions: Vec<String>,
    pub backup: LostBackup,
}

/// A device that was approved through a lost one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedDevice {
    pub session_id: String,
    pub approved_at: Millis,
    pub current: bool,
}

/// Whether and how another server is blocked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Blocked {
    #[default]
    No,
    /// Set in the server's configuration: fixed.
    Config,
    /// By a server administrator.
    Admin,
}

/// Another server, as the administration lists it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerInfo {
    pub domain: String,
    /// Its people the home server has seen, and how many are members of communities there.
    pub people: u64,
    pub members: u64,
    pub reports: u64,
    pub last_seen: Option<Millis>,
    pub blocked: Blocked,
    /// The domain of the administrator's block that covers this server: the one to unblock.
    pub covered_by: Option<String>,
    pub note: Option<String>,
}

/// What a report is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportKind {
    Message,
    /// A reported message request.
    Request,
    Server,
}

/// The administrator's status of a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportStatus {
    Open,
    Resolved,
    Dismissed,
}

/// The community a reported message is from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedIn {
    pub id: CommunityId,
    pub name: String,
    /// The community is gone.
    pub deleted: bool,
}

/// A report in the administrator's inbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportInfo {
    pub id: String,
    pub kind: ReportKind,
    /// A reported request has none.
    pub reason: Option<String>,
    pub created: Millis,
    pub reporter: String,
    /// A reported server has none.
    pub author: Option<String>,
    /// The server of the author, or the reported one.
    pub domain: Option<String>,
    pub community: Option<ReportedIn>,
    pub status: ReportStatus,
}

/// A reported message as its author signed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedText {
    pub author: Option<String>,
    pub at: Option<Millis>,
    pub text: String,
    pub attachments: u64,
}

/// An opened report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportDetail {
    pub report: ReportInfo,
    /// The reporter's.
    pub comment: Option<String>,
    /// The administrator's, with who set the status.
    pub note: Option<String>,
    pub by: Option<String>,
    pub messages: Vec<ReportedText>,
    /// Sealed to its recipient: there is nothing to read.
    pub sealed: bool,
}

/// One page of reports; `open` counts all open ones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportPage {
    pub reports: Vec<ReportInfo>,
    pub open: u64,
    pub pages: u64,
}

/// Who closed a community, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedInfo {
    pub by: String,
    pub at: Millis,
    pub note: Option<String>,
}

/// A community as the administration lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminCommunityInfo {
    pub id: CommunityId,
    pub name: String,
    /// Empty when nobody owns it.
    pub owner: String,
    pub members: u64,
    pub reports: u64,
    pub created: Millis,
    pub closed: Option<ClosedInfo>,
}

/// One page of communities.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdminCommunityPage {
    pub communities: Vec<AdminCommunityInfo>,
    pub pages: u64,
}

/// One page of servers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerList {
    pub servers: Vec<ServerInfo>,
    pub pages: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FederationMode {
    #[default]
    Open,
    Blocklist,
    Allowlist,
}

/// A community's own choice of servers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FederationPolicy {
    pub mode: FederationMode,
    pub domains: Vec<String>,
}

/// Where a confirmation was asked for: each "Cancel" ends those of its own page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Account,
    Admin,
    /// Devices, keys and their dialogs.
    Devices,
    /// "Approve" of the new-sign-in banner and "Start fresh" of the waiting screen.
    Approval,
    /// Bots and programs; no "Cancel" of another page ends theirs.
    Automation,
}

/// What is said when no server answers at the address as it was typed.
pub fn unreachable_server(server: &str) -> String {
    format!(
        "Could not reach {}. Check the address and try again.",
        server.trim()
    )
}

/// Which device signed this one out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedOutBy {
    /// Its name, if this device saw it in the list of sessions before.
    pub name: Option<String>,
    pub at: Millis,
}

/// The key backup, as the reminder and Settings, Security show it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupInfo {
    /// There is a backup in use (old ones may exist without it).
    pub exists: bool,
    /// A passkey opens it.
    pub passkey: bool,
    pub holds_key: bool,
    pub recovery_code: bool,
    /// After a loss: nothing the user has opens the new backup.
    pub needs_new_way: bool,
    /// The new backup key has not arrived on this device.
    pub waits_for_key: bool,
    /// The server cannot take a key away, so a new backup key helps nothing.
    pub no_revocations: bool,
    /// The backup on the server is not that of the key that counts.
    pub foreign: bool,
    /// The backups whose key was replaced.
    pub old: Vec<OldBackup>,
}

/// How much of a replaced backup this device has read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OldRead {
    Unread,
    Read,
    Partly,
}

/// A key backup whose key was replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OldBackup {
    /// When its key was replaced.
    pub frozen_at: Millis,
    pub records: u64,
    pub recovery_code: bool,
    pub passkey: bool,
    /// When it is deleted; `None` while it stays.
    pub goes_at: Option<Millis>,
    /// `None`: this device lacks the old key.
    pub read: Option<OldRead>,
}

/// A way into a replaced backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OldWay {
    pub passkey: bool,
    pub added_at: Millis,
}

/// Whether this device may read the account's messages (device approval, harmony-chat §4.2.7).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Approval {
    #[default]
    Approved,
    /// Another device must approve this one, or the recovery code must be entered.
    Waiting,
}

/// A sign-in of this account on another device: the new-sign-in notice, and the approval
/// prompt while it is not approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInNotice {
    /// The chat session.
    pub session: String,
    /// What the device called itself.
    pub device: String,
    /// How it signed in, as the server tells: `browser`, `device_flow`, `new_device_link`,
    /// `admin_link`, `bot`.
    pub method: String,
    pub at: Millis,
    pub approved: bool,
}

impl SignInNotice {
    /// How it signed in, in words.
    pub fn method_label(&self) -> &'static str {
        match self.method.as_str() {
            "device_flow" => "with a code you approved on another device",
            "new_device_link" => "with a new-device link",
            "admin_link" => "with a login link a server administrator made",
            "bot" => "as a bot",
            _ => "in a browser",
        }
    }
}

/// A login link a server administrator made for this account (Settings, Sessions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminLinkInfo {
    /// The administrator.
    pub created_by: String,
    pub created_at: Millis,
    pub expires_at: Millis,
    /// Somebody signed in while it was valid.
    pub used: bool,
}

/// The state of the key backup, for the Security page of the settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecurityInfo {
    /// The server keeps an encrypted backup of the message keys.
    pub backup_exists: bool,
    /// A recovery code was made.
    pub recovery_code: bool,
    /// Other approved devices, if it could be told.
    pub other_devices: Option<usize>,
    /// The services this account offers (core §7.2), read-only.
    pub services: Vec<ServiceInfo>,
    /// The account's personas (core §8), besides the root identity.
    pub personas: Vec<PersonaInfo>,
}

/// One persona of the account (core §3.4, §8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonaInfo {
    /// The persona ID.
    pub pid: String,
    /// Its display name.
    pub display_name: Option<String>,
    /// Its bio.
    pub bio: Option<String>,
    /// Its avatar and banner (images of the account's chat provider).
    pub avatar: Option<String>,
    pub banner: Option<String>,
}

/// Where a profile page is opened: which community's roles and join date it shows, and the DM
/// whose persona choices apply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileScope {
    pub community: Option<CommunityId>,
    pub dm: Option<ChannelId>,
}

/// Everything a profile page shows (harmony-chat §2.11.2).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileView {
    /// As shown in the place the page was opened from: the persona, if one is presented there.
    pub user: User,
    /// The root identity's address, always visible.
    pub root: String,
    /// The actor's server (`Fid::host()`, with the port if there is one).
    pub server: String,
    pub banner: Option<String>,
    pub bio: Option<String>,
    /// The status line the actor set, if the client has it.
    pub custom_status: Option<String>,
    /// The signed-in user's communities the actor is in too.
    pub mutual: Vec<Community>,
    /// The actor's roles in the community the page was opened from.
    pub roles: Vec<Role>,
    /// When the actor joined that community.
    pub joined: Option<Millis>,
    /// When the account was made on its server. Only for the root profile: a persona never
    /// shows it, which would date the account behind it.
    pub created: Option<Millis>,
    /// Said when the actor's own server could not be asked, so part of the page is missing.
    pub note: Option<String>,
    /// The own page: its values, to say which of them were seen (no name where a nickname
    /// stands).
    pub mine: Option<ProfileValues>,
}

/// Values of the own profile (harmony-chat §2.11.7). `None`: not named here (not on the
/// screen, not to be changed, or nothing to ask about). An empty text: no value. The pictures are
/// image ids, the name the chosen one (empty: the account's shows).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileValues {
    pub name: Option<String>,
    pub bio: Option<String>,
    pub avatar: Option<String>,
    pub banner: Option<String>,
}

/// The signed-in user's own profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnProfile {
    /// Whose it is.
    pub address: String,
    /// The name others see.
    pub display_name: String,
    /// All four values, with those of [`OwnProfile::to_confirm`] in place.
    pub fields: ProfileValues,
    /// Values that a device put there that is signed out or cannot be checked: the user is
    /// asked about them.
    pub to_confirm: Option<ProfileValues>,
    /// What is not in `fields` cannot be seen, which does not mean that it is empty.
    pub invalid: bool,
    /// It could not be checked just now.
    pub unsure: bool,
}

/// An uploaded picture as the server serves it: what the user is shown before it is used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedPicture {
    pub id: String,
    pub bytes: Vec<u8>,
}

/// One entry of the account's service table (core §7.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceInfo {
    /// The service, for example `harmony-chat`.
    pub service: String,
    /// The server that provides it.
    pub url: String,
    /// Whether this is the primary provider (core §7.3).
    pub primary: bool,
}

/// A passkey of an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyInfo {
    pub id: String,
    pub name: String,
    /// When it was added, as the server writes it.
    pub created: String,
}

pub use harmony_client::chat::Brought;

/// Where a move of the account stands after one side's step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    /// Both sides have confirmed.
    pub active: bool,
    /// Where the new account finishes a started move, in its server's web app; `None` when that
    /// server could not be looked up.
    pub link: Option<String>,
    /// Where the data file of a started move was saved.
    pub file: Option<String>,
    /// What came along with a finished move.
    pub brought: Option<Brought>,
}

/// The signed-in user's own account at the identity provider.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountInfo {
    pub username: String,
    pub name: String,
    pub email: String,
    /// Whether the administration is open to this user.
    pub is_admin: bool,
    pub passkeys: Vec<PasskeyInfo>,
}

/// A one-time login link (and the code inside it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessLink {
    pub url: String,
    pub code: String,
    pub expires_at: Millis,
}

/// A user in the administration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdminUser {
    pub id: String,
    pub username: String,
    pub name: String,
    pub email: String,
    pub is_admin: bool,
    /// Administrator because of the server's `ADMIN_EMAIL`: the flag cannot remove it.
    pub admin_by_config: bool,
    pub disabled: bool,
    pub last_seen: Option<Millis>,
}

/// A user with their passkeys and Harmony sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdminUserDetail {
    pub user: AdminUser,
    pub passkeys: Vec<PasskeyInfo>,
    /// (session id, device, last active)
    pub sessions: Vec<(String, String, Millis)>,
}

/// A signup link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignupLinkInfo {
    pub id: String,
    pub url: String,
    pub expires: String,
    pub uses_left: u64,
}

/// The server settings of the administration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdminSettings {
    /// Whether people may sign up with a signup link.
    pub signups: bool,
    /// Whether the sign-in page offers "email me a login code".
    pub email_login_codes: bool,
    /// Whether the identity provider can send mail at all.
    pub smtp_configured: bool,
    /// Who may create communities here: `everyone` or `admins` for this server's people.
    pub local_creation: String,
    /// `nobody`, `allowlist` or `everyone` for people of other servers.
    pub foreign_creation: String,
    /// The domains `allowlist` admits, comma separated.
    pub foreign_allow: String,
}

/// Whether a community may be created on a server, and what to tell the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreationCheck {
    pub allowed: bool,
    /// Why not, or empty.
    pub note: String,
    /// The server that would host the community (the home server's domain for `None`).
    pub host: String,
}

/// An API key of a bot, without its secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotKeyInfo {
    pub id: String,
    pub name: String,
    /// The last characters of the key, to tell keys apart.
    pub hint: String,
}

/// An automated actor of the signed-in person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotInfo {
    pub id: String,
    pub username: String,
    /// `username@server`, what people see in communities.
    pub fid: String,
    pub name: String,
    pub keys: Vec<BotKeyInfo>,
}

/// A bot just made, with the secret of its first key. The secret is shown once.
#[derive(Clone, PartialEq, Eq)]
pub struct BotCreated {
    pub bot: BotInfo,
    pub secret: String,
}

impl fmt::Debug for BotCreated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BotCreated")
            .field("bot", &self.bot)
            .finish_non_exhaustive()
    }
}

/// A key just made. The secret is shown once.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyCreated {
    pub key: BotKeyInfo,
    pub secret: String,
}

impl fmt::Debug for KeyCreated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyCreated")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

/// What a new device shows so that a signed-in device can approve it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInCode {
    /// The code to type, `XXXX-XXXX`.
    pub code: String,
    /// The link inside the QR code.
    pub url: String,
    /// Seconds until the code expires.
    pub expires_in: u64,
}

/// What a typed code is for, shown before approving it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInRequest {
    /// What the new device calls itself.
    pub device: String,
    /// Seconds left to approve.
    pub expires_in: u64,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum LoginStatus {
    SignedOut,
    /// The saved session is over because another device signed this one out.
    EndedBy(SignedOutBy),
    /// Another program has this device's encryption state open: this one only closes.
    AlreadyRunning,
    /// The server of the saved session did not answer; the session stays.
    Unreachable,
    /// The saved session is encrypted and the key store does not give out its key.
    KeyStoreLocked,
    /// As `KeyStoreLocked`, but the key store is not there yet: worth asking again.
    KeyStoreAway,
    /// The server takes the session, and the certificate has run out by this computer's clock.
    ClockWrong,
    SignedIn(User),
}

/// Where another person stopped reading a channel (harmony-chat §2.10.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadReceipt {
    pub user: UserId,
    pub up_to: MessageId,
    /// When the position last moved forward.
    pub at: Option<Millis>,
}

/// Whether this person's own reading is shared (default on), and the per-DM exceptions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptSettings {
    pub send: bool,
    pub overrides: std::collections::BTreeMap<ChannelId, bool>,
}

impl Default for ReceiptSettings {
    fn default() -> Self {
        Self {
            send: true,
            overrides: std::collections::BTreeMap::new(),
        }
    }
}

/// Live updates pushed by the backend. The mock only produces some of these; the rest are
/// emitted by the real backend.
#[allow(dead_code, reason = "emitted by the real backend, handled by the UI")]
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Who can read some channel may have changed ([`Backend::channel_readers`]).
    ReadersChanged,
    MessageNew(Message),
    MessageEdited {
        channel: ChannelId,
        id: MessageId,
        /// Who signed the edit: it changes no message of anybody else.
        author: UserId,
        content: String,
        /// The pictures of emoji from other communities in `content`.
        pictures: Vec<Expression>,
        /// A mark that the edit adds. Without one the message keeps its own, until
        /// [`Event::MessageChecked`].
        device: Option<DeviceMark>,
    },
    /// Only the mark for the device of a message changes: it is no new message.
    MessageChecked {
        channel: ChannelId,
        id: MessageId,
        device: Option<DeviceMark>,
    },
    MessageDeleted {
        channel: ChannelId,
        id: MessageId,
    },
    Reaction {
        channel: ChannelId,
        id: MessageId,
        emoji: String,
        tag: Option<String>,
        /// Pictures that came with this one.
        pictures: Vec<Picture>,
        user: UserId,
        added: bool,
    },
    Typing {
        channel: ChannelId,
        user: UserId,
    },
    PresenceChanged {
        user: UserId,
        presence: Presence,
    },
    /// Someone's custom status or activity changed (also the user's own, from another device
    /// or by expiry).
    StatusChanged {
        user: UserId,
        status: crate::status::UserStatus,
    },
    /// Someone else read up to a message of a thread (`up_to: None`: they stopped sharing).
    ThreadReadReceipt {
        thread: ThreadId,
        user: UserId,
        up_to: Option<MessageId>,
    },
    /// Someone else read up to a message (`up_to: None`: they stopped sharing, drop theirs).
    ReadReceipt {
        channel: ChannelId,
        user: UserId,
        up_to: Option<MessageId>,
        at: Option<Millis>,
    },
    DeliveryChanged {
        channel: ChannelId,
        id: MessageId,
        delivery: Delivery,
    },
    /// The channel set of a community changed (created, renamed, removed).
    CommunityChanged(CommunityId),
    /// A message already shown changed as a whole, for example because it was waiting for
    /// keys and can be read now.
    MessageReplaced(Message),
    /// The host announced a message this app sent: the copy `client_id` that waits for it goes,
    /// and [`Event::MessageNew`] follows.
    MessageEcho {
        channel: ChannelId,
        client_id: MessageId,
    },
    /// This account is no longer in the community (left, kicked or banned).
    CommunityRemoved {
        community: CommunityId,
        /// `left`, `kicked`, `banned`, `closed` or `moved` (to the new account).
        reason: String,
    },
    /// A connection came back, or a new one is up: messages may have been missed, so what
    /// that server keeps should be listed again. `None` is the home server.
    Resync(Option<String>),
    /// Another server does not answer: what it keeps stays as it was until it does.
    HostUnavailable(String),
    /// A server reported as unavailable answers again.
    HostAvailable(String),
    /// The list of communities changed in a way no other event says: list it again.
    CommunitiesChanged,
    /// The user's arrangement of the server rail changed, on another device.
    RailChanged(Vec<RailEntry>),
    /// The user's pinned channels changed, on another device (all communities).
    PinnedChannelsChanged(std::collections::HashMap<CommunityId, Vec<ChannelId>>),
    /// A notification setting changed, on another device (§2.21.3).
    NotificationSettingsUpdated(crate::notif::Change),
    /// The profile picture of a user changed (`None`: removed).
    AvatarChanged {
        user: UserId,
        avatar: Option<String>,
    },
    /// The name a user's profile gives them changed.
    NameChanged {
        user: UserId,
        name: String,
    },
    /// The own profile changed, or there is something to ask about it.
    OwnProfile(Box<OwnProfile>),
    /// The list of direct conversations changed (someone started one, or one was removed).
    DmsChanged,
    /// A message request arrived or was answered elsewhere.
    DmRequestsChanged,
    /// A host changed what it allows this account because the home server cannot be reached.
    HostStatus {
        host: String,
        mode: HostMode,
    },
    /// A report was filed or changed in this community (for moderators).
    ReportsChanged(CommunityId),
    /// The people of a group DM changed: list the changes again.
    PeopleChanged(ChannelId),
    /// Something keeps these chats from sending: the notice about it, which names no chat.
    Refused {
        channels: Vec<ChannelId>,
        text: String,
    },
    /// The pins of a channel changed: list them again.
    PinsChanged(ChannelId),
    /// Voice changed (a participant, the speaking set, a picture, the connection): read
    /// [`Backend::voice_snapshot`] again.
    VoiceChanged,
    /// Something to tell the user, for example a refused command or a lost connection.
    Notice(String),
    /// The session is over (revoked, or its token no longer works): sign in again.
    SessionEnded(String),
    /// Another device signed this one out (some seconds after [`Event::SessionEnded`]).
    SignedOut(SignedOutBy),
    /// The sessions that are signed out but whose keys still count.
    SignOutsPending(Vec<String>),
    /// The key backup changed here or through another device.
    BackupChanged(BackupInfo),
    /// Another device of this account signed in.
    NewSignIn(SignInNotice),
    /// A device of this account was approved (this one, or another).
    SignInApproved(String),
    /// This device waits for approval: the code an approving device compares (§4.2.7).
    OwnVerificationCode(String),
    /// Whether this device may read changed (approved, or another device started fresh).
    ApprovalChanged(Approval),
    /// A community was deleted by its owner (this account is not in it any more).
    CommunityDeleted {
        community: CommunityId,
        name: String,
    },
    /// This account's read position in a conversation moved (maybe on another device).
    ReadElsewhere {
        channel: ChannelId,
        up_to: Option<MessageId>,
        /// The mentions that are left after this read.
        mentions: u32,
        /// The newest message of the conversation that the server told of.
        newest: Option<MessageId>,
    },
    /// A thread was started or changed (renamed, archived, locked, new message).
    ThreadChanged(ThreadInfo),
    /// A thread was deleted.
    ThreadRemoved {
        channel: ChannelId,
        thread: ThreadId,
    },
    /// The member's read position in a thread changed (on any device).
    ThreadRead {
        channel: ChannelId,
        thread: ThreadId,
        last_read: Option<MessageId>,
        mention_count: u64,
    },
    /// A webhook was made or renamed (harmony-chat §2.20.1).
    WebhookUpdated(WebhookInfo),
    /// A webhook was deleted.
    WebhookDeleted {
        community: CommunityId,
        id: String,
    },
    /// A bot's commands in a community changed (§2.20.3): all it has now.
    CommandsUpdated {
        community: CommunityId,
        bot: UserId,
        commands: Vec<BotCommandInfo>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendError(pub String);

/// The channel was private when the user wrote, and turned public before it was encrypted.
pub const THEY_ASKED: &str = "They have sent you a message request already.";

/// A new conversation, and who in a group could not be sent the request.
#[derive(Debug, Clone)]
pub struct NewGroup {
    pub dm: DmChannel,
    pub not_asked: Vec<String>,
}

pub const CHANNEL_OPENED: &str = "This channel is no longer private, so nothing was sent. \
     Send it again if everybody in the community may read it.";

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BackendError {}

pub type Result<T> = std::result::Result<T, BackendError>;
pub type Fut<'a, T> = BoxFuture<'a, Result<T>>;

/// Everything the UI asks of the protocol client. Futures are boxed so the trait stays
/// object-safe; the app holds an `Arc<dyn Backend>`.
pub trait Backend: Send + Sync + 'static {
    /// The server the sign-in screen starts with. `None` for a backend without servers.
    fn default_server(&self) -> Option<String> {
        None
    }

    /// Whether a Harmony server answers at `server`, asked before the browser is opened.
    fn check_server(&self, _server: String) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// The server the app's own update is asked of.
    fn update_server(&self) -> Option<String> {
        self.default_server()
    }

    /// Name of the profile, shown in the window title when it is not the default.
    fn profile_name(&self) -> Option<String> {
        None
    }

    // Session
    fn login_status(&self) -> Fut<'_, LoginStatus>;
    /// The user gives up the session that a locked key store holds shut: the next sign-in may
    /// take its place.
    fn abandon_old_session(&self) {}
    /// Asks the key store for the key of the saved session again; it may ask for a password.
    fn unlock_key_store(&self) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    /// Starts OIDC login in the system browser and resolves once it completes.
    fn start_login(&self, server: Option<String>) -> Fut<'_, User>;
    /// Signs this device out. What became of its key.
    fn logout(&self) -> Fut<'_, KeyRemoval>;
    /// Stops waiting for the user's confirmations in the browser ("Cancel") that were asked
    /// for on `page` (None: all of them): the requests that wait for them fail. One that was
    /// sent already goes on.
    fn cancel_confirmation(&self, _page: Option<Page>) {}
    /// "Cancel" of the sign-in that [`Self::start_login`] began, whether it is over or not:
    /// what it made is taken back.
    fn cancel_sign_in(&self) {}
    /// The app has taken the answer of [`Self::start_login`]: nothing is taken back any more.
    fn sign_in_done(&self) {}
    /// The status chosen on this computer, which the own menu shows; `None`: what others see.
    fn chosen_presence(&self) -> Option<Presence> {
        None
    }
    fn list_sessions(&self) -> Fut<'_, Vec<SessionInfo>>;
    fn revoke_session(&self, id: SessionId) -> Fut<'_, ()>;

    // Signed-out and lost devices (defaults: not available, for backends without a server)
    /// Signs another device out and takes its key away. `session` is its
    /// [`SessionInfo::session_id`].
    fn sign_out_device(&self, _session: String) -> Fut<'_, KeyRemoval> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Sessions that are signed out but whose keys still count.
    fn pending_sign_outs(&self) -> Fut<'_, Vec<String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// What was approved through these (lost) sessions.
    fn approved_through(&self, _sessions: Vec<String>) -> Fut<'_, Vec<ApprovedDevice>> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Signs the lost devices out, and those approved through them that are not in `keep`. A
    /// sensitive action: the user confirms in the browser.
    fn report_lost(&self, _sessions: Vec<String>, _keep: Vec<String>) -> Fut<'_, LostReport> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Gives the key backup a new key. A sensitive action.
    fn replace_backup_key(&self) -> Fut<'_, LostBackup> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn backup_info(&self) -> Fut<'_, BackupInfo> {
        Box::pin(async { Ok(BackupInfo::default()) })
    }
    /// Whether "Later" about there being no backup still holds on this computer.
    fn no_backup_later(&self) -> Fut<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    /// "Later" about there being no backup: nothing more about it for a week.
    fn put_off_no_backup(&self) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    /// What opens the replaced backups.
    fn old_backup_ways(&self) -> Fut<'_, Vec<OldWay>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Whether the backup may be open to a lost device, as remembered on this computer.
    fn backup_at_risk(&self) -> Fut<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    fn set_backup_at_risk(&self, _on: bool) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    // Account (defaults: not available, for backends without a server)
    /// Signs out every other device. A sensitive action: the user confirms in the browser.
    fn revoke_other_sessions(&self) -> Fut<'_, usize> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Uses the image at `path` as the community's icon.
    fn set_community_icon(&self, _community: CommunityId, _path: PathBuf) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Changes the name and description of a community (needs `manage_community`).
    fn update_community(
        &self,
        _community: CommunityId,
        _name: String,
        _description: String,
    ) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Deletes a community with its channels, messages and members (owner only).
    fn delete_community(&self, _community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Reports a message to the community's moderators. `reason` is one of `spam`, `harassment`,
    /// `illegal`, `self_harm`, `other`.
    fn report_message(
        &self,
        _channel: ChannelId,
        _id: MessageId,
        _reason: String,
        _comment: String,
    ) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn security_info(&self) -> Fut<'_, SecurityInfo> {
        Box::pin(async { Ok(SecurityInfo::default()) })
    }
    /// How many other devices of the account are approved.
    fn approved_elsewhere(&self) -> Fut<'_, usize> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Adds to the key backup what it lacks; done once the server has it.
    fn back_up_keys(&self) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Leaves a community. The owner cannot.
    fn leave_community(&self, _community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The people this account has blocked (harmony-chat §5.6).
    fn list_blocks(&self) -> Fut<'_, Vec<UserId>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn block(&self, _user: UserId) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn unblock(&self, _user: UserId) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    // Moderation
    /// A page of the audit log, `before` being the previous page's `next`.
    fn audit_log(&self, _community: CommunityId, _before: Option<String>) -> Fut<'_, AuditPage> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The reports of a community, newest first, open ones included.
    fn list_reports(&self, _community: CommunityId) -> Fut<'_, Vec<ReportItem>> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Acts on a report and closes it.
    fn act_on_report(&self, _report: ReportItem, _action: ReportAction) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Kicks, bans or times out a member, with an optional reason.
    fn moderate_member(
        &self,
        _community: CommunityId,
        _user: UserId,
        _action: MemberAction,
        _reason: Option<String>,
    ) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Sets a channel's slow mode in seconds (0 turns it off).
    fn set_slowmode(&self, _channel: ChannelId, _seconds: u32) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The content rules of a community.
    fn content_rules(&self, _community: CommunityId) -> Fut<'_, Vec<RuleSpec>> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Replaces the content rules of every channel of a community.
    fn set_content_rules(&self, _community: CommunityId, _rules: Vec<RuleSpec>) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    // Custom emoji, stickers and pins (the lists come with `community_detail`)
    /// Adds an emoji from the image at `path` (needs `MANAGE_EXPRESSIONS`). The image becomes
    /// public to everyone who can see the community.
    fn create_emoji(
        &self,
        _community: CommunityId,
        _name: String,
        _path: PathBuf,
    ) -> Fut<'_, CustomEmoji> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn rename_emoji(&self, _community: CommunityId, _id: String, _name: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn delete_emoji(&self, _community: CommunityId, _id: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn create_sticker(
        &self,
        _community: CommunityId,
        _name: String,
        _description: String,
        _path: PathBuf,
    ) -> Fut<'_, Sticker> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn update_sticker(
        &self,
        _community: CommunityId,
        _id: String,
        _name: String,
        _description: String,
    ) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn delete_sticker(&self, _community: CommunityId, _id: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Sends a sticker of the community as a message (`client_id` names the local copy).
    fn send_sticker(
        &self,
        _channel: ChannelId,
        _client_id: MessageId,
        _sticker: String,
    ) -> Fut<'_, Message> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The texts of accepted message requests whose messages cannot be read yet.
    fn request_texts(&self, _channel: ChannelId) -> Fut<'_, Vec<RequestText>> {
        Box::pin(async { Ok(vec![]) })
    }
    /// How the people of a group DM changed, the oldest first.
    fn people_changes(&self, _channel: ChannelId) -> Fut<'_, Vec<crate::calls::PeopleChange>> {
        Box::pin(async { Ok(vec![]) })
    }
    /// Why nothing can be sent in the channel or DM, if so: the line to show in it.
    fn held(&self, _channel: ChannelId) -> Fut<'_, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    /// The pinned messages of a channel or DM, newest pin first.
    fn pins(&self, _channel: ChannelId) -> Fut<'_, Vec<Pin>> {
        Box::pin(async { Ok(vec![]) })
    }
    /// Pins or unpins a message.
    fn set_pinned(&self, _channel: ChannelId, _id: MessageId, _pinned: bool) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    // Roles
    /// The roles of a community with the user's place among them (needs `MANAGE_ROLES`).
    fn roles(&self, _community: CommunityId) -> Fut<'_, RoleSet> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Creates a role below the user's own, with no permissions. Returns its ID.
    fn create_role(&self, _community: CommunityId, _name: String) -> Fut<'_, RoleId> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Saves a role's settings.
    fn save_role(&self, _community: CommunityId, _role: RoleId, _patch: RolePatch) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn delete_role(&self, _community: CommunityId, _role: RoleId) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Gives roles new positions, as from [`RoleSet::moved`].
    fn move_roles(&self, _community: CommunityId, _positions: Vec<(RoleId, i32)>) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Replaces a member's roles (`@everyone` is implicit).
    fn set_member_roles(
        &self,
        _community: CommunityId,
        _user: UserId,
        _roles: Vec<RoleId>,
    ) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Makes a recovery code for the key backup (opt-in). Returns the code, shown once.
    /// Whether this device is approved (harmony-chat §4.2.7).
    fn approval(&self) -> Fut<'_, Approval> {
        Box::pin(async { Ok(Approval::Approved) })
    }
    /// Other sessions of this account that wait for approval.
    fn waiting_sign_ins(&self) -> Fut<'_, Vec<SignInNotice>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Starts comparing codes with a waiting session; the code both devices show.
    fn start_verification(&self, _session: String) -> Fut<'_, String> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Approves another session from the prompt, after its codes were compared (a sensitive
    /// action).
    fn approve_device(&self, _session: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// "This wasn't me": ends a session of this account by its chat session.
    fn reject_sign_in(&self, _session: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Approves this device with the recovery code and restores the key backup.
    fn approve_with_recovery_code(&self, _code: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Makes this device the account's new first device (a sensitive action).
    fn start_fresh(&self, _page: Page) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Login links server administrators made for this account.
    fn admin_login_links(&self) -> Fut<'_, Vec<AdminLinkInfo>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn create_recovery_code(&self) -> Fut<'_, String> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Opens the key backup with the recovery code and restores its keys on this device, so
    /// messages it could not read before decrypt. Returns how many keys were restored.
    fn restore_from_recovery_code(&self, _code: String) -> Fut<'_, Restored> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Makes a new backup whose key is the only one that counts. The new recovery code, shown
    /// once. A sensitive action: the user confirms in the browser. Fails
    /// at a server that cannot take the old key away.
    fn remake_backup(&self) -> Fut<'_, String> {
        Box::pin(async { Err(BackendError("Not supported.".into())) })
    }
    /// Deletes the key backup. A sensitive action: the user confirms in the browser.
    fn delete_key_backup(&self) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Creates a persona (core §8). Returns its secret, which is shown once: whoever has it
    /// can read the persona's data from the home server.
    fn create_persona(&self, _pid: String, _display_name: String) -> Fut<'_, String> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Deletes a persona; its ID can be used again.
    fn delete_persona(&self, _pid: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }

    // Profiles and personas (harmony-chat §2.11)
    /// The account's personas, to choose from when joining, creating or opening a DM.
    fn personas(&self) -> Fut<'_, Vec<PersonaInfo>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// The profile page of `user`, opened from `scope`.
    fn profile_of(&self, _user: UserId, _scope: ProfileScope) -> Fut<'_, ProfileView> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The signed-in user's own profile.
    fn own_profile(&self) -> Fut<'_, OwnProfile> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The values of the own profile that the user has on the screen: an existing profile is
    /// signed once all of it was seen.
    fn own_profile_shown(&self, _shown: ProfileValues) -> Fut<'_, OwnProfile> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Changes the named values of the own profile, those the user changed and no others.
    fn save_profile(&self, _values: ProfileValues) -> Fut<'_, OwnProfile> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The user says that `values`, those of [`OwnProfile::to_confirm`] as shown, are right.
    fn confirm_profile(&self, _values: ProfileValues) -> Fut<'_, OwnProfile> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Uploads the image at `path` for the own profile; it is not used yet.
    fn upload_picture(&self, _path: PathBuf) -> Fut<'_, UploadedPicture> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Uses the image at `path` as the community's banner.
    fn set_community_banner(&self, _community: CommunityId, _path: PathBuf) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Changes a persona's name and bio, and gives the new profile to every community and DM
    /// where it is presented.
    fn edit_persona(&self, _pid: String, _display_name: String, _bio: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Uses the image at `path` as a persona's avatar, or its banner (`banner`), and gives the
    /// new profile to every community and DM where it is presented.
    fn set_persona_picture(&self, _pid: String, _banner: bool, _path: PathBuf) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Presents persona `pid` in a community (`None`: the root identity).
    fn set_community_persona(
        &self,
        _community: CommunityId,
        _persona: Option<String>,
    ) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Presents persona `pid` in a DM (`None`: the root identity).
    fn set_dm_persona(&self, _channel: ChannelId, _persona: Option<String>) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Joins with an invite and presents `persona` there.
    fn join_invite_as(&self, code: String, persona: Option<String>) -> Fut<'_, Joined> {
        Box::pin(async move {
            let joined = self.join_invite(code).await?;
            if let (Some(p), Joined::Community(c)) = (persona, &joined) {
                self.set_community_persona(c.id.clone(), Some(p)).await?;
            }
            Ok(joined)
        })
    }
    /// Creates a community (on `host`, or the home server) and presents `persona` there.
    fn create_community_as(
        &self,
        name: String,
        host: Option<String>,
        persona: Option<String>,
    ) -> Fut<'_, Community> {
        Box::pin(async move {
            let community = self.create_community_on(name, host).await?;
            if let Some(p) = persona {
                self.set_community_persona(community.id.clone(), Some(p))
                    .await?;
            }
            Ok(community)
        })
    }
    /// Opens a DM and presents `persona` in it.
    fn open_dm_as(&self, users: Vec<UserId>, persona: Option<String>) -> Fut<'_, DmChannel> {
        Box::pin(async move {
            let dm = self.open_dm(users).await?;
            if let Some(p) = persona {
                // A draft has no channel yet: its first message carries the persona.
                if dm.status == DmStatus::Draft {
                    return Ok(DmChannel {
                        pending: vec![],
                        my_persona: Some(p),
                        ..dm
                    });
                }
                self.set_dm_persona(dm.id.clone(), Some(p.clone())).await?;
                return Ok(DmChannel {
                    pending: vec![],
                    my_persona: Some(p),
                    ..dm
                });
            }
            Ok(dm)
        })
    }

    // Own account and administration (defaults: not available, for backends without a server)
    /// The own account: name, email, passkeys, and whether the administration is open.
    fn account_info(&self) -> Fut<'_, AccountInfo> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn update_profile(&self, _name: String, _email: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// A one-time link that signs in a new device (also shown as a QR code).
    fn new_device_link(&self) -> Fut<'_, AccessLink> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Cancels such a link, so that its code works no more.
    fn cancel_new_device_link(&self, _code: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// First step of "Enter a code from my other device": opens the one-time link of the
    /// pasted code or link in the browser, which signs the browser in at the identity provider.
    /// The normal [`Backend::start_login`] then finishes without a passkey.
    fn open_signin_code(&self, _server: Option<String>, _input: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Removes an own passkey. A sensitive action: the user confirms in the browser.
    fn remove_my_passkey(&self, _id: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Saves the account's data export (core §12.7) in the Downloads folder and returns its
    /// path. A sensitive action: the user confirms in the browser.
    fn export_my_data(&self) -> Fut<'_, String> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Deletes the account on the home server (core §12.5). A sensitive action: the user
    /// confirms in the browser.
    fn delete_my_account(&self) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Starts moving this account to `new_account` (an address like `alice@new.example`, an
    /// account that already exists): saves a data export (the step-up confirmation in the
    /// browser, core §6.6) and asks the home server for a redirect (core §12.2.1). The new
    /// account must still confirm ([`Backend::finish_account_move`]).
    fn start_account_move(&self, _new_account: String) -> Fut<'_, Moved> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Run as the new account: confirms the redirect from `old_account` (core §12.2.1) and,
    /// once it is active, brings the communities and roles along (chat §8.4). Calling it again
    /// tries what failed.
    fn finish_account_move(&self, _old_account: String) -> Fut<'_, Moved> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Whether the server requires a passkey and the account has none; `false` with an older
    /// server.
    fn needs_passkey(&self) -> Fut<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    /// The address `manage_passkeys` opens, when there is a session.
    fn passkeys_link(&self) -> Option<String> {
        None
    }
    /// Opens the browser to add a first passkey: with a one-time link from the server, which
    /// signs in also when the identity provider's own session has run out, else as
    /// [`Backend::manage_passkeys`]. The link is not kept, logged or shown. `Some`: what to
    /// do instead when no page was opened, or when the one that was is not enough.
    fn add_passkey(&self) -> Fut<'_, Option<&'static str>> {
        Box::pin(async move { self.manage_passkeys().await.map(|()| None) })
    }
    /// Opens the identity provider's own page, signed in, to add or rename passkeys.
    fn manage_passkeys(&self) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn admin_users(&self, _search: String) -> Fut<'_, Vec<AdminUser>> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn admin_user(&self, _id: String) -> Fut<'_, AdminUserDetail> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn admin_create_user(
        &self,
        _username: String,
        _email: String,
        _name: String,
    ) -> Fut<'_, AdminUser> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn admin_update_user(&self, _id: String, _name: String, _email: String) -> Fut<'_, AdminUser> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Disables (a sensitive action, ends their sessions) or enables a user.
    fn admin_set_disabled(&self, _id: String, _disabled: bool) -> Fut<'_, AdminUser> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Makes a user a server administrator, or removes that.
    fn admin_set_admin(&self, _id: String, _admin: bool) -> Fut<'_, AdminUser> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Deletes a user. A sensitive action.
    fn admin_delete_user(&self, _id: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// A one-time login link for a user, for example after they lost their passkey.
    fn admin_login_link(&self, _id: String) -> Fut<'_, AccessLink> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Removes a passkey of a user. A sensitive action.
    fn admin_remove_passkey(&self, _id: String, _passkey: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Ends one session of a user (a sensitive action), or all of them with `None`.
    fn admin_revoke_sessions(&self, _id: String, _session: Option<String>) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The image id of the avatar of the account at this chat address, from its own server.
    fn avatar_of_actor(&self, _fid: String) -> Fut<'_, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    fn admin_signup_links(&self) -> Fut<'_, Vec<SignupLinkInfo>> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn admin_create_signup_link(&self, _hours: u64, _uses: u64) -> Fut<'_, SignupLinkInfo> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn admin_delete_signup_link(&self, _id: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// A page of the other servers this one has dealt with, filtered by `search`.
    fn admin_servers(&self, _search: String, _page: u64) -> Fut<'_, ServerList> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Blocks a server, `subdomains`: everything under it too. A sensitive action.
    fn admin_block_server(
        &self,
        _domain: String,
        _subdomains: bool,
        _note: String,
    ) -> Fut<'_, ServerInfo> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Lifts the block on this domain. A sensitive action.
    fn admin_unblock_server(&self, _domain: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// A page of the report inbox, the open ones or the `closed` ones, newest first.
    fn admin_reports(&self, _closed: bool, _page: u64) -> Fut<'_, ReportPage> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn admin_report(&self, _kind: ReportKind, _id: String) -> Fut<'_, ReportDetail> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn admin_set_report_status(
        &self,
        _kind: ReportKind,
        _id: String,
        _status: ReportStatus,
    ) -> Fut<'_, ReportDetail> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// A page of the server's communities whose name holds `search`, most reported first.
    fn admin_communities(&self, _search: String, _page: u64) -> Fut<'_, AdminCommunityPage> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Closes a community. A sensitive action, as opening and deleting it.
    fn admin_close_community(
        &self,
        _community: CommunityId,
        _note: String,
    ) -> Fut<'_, AdminCommunityInfo> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn admin_open_community(&self, _community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Deletes a closed community for good.
    fn admin_delete_community(&self, _community: CommunityId) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Tells the administrator of one's own server about another one.
    fn report_server(&self, _domain: String, _reason: String, _comment: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Which servers' people may take part in the community.
    fn federation_policy(&self, _community: CommunityId) -> Fut<'_, FederationPolicy> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Changes it (needs `manage_community`).
    fn set_federation_policy(
        &self,
        _community: CommunityId,
        _policy: FederationPolicy,
    ) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn admin_settings(&self) -> Fut<'_, AdminSettings> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn admin_set_settings(&self, _settings: AdminSettings) -> Fut<'_, AdminSettings> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }

    // Automated actors (bots) and signing in other devices (defaults: not available)
    /// The signed-in person's bots.
    fn bots(&self) -> Fut<'_, Vec<BotInfo>> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Makes a bot with its first key. A sensitive action: the user confirms in the browser.
    fn create_bot(&self, _username: String, _name: String) -> Fut<'_, BotCreated> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Deletes a bot with its keys and sessions. A sensitive action.
    fn delete_bot(&self, _id: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Adds a key to a bot. A sensitive action.
    fn add_bot_key(&self, _id: String, _name: String) -> Fut<'_, KeyCreated> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Revokes a key of a bot. A sensitive action.
    fn delete_bot_key(&self, _id: String, _key: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Looks up the code another device shows: what is being approved.
    fn preview_sign_in(&self, _code: String) -> Fut<'_, SignInRequest> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Gives the device that shows the code a session of this account. A sensitive action.
    fn approve_sign_in(&self, _code: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Refuses the sign-in of the device that shows the code.
    fn deny_sign_in(&self, _code: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The sign-in screen's "Show a code to approve on my other device": asks the server for a code to show.
    fn start_device_sign_in(&self, _server: Option<String>) -> Fut<'_, SignInCode> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Waits until another device approved the code from [`Self::start_device_sign_in`], then
    /// signs in.
    fn finish_device_sign_in(&self) -> Fut<'_, User> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Stops waiting for an approval.
    fn cancel_device_sign_in(&self) {}

    // Server rail and pictures
    /// How the user arranged the rail: communities and folders in order. Communities the
    /// backend does not list are shown after these.
    fn load_rail(&self) -> Fut<'_, Vec<RailEntry>> {
        Box::pin(async { Ok(vec![]) })
    }
    /// Remembers the arrangement of the rail, for the user's other devices.
    fn save_rail(&self, _entries: Vec<RailEntry>) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    /// The channels the user pinned, per community, in their order.
    fn load_pinned_channels(
        &self,
    ) -> Fut<'_, std::collections::HashMap<CommunityId, Vec<ChannelId>>> {
        Box::pin(async { Ok(std::collections::HashMap::new()) })
    }
    /// Remembers the pinned channels of one community, for the user's other devices.
    fn save_pinned_channels(
        &self,
        _community: CommunityId,
        _channels: Vec<ChannelId>,
    ) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    /// Every notification setting of the user (§2.21.3).
    fn load_notification_settings(&self) -> Fut<'_, crate::notif::Settings> {
        Box::pin(async { Ok(crate::notif::Settings::default()) })
    }
    /// Changes the notification setting of a community or channel (DMs are channels). The
    /// result is the setting as it is now.
    fn set_notifications(
        &self,
        _scope: crate::notif::Scope,
        _id: String,
        _update: crate::notif::Update,
    ) -> Fut<'_, crate::notif::Setting> {
        Box::pin(async { Ok(crate::notif::Setting::default()) })
    }
    /// The bytes of a picture (avatar or icon) by id. `community` names the server that
    /// keeps it, for community icons.
    fn load_image(&self, _community: Option<CommunityId>, _id: String) -> Fut<'_, Vec<u8>> {
        Box::pin(async { Err(BackendError("No pictures here.".into())) })
    }

    // Navigation data
    fn list_communities(&self) -> Fut<'_, Vec<Community>>;
    /// The communities that are loaded now: what there is to show when
    /// [`Backend::list_communities`] fails.
    fn communities_read(&self) -> Vec<Community> {
        vec![]
    }
    /// The other servers that do not answer now. Their communities stay listed.
    fn unavailable_hosts(&self) -> Vec<String> {
        Vec::new()
    }
    fn community_detail(&self, id: CommunityId) -> Fut<'_, CommunityDetail>;
    /// Who can read the channel: the people in its encryption group now, this account included.
    /// `None` if that is not known.
    fn channel_readers(&self, _channel: ChannelId) -> Fut<'_, Option<Vec<UserId>>> {
        Box::pin(async { Ok(None) })
    }
    fn list_dms(&self) -> Fut<'_, Vec<DmChannel>>;
    /// Opens the DM with `users`. With one person who is not in a DM with the user yet, this is
    /// a draft ([`DmStatus::Draft`]): nothing is created until the first message.
    fn open_dm(&self, users: Vec<UserId>) -> Fut<'_, DmChannel>;
    /// Whether there is an account at this address (before writing to it).
    fn lookup_account(&self, _user: UserId) -> Fut<'_, crate::write::Lookup> {
        Box::pin(async { Ok(crate::write::Lookup::Found) })
    }
    /// Starts a group conversation with several people, with a name if one was given.
    fn open_group_dm(
        &self,
        users: Vec<UserId>,
        _name: Option<String>,
        persona: Option<String>,
    ) -> Fut<'_, NewGroup> {
        let dm = self.open_dm_as(users, persona);
        Box::pin(async move {
            Ok(NewGroup {
                dm: dm.await?,
                not_asked: vec![],
            })
        })
    }
    /// Sends somebody of a group who has not accepted the message request again.
    fn ask_again(&self, _channel: ChannelId, _user: UserId) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    /// Sends the first message to someone new (as `persona` if given): the DM starts as a message request and the
    /// message is sealed into it (harmony-chat §3.3.1). Returns the waiting conversation.
    fn send_first_message(
        &self,
        _to: UserId,
        _content: String,
        _persona: Option<String>,
    ) -> Fut<'_, DmChannel> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }

    // Messages
    fn load_messages(
        &self,
        channel: ChannelId,
        before: Option<MessageId>,
        limit: usize,
    ) -> Fut<'_, MessagePage>;
    /// The page of messages around `id` (§5.9.1 `around`); the page lacks `id` if it is gone.
    fn messages_around(
        &self,
        channel: ChannelId,
        id: MessageId,
        limit: usize,
    ) -> Fut<'_, AroundPage>;
    /// Returns the stored message (with its server id).
    fn send_message(&self, msg: OutgoingMessage) -> Fut<'_, Message>;
    /// The message sent as `client_id`, if it is among the newest of the channel.
    fn find_sent(&self, _channel: ChannelId, _client_id: MessageId) -> Fut<'_, Option<Message>> {
        Box::pin(async { Ok(None) })
    }
    /// Returns the ids of emoji that went without their picture.
    fn edit_message(
        &self,
        channel: ChannelId,
        id: MessageId,
        content: String,
    ) -> Fut<'_, Vec<String>>;
    fn delete_message(&self, channel: ChannelId, id: MessageId) -> Fut<'_, ()>;
    fn set_reaction(
        &self,
        channel: ChannelId,
        id: MessageId,
        emoji: String,
        tag: Option<String>,
        added: bool,
    ) -> Fut<'_, Vec<String>>;
    /// The custom emoji of all communities, for choosing one in `channel`.
    fn usable_emoji(&self, _channel: ChannelId) -> Fut<'_, Vec<EmojiGroup>> {
        Box::pin(async { Ok(vec![]) })
    }
    /// The picture of an emoji from another community, from what came with a message of
    /// `channel`. The emoji's community is never asked.
    fn emoji_image(
        &self,
        _channel: ChannelId,
        _id: String,
        _pictures: Vec<Picture>,
    ) -> Fut<'_, Vec<u8>> {
        Box::pin(async { Err(BackendError("No pictures here.".into())) })
    }
    /// What the server that hosts `channel` takes. Ask for every file: a changed setting
    /// arrives when the server is reached again.
    fn file_limits(&self, _channel: &ChannelId) -> Limits {
        Limits::default()
    }
    /// Reads a file for a message of a conversation whose server has `limits`.
    fn upload_attachment(&self, path: PathBuf, limits: Limits) -> Fut<'_, Attachment>;
    /// The same for something that is no file yet, such as a pasted picture.
    fn upload_bytes(&self, name: String, data: Vec<u8>, limits: Limits) -> Fut<'_, Attachment>;
    /// Drops a file made by [`Backend::upload_attachment`] that will not be sent.
    fn forget_upload(&self, _attachment: &Attachment) {}
    /// Downloads and decrypts the file of a message's attachment.
    fn download_attachment(&self, attachment: Attachment) -> Fut<'_, Vec<u8>>;
    /// Who reacted to a message with the reaction `key` ([`Reaction::key`]).
    fn reaction_users(
        &self,
        channel: ChannelId,
        id: MessageId,
        emoji: String,
    ) -> Fut<'_, Vec<User>>;

    // Ephemeral state
    /// The community the user is looking at, or `None` at home. Servers send typing and
    /// presence updates only for the community in view.
    fn focus(&self, _community: Option<CommunityId>) {}
    fn send_typing(&self, channel: ChannelId) -> Fut<'_, ()>;
    fn set_presence(&self, presence: Presence) -> Fut<'_, ()>;
    /// The user's own custom status and activity.
    fn load_status(&self) -> Fut<'_, crate::status::UserStatus>;
    /// Sets the user's custom status and activity as a whole (a part that is `None` is cleared).
    /// Returns what the host stored.
    fn set_status(&self, status: crate::status::UserStatus) -> Fut<'_, crate::status::UserStatus>;
    fn mark_read(&self, channel: ChannelId, up_to: MessageId) -> Fut<'_, ()>;
    /// Where the others stopped reading in a channel (the host leaves out people who opted out).
    fn load_read_receipts(&self, _channel: ChannelId) -> Fut<'_, Vec<ReadReceipt>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn receipt_settings(&self) -> Fut<'_, ReceiptSettings> {
        Box::pin(async { Ok(ReceiptSettings::default()) })
    }
    /// Turns sharing of the user's own reading on or off.
    fn set_receipts(&self, _send: bool) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    /// Overrides the setting for one DM (`None` removes the override).
    fn set_dm_receipts(&self, _channel: ChannelId, _send: Option<bool>) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    // Communities
    fn create_community(&self, name: String) -> Fut<'_, Community>;
    /// Creates a community on `host` (a domain) instead of the home server; `None` is the home
    /// server. The host's advertised policy is checked first.
    fn create_community_on(&self, name: String, host: Option<String>) -> Fut<'_, Community> {
        match host {
            None => self.create_community(name),
            Some(_) => Box::pin(async { Err(BackendError("Not available here.".into())) }),
        }
    }
    /// Whether this user may create a community on `host` (`None`: the home server), asked of
    /// the host before anything is typed in.
    fn creation_check(&self, _host: Option<String>) -> Fut<'_, CreationCheck> {
        Box::pin(async {
            Ok(CreationCheck {
                allowed: true,
                note: String::new(),
                host: String::new(),
            })
        })
    }
    fn create_channel(
        &self,
        community: CommunityId,
        category: Option<CategoryId>,
        name: String,
        topic: String,
    ) -> Fut<'_, Channel>;
    /// A new, empty category (harmony-chat §2.4).
    fn create_category(&self, _community: CommunityId, _name: String) -> Fut<'_, Category> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Renames a channel or a category.
    fn rename_channel(&self, _id: String, _name: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Sets the order of the channels and categories and the category of each channel.
    fn set_channel_layout(
        &self,
        _community: CommunityId,
        _placements: Vec<crate::chanlayout::Placement>,
    ) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Sets the order of the voice channels, which keep their categories.
    fn set_voice_order(&self, _community: CommunityId, _ids: Vec<ChannelId>) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The overwrites of a channel or category and its sync with the category (spec §2.5.3).
    fn channel_perms(
        &self,
        _community: CommunityId,
        _id: String,
    ) -> Fut<'_, crate::chanperms::ChannelPerms> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Saves new overwrites and/or the sync setting of a channel in one call.
    fn set_channel_perms(&self, _id: String, _patch: crate::chanperms::Patch) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Deletes a channel or a category; the channels of a category lose their category.
    fn delete_channel(&self, _id: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn create_invite(&self, community: CommunityId) -> Fut<'_, Invite>;
    fn accept_invite(&self, code: String) -> Fut<'_, Community>;
    /// Looks at an invite link or code without being signed in. `server` is where a bare code
    /// is looked up (a link names its own server).
    fn preview_invite(&self, _input: String, _server: Option<String>) -> Fut<'_, InviteInfo> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The names of the signed-in server (its domain and where it is reached), by which its
    /// invite links are known.
    fn home_hosts(&self) -> Vec<String> {
        Vec::new()
    }
    /// Joins with a community invite or opens the DM of a personal one.
    fn join_invite(&self, code: String) -> Fut<'_, Joined> {
        Box::pin(async move { self.accept_invite(code).await.map(Joined::Community) })
    }
    /// A new personal invite link: whoever opens it can start a DM with the user.
    fn create_dm_invite(&self) -> Fut<'_, DmInvite> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn list_dm_invites(&self) -> Fut<'_, Vec<DmInvite>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn revoke_dm_invite(&self, _code: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The message requests (harmony-chat §3.3.1), newest last.
    fn list_dm_requests(&self) -> Fut<'_, Vec<DmRequestInfo>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Accepts a request: the conversation opens.
    fn accept_dm_request(&self, _id: String) -> Fut<'_, DmChannel> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Ignores a request: it stays listed, silently.
    fn ignore_dm_request(&self, _id: String, _ignored: bool) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Blocks the sender, and reports the request if `report`.
    fn block_dm_request(&self, _id: String, _report: bool) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn dm_privacy(&self) -> Fut<'_, DmPrivacy> {
        Box::pin(async { Ok(DmPrivacy::default()) })
    }
    fn set_dm_from(&self, _value: String) -> Fut<'_, DmPrivacy> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Whether members of a community may message the user without a request.
    fn set_community_dms(&self, _id: CommunityId, _allow: Option<bool>) -> Fut<'_, DmPrivacy> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Opens an address in the system browser.
    fn open_url(&self, _url: String) {}

    /// Live events. Called once; the stream lives as long as the app.
    // Threads, forums and announcements (harmony-chat §2.18)
    /// The threads of a channel, newest activity first (archived ones included).
    /// A page of the channel's threads, newest activity first; `before` is the last activity
    /// of the oldest thread already known.
    fn threads(&self, _channel: ChannelId, _before: Option<Millis>) -> Fut<'_, Vec<ThreadInfo>> {
        Box::pin(async { Ok(vec![]) })
    }
    /// Starts a thread from a message of the channel.
    fn start_thread(
        &self,
        _channel: ChannelId,
        _message: MessageId,
        _name: String,
    ) -> Fut<'_, ThreadInfo> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Posts to a forum channel: the title and the first message. `client_id` names the post
    /// like a message's ([`LOCAL_ID`]).
    fn create_forum_post(
        &self,
        _channel: ChannelId,
        _client_id: MessageId,
        _title: String,
        _content: String,
    ) -> Fut<'_, ThreadInfo> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// The messages of a thread, oldest first; `before` pages back.
    fn thread_messages(
        &self,
        _channel: ChannelId,
        _thread: ThreadId,
        _before: Option<MessageId>,
    ) -> Fut<'_, MessagePage> {
        Box::pin(async {
            Ok(MessagePage {
                messages: vec![],
                has_more: false,
            })
        })
    }
    /// Sends a message to a thread: text, files made by `upload_attachment`, mention hints and
    /// an optional command, as in a channel (`reply_to` is not used).
    fn send_thread_message(&self, _thread: ThreadId, _msg: OutgoingMessage) -> Fut<'_, Message> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Renames, archives or locks a thread.
    fn update_thread(
        &self,
        _channel: ChannelId,
        _thread: ThreadId,
        _edit: ThreadEdit,
    ) -> Fut<'_, ThreadInfo> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn delete_thread(&self, _channel: ChannelId, _thread: ThreadId) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    /// Where the others stopped reading a thread (the same receipts as channels).
    fn thread_read_positions(
        &self,
        _channel: ChannelId,
        _thread: ThreadId,
    ) -> Fut<'_, Vec<ReadReceipt>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn mark_thread_read(
        &self,
        _channel: ChannelId,
        _thread: ThreadId,
        _up_to: MessageId,
    ) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    /// Creates a channel of a kind (text, announcement, forum or voice).
    fn create_channel_kind(
        &self,
        community: CommunityId,
        category: Option<CategoryId>,
        name: String,
        topic: String,
        _kind: ChannelKind,
    ) -> Fut<'_, Channel> {
        self.create_channel(community, category, name, topic)
    }
    /// Makes a webhook for a text channel (needs `MANAGE_WEBHOOKS`). The link in the answer is
    /// the only time its secret is shown.
    fn create_webhook(
        &self,
        _community: CommunityId,
        _channel: ChannelId,
        _name: String,
        _avatar_url: Option<String>,
    ) -> Fut<'_, CreatedWebhookInfo> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn rename_webhook(
        &self,
        _community: CommunityId,
        _id: String,
        _name: String,
    ) -> Fut<'_, WebhookInfo> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn delete_webhook(&self, _community: CommunityId, _id: String) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Not available here.".into())) })
    }
    fn events(&self) -> BoxStream<'static, Event>;

    // ---- voice and video (harmony-voice) -----------------------------------------------

    /// Declines the ring of the call in a DM (harmony-voice §3.3).
    fn call_decline(&self, _channel: ChannelId) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// The ended calls of a DM, newest first (§3.4).
    fn call_records(&self, _channel: ChannelId) -> Fut<'_, Vec<crate::calls::CallInfo>> {
        Box::pin(async { Ok(vec![]) })
    }

    /// Screenshot and test hooks of the mock (`HARMONY_MOCK_OPEN`): `call-ring` and `call-record`.
    fn call_hook(&self, _name: &str) {}

    /// Starts or stops the ring sound of incoming calls.
    fn ring_sound(&self, _on: bool) {}

    /// Whether this backend can place calls at all.
    fn voice_available(&self) -> bool {
        false
    }

    /// Everything the UI shows of voice now.
    fn voice_snapshot(&self) -> crate::voice::VoiceSnapshot {
        crate::voice::VoiceSnapshot::default()
    }

    /// Joins a voice channel (leaving the one this device is in).
    fn voice_join(&self, _channel: ChannelId) -> Fut<'_, ()> {
        Box::pin(async { Err(BackendError("Voice is not available here.".to_owned())) })
    }

    fn voice_leave(&self) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Mutes or deafens this device (deafening mutes too).
    fn voice_set_self(&self, _mute: bool, _deaf: bool) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn voice_camera(&self, _on: bool) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Starts a screen share (the system's picker asks what to share) or stops it.
    fn voice_screen(&self, _on: bool, _audio: bool) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// The simulcast layer wanted for each received tile (by tile id).
    fn voice_subscribe(&self, _choices: Vec<(String, crate::voice::Layer)>) {}

    /// Server-mutes or server-deafens someone in a voice channel.
    fn voice_moderate(
        &self,
        _channel: ChannelId,
        _user: UserId,
        _mute: Option<bool>,
        _deaf: Option<bool>,
    ) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn voice_move(&self, _channel: ChannelId, _user: UserId, _to: ChannelId) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn voice_disconnect(&self, _channel: ChannelId, _user: UserId) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// The microphones, cameras and speakers to choose from.
    fn voice_devices(&self) -> Fut<'_, crate::voice::DeviceLists> {
        Box::pin(async { Ok(crate::voice::DeviceLists::default()) })
    }

    /// Takes effect at once for the speakers and the microphone, and with the next camera start.
    /// `ticket` numbers the choices in the order the user made them: the newest one wins, whatever
    /// order they run in. The answer says what the call really has now.
    fn voice_set_devices(
        &self,
        chosen: crate::voice::ChosenDevices,
        _ticket: u64,
    ) -> Fut<'_, crate::voice::DeviceSwitch> {
        Box::pin(async move {
            Ok(crate::voice::DeviceSwitch {
                in_use: chosen,
                error: None,
            })
        })
    }

    /// Volume (0 to 1.5) and mute of the screen audio received from `connection`.
    fn voice_screen_volume(&self, _connection: String, _volume: f32, _muted: bool) {}
}
