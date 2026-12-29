// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Pure mappings from the SDK's types to the UI's. No I/O here.

use std::collections::{BTreeMap, HashMap, HashSet};

use harmony_client::chat as sdk;
use harmony_e2ee::Verification;

use crate::backend::{
    Attachment, BotCommandInfo, Category, CategoryId, Channel, ChannelId, ChannelKind,
    CommandOptionInfo, CommandOptionKind, CommandUseInfo, CommandValue, Community, CommunityDetail,
    CommunityId, Delivery, DeviceMark, DmChannel, FederationMode, FederationPolicy, Member,
    Message, MessageId, Millis, ModPerms, NO_CATEGORY, PersonaMark, Presence, Reaction, ReplyRef,
    Role, RoleId, ThreadId, ThreadInfo, User, UserId, WebhookInfo, WebhookSource,
};
use crate::chanperms::{Kind, Overwrite};
use crate::status::{Activity, ActivityKind, CustomStatus, StatusEmoji, UserStatus};

/// `ada` of `ada@example.org`.
pub fn local_part(fid: &str) -> &str {
    fid.split('@').next().unwrap_or(fid)
}

/// Looks up what is known about people.
#[derive(Debug, Default, Clone)]
pub struct People {
    pub names: HashMap<String, String>,
    pub presence: HashMap<String, Presence>,
    /// Custom status and activity (only of people who are not offline).
    pub statuses: HashMap<String, UserStatus>,
    /// The picture ids of people who have one.
    pub avatars: HashMap<String, String>,
    /// The automated actors (bots).
    pub bots: HashSet<String>,
}

/// A persona a reader verified (chat spec §2.11.4): what to show in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonaShown {
    pub pid: String,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
}

impl PersonaShown {
    /// A persona that could not be checked: there is one, and nothing is known to show of it.
    pub fn unchecked() -> Self {
        Self {
            pid: String::new(),
            display_name: None,
            avatar: None,
        }
    }

    pub fn is_unchecked(&self) -> bool {
        self.pid.is_empty()
    }
}

/// The verified personas of a place (a community or a DM), by the FID of who presents them.
pub type Personas = HashMap<String, PersonaShown>;

/// `user` as it appears where `shown` is presented: the persona's name (its ID when it has no
/// name: nothing is borrowed from the root profile) and picture. The root's stay in the mark.
pub fn as_persona(user: User, shown: Option<&PersonaShown>) -> User {
    let Some(p) = shown else { return user };
    let name = if p.is_unchecked() {
        local_part(&user.handle).to_owned()
    } else {
        p.display_name.clone().unwrap_or_else(|| p.pid.clone())
    };
    User {
        name,
        avatar: p.avatar.clone(),
        persona: Some(PersonaMark {
            pid: p.pid.clone(),
            root_name: user.name.clone(),
            root_avatar: user.avatar.clone(),
        }),
        ..user
    }
}

impl People {
    /// What the checked profile of `fid` says now; what it has no more is forgotten.
    pub fn learned(&mut self, fid: &str, name: String, avatar: Option<String>) {
        self.names.insert(fid.to_owned(), name);
        match avatar {
            Some(a) => self.avatars.insert(fid.to_owned(), a),
            None => self.avatars.remove(fid),
        };
    }

    pub fn user(&self, fid: &str) -> User {
        User {
            id: UserId::new(fid),
            name: self
                .names
                .get(fid)
                .filter(|n| !n.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| local_part(fid).to_owned()),
            handle: fid.to_owned(),
            presence: self.presence.get(fid).copied().unwrap_or(Presence::Offline),
            status: self.statuses.get(fid).cloned().unwrap_or_default(),
            avatar: self.avatars.get(fid).cloned(),
            bot: self.bots.contains(fid),
            persona: None,
        }
    }
}

pub fn presence_from(status: &str) -> Presence {
    match status {
        "online" => Presence::Online,
        "idle" => Presence::Idle,
        "dnd" => Presence::Dnd,
        _ => Presence::Offline,
    }
}

/// Whether `s` is an id as the servers make them.
fn is_ulid(s: &str) -> bool {
    s.len() == 26 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The status the SDK reports as the UI's.
pub fn status_from(
    custom: Option<&sdk::CustomStatus>,
    activity: Option<&sdk::Activity>,
    host: Option<&str>,
) -> UserStatus {
    UserStatus {
        custom: custom.map(|c| CustomStatus {
            emoji: c.emoji.as_ref().map(|e| match e {
                sdk::StatusEmoji::Unicode(u) => StatusEmoji::Unicode(u.clone()),
                sdk::StatusEmoji::Custom {
                    community_id,
                    id,
                    name,
                } if is_ulid(community_id) && is_ulid(id) => StatusEmoji::Custom {
                    community: community_id.clone(),
                    id: id.clone(),
                    name: name.clone(),
                    host: host.filter(|h| !h.is_empty()).map(str::to_owned),
                },
                // Nothing is fetched for what names no community.
                sdk::StatusEmoji::Custom { name, .. } => StatusEmoji::Unicode(format!(":{name}:")),
            }),
            text: c.text.clone().unwrap_or_default(),
            expires_at: c.expires_at,
        }),
        activity: activity.map(|a| Activity {
            kind: match a.kind {
                sdk::ActivityKind::Playing => ActivityKind::Playing,
                sdk::ActivityKind::Listening => ActivityKind::Listening,
                sdk::ActivityKind::Watching => ActivityKind::Watching,
                sdk::ActivityKind::WorkingOn => ActivityKind::WorkingOn,
            },
            text: a.text.clone(),
        }),
    }
}

/// What to send to set the whole status (a part that is `None` clears it).
pub fn status_update(s: &UserStatus) -> sdk::StatusUpdate {
    let custom = s.custom.as_ref().map(|c| sdk::CustomStatus {
        emoji: c.emoji.as_ref().map(|e| match e {
            StatusEmoji::Unicode(u) => sdk::StatusEmoji::Unicode(u.clone()),
            StatusEmoji::Custom {
                community,
                id,
                name,
                ..
            } => sdk::StatusEmoji::Custom {
                community_id: community.clone(),
                id: id.clone(),
                name: name.clone(),
            },
        }),
        text: Some(c.text.clone()).filter(|t| !t.is_empty()),
        expires_at: c.expires_at,
    });
    let activity = s.activity.as_ref().map(|a| sdk::Activity {
        kind: match a.kind {
            ActivityKind::Playing => sdk::ActivityKind::Playing,
            ActivityKind::Listening => sdk::ActivityKind::Listening,
            ActivityKind::Watching => sdk::ActivityKind::Watching,
            ActivityKind::WorkingOn => sdk::ActivityKind::WorkingOn,
        },
        text: a.text.clone(),
    });
    sdk::StatusUpdate::default()
        .custom(custom)
        .activity(activity)
}

pub fn presence_to_status(p: Presence) -> &'static str {
    match p {
        Presence::Online => "online",
        Presence::Idle => "idle",
        Presence::Dnd => "dnd",
        Presence::Offline => "invisible",
    }
}

/// A role colour; 0 means none, as in the API.
fn rgb(color: Option<u32>) -> Option<[u8; 3]> {
    let [_, r, g, b] = color.filter(|c| *c != 0)?.to_be_bytes();
    Some([r, g, b])
}

/// Unread and mention counts from the account's read states: a channel with a newer message
/// than the last one read counts as one unread. The SDK does not count messages.
pub fn counts<'a>(
    channels: impl IntoIterator<Item = &'a sdk::Channel>,
    states: &[sdk::ReadState],
) -> Counts {
    let mut out = Counts::new();
    for c in channels {
        let state = states.iter().find(|s| s.channel_id == c.id);
        let read = state.and_then(|s| s.last_read_id.as_deref());
        let unread = u32::from(
            c.last_message_id
                .as_deref()
                .is_some_and(|last| read.is_none_or(|r| r < last)),
        );
        let mentions = state.map_or(0, |s| u32::try_from(s.mention_count).unwrap_or(u32::MAX));
        if unread > 0 || mentions > 0 {
            out.insert(
                c.id.clone(),
                (unread.max(u32::from(mentions > 0)), mentions),
            );
        }
    }
    out
}

pub fn millis(ts: u64) -> Millis {
    Millis::try_from(ts).unwrap_or(Millis::MAX)
}

pub fn community(c: &sdk::Community) -> Community {
    Community {
        id: CommunityId::new(&c.id),
        name: c.name.clone(),
        icon: c.icon.clone(),
        banner: c.banner.clone(),
        description: c.description.clone().unwrap_or_default(),
        host: c.host.clone(),
    }
}

/// A server that says nothing has no policy: everyone.
pub fn federation_policy(p: Option<&sdk::FederationPolicy>) -> FederationPolicy {
    p.map_or_else(FederationPolicy::default, |p| FederationPolicy {
        mode: match p.mode.as_str() {
            "blocklist" => FederationMode::Blocklist,
            "allowlist" => FederationMode::Allowlist,
            _ => FederationMode::Open,
        },
        domains: p.domains.clone(),
    })
}

pub fn sdk_federation_policy(p: &FederationPolicy) -> sdk::FederationPolicy {
    sdk::FederationPolicy {
        mode: match p.mode {
            FederationMode::Open => "open",
            FederationMode::Blocklist => "blocklist",
            FederationMode::Allowlist => "allowlist",
        }
        .to_owned(),
        domains: p.domains.clone(),
    }
}

pub fn role(r: &sdk::Role) -> Role {
    Role {
        id: RoleId::new(&r.id),
        name: r.name.clone(),
        color: rgb(r.color),
        rank: u32::try_from(r.position.max(0)).unwrap_or(0),
        hoisted: r.hoist,
        mentionable: r.mentionable,
    }
}

/// Channel read state: how many unread and how many mentions, by channel id.
pub type Counts = HashMap<String, (u32, u32)>;

fn is_text(kind: &str) -> bool {
    matches!(kind, "text" | "announcement" | "forum")
}

pub fn channel_kind(kind: &str) -> ChannelKind {
    match kind {
        "announcement" => ChannelKind::Announcement,
        "forum" => ChannelKind::Forum,
        "voice" => ChannelKind::Voice,
        _ => ChannelKind::Text,
    }
}

/// The overwrites as the dialog edits them; ones with unknown bits or types are kept out.
pub fn overwrites(list: &[sdk::Overwrite]) -> Vec<Overwrite> {
    list.iter()
        .filter_map(|o| {
            let kind = match o.kind.as_str() {
                "role" => Kind::Role,
                "member" => Kind::Member,
                _ => return None,
            };
            Some(Overwrite {
                kind,
                id: o.id.clone(),
                allow: o.allow.parse().unwrap_or(0),
                deny: o.deny.parse().unwrap_or(0),
            })
        })
        .collect()
}

/// The overwrites for the host (spec §2.5.3: bitsets are strings).
pub fn overwrites_json(list: &[Overwrite]) -> serde_json::Value {
    list.iter()
        .map(|o| {
            serde_json::json!({
                "type": if o.kind == Kind::Role { "role" } else { "member" },
                "id": o.id,
                "allow": o.allow.to_string(),
                "deny": o.deny.to_string(),
            })
        })
        .collect::<Vec<_>>()
        .into()
}

/// The line in a chat in which nothing can be sent: why, and what can be done.
pub fn held_line(fid: &str, mine: bool, reason: harmony_e2ee::HoldReason) -> String {
    use harmony_e2ee::HoldReason;
    let why = match reason {
        HoldReason::NotInDm => format!(
            "{fid} can read this direct message without being part of it. Sending works again \
             when they are removed; if it stays, do not use this chat"
        ),
        HoldReason::NotMember => format!(
            "{fid} can read it, but the server says they are not a member. Sending works again \
             when they are removed; if it stays, tell an admin of the community"
        ),
        HoldReason::Unchecked => format!(
            "{fid}'s server does not answer, so their device cannot be checked. Sending works \
             again when it does"
        ),
        _ if mine => format!(
            "A sign-in on your account ({fid}) that you did not approve can read it. Approve or \
             remove it in the settings"
        ),
        _ => format!(
            "{fid} has a device here that they did not approve. Sending works again when {fid} \
             approves or removes it"
        ),
    };
    format!("Nothing can be sent here. {why}.")
}

/// Why nothing is sent in an encrypted chat, or in the call there (`in_call`), because of a device
/// of `fid` (`mine`: of this account). The library goes on by itself when it is resolved.
pub fn refused_text(
    fid: &str,
    mine: bool,
    reason: harmony_e2ee::HoldReason,
    in_call: bool,
) -> String {
    let mut text = if reason == harmony_e2ee::HoldReason::NotInDm {
        format!(
            "{fid} is in the encrypted group of a DM without being in the DM. Nothing is sent \
             there until they are removed."
        )
    } else if reason == harmony_e2ee::HoldReason::NotMember {
        format!(
            "{fid} can read encrypted chats of a community, but the server says they are not a \
             member. Nothing is sent there until they are removed."
        )
    } else if reason == harmony_e2ee::HoldReason::Unchecked {
        format!(
            "Cannot check {fid}'s device, their server does not answer. Nothing is sent there \
             until it does."
        )
    } else if mine {
        "A sign-in on your account that you did not approve is in an encrypted chat. Nothing is \
         sent there until you approve it or it is removed. Check your devices in the settings."
            .to_owned()
    } else {
        format!(
            "{fid} has a device in an encrypted chat that they did not approve. Nothing is sent \
             there until they approve it or it is removed."
        )
    };
    if in_call {
        text.push_str(" Your call sends no sound or picture until then.");
    }
    text
}

/// The voice channels of a community, in order.
pub fn voice_channels(channels: &[sdk::Channel]) -> Vec<Channel> {
    let mut v: Vec<&sdk::Channel> = channels.iter().filter(|c| c.kind == "voice").collect();
    v.sort_by(|a, b| (a.position, &a.id).cmp(&(b.position, &b.id)));
    v.into_iter()
        .map(|c| Channel {
            id: ChannelId::new(&c.id),
            kind: ChannelKind::Text,
            name: c.name.clone().unwrap_or_else(|| "voice".to_owned()),
            topic: String::new(),
            unread: 0,
            mentions: 0,
            slowmode: 0,
            private: c.private,
        })
        .collect()
}

/// The categories of a community with their text channels, in order. Voice channels are left
/// out: voice is not built yet.
pub fn categories(channels: &[sdk::Channel], counts: &Counts) -> Vec<Category> {
    let mut by_position = channels.to_vec();
    by_position.sort_by(|a, b| (a.position, &a.id).cmp(&(b.position, &b.id)));
    let ui = |c: &sdk::Channel| {
        let (unread, mentions) = counts.get(&c.id).copied().unwrap_or((0, 0));
        Channel {
            id: ChannelId::new(&c.id),
            kind: channel_kind(&c.kind),
            name: c.name.clone().unwrap_or_else(|| "channel".to_owned()),
            topic: c.topic.clone().unwrap_or_default(),
            unread,
            mentions,
            slowmode: c.slowmode_seconds,
            private: c.private,
        }
    };
    let mut loose = Vec::new();
    let mut grouped: BTreeMap<String, Vec<Channel>> = BTreeMap::new();
    let known: Vec<&str> = by_position
        .iter()
        .filter(|c| c.kind == "category")
        .map(|c| c.id.as_str())
        .collect();
    for c in by_position.iter().filter(|c| is_text(&c.kind)) {
        match c.parent_id.as_deref().filter(|p| known.contains(p)) {
            Some(p) => grouped.entry(p.to_owned()).or_default().push(ui(c)),
            None => loose.push(ui(c)),
        }
    }
    let mut out = Vec::new();
    if !loose.is_empty() {
        out.push(Category {
            id: CategoryId::new(NO_CATEGORY),
            name: "Channels".to_owned(),
            channels: loose,
        });
    }
    for cat in by_position.iter().filter(|c| c.kind == "category") {
        out.push(Category {
            id: CategoryId::new(&cat.id),
            name: cat.name.clone().unwrap_or_else(|| "Category".to_owned()),
            channels: grouped.remove(&cat.id).unwrap_or_default(),
        });
    }
    out
}

/// Everything the UI shows of one community, with nobody presenting a persona.
#[cfg(test)]
pub fn detail(
    view: &sdk::CommunityView,
    members: &[sdk::Member],
    people: &People,
    counts: &Counts,
) -> CommunityDetail {
    detail_as(view, members, people, counts, "", &Personas::new())
}

/// Everything the UI shows of one community. `personas` are the verified ones of its members;
/// `me` is the signed-in user.
pub fn detail_as(
    view: &sdk::CommunityView,
    members: &[sdk::Member],
    people: &People,
    counts: &Counts,
    me: &str,
    personas: &Personas,
) -> CommunityDetail {
    let mut roles: Vec<Role> = view.roles.iter().map(role).collect();
    roles.sort_by_key(|r| std::cmp::Reverse(r.rank));
    let ui_members: Vec<Member> = members
        .iter()
        .map(|m| Member {
            user: UserId::new(&m.fid),
            roles: m
                .roles
                .iter()
                .filter(|id| roles.iter().any(|r| r.id.0 == **id))
                .map(RoleId::new)
                .collect(),
            nick: m.nick.clone().filter(|n| !n.trim().is_empty()),
        })
        .collect();
    CommunityDetail {
        community: community(&view.community),
        categories: categories(&view.channels, counts),
        voice: voice_channels(&view.channels),
        roles,
        users: members
            .iter()
            .map(|m| as_persona(people.user(&m.fid), personas.get(&m.fid)))
            .collect(),
        members: ui_members,
        my_persona: members
            .iter()
            .find(|m| m.fid == me)
            .and_then(|m| m.persona.as_ref())
            .map(|c| c.statement().pid().to_string()),
        perms: perms(view),
        owner: Some(UserId::new(&view.community.owner)),
        expressions: crate::backend::Expressions::default(),
        integrations: crate::backend::Integrations::default(),
    }
}

const MANAGE_MESSAGES: u64 = 1 << 7;
const MANAGE_CHANNELS: u64 = 1 << 8;
const CREATE_INVITE: u64 = 1 << 10;
const MANAGE_ROLES: u64 = 1 << 9;
const MANAGE_COMMUNITY: u64 = 1 << 11;
const MANAGE_EXPRESSIONS: u64 = 1 << 24;
const MANAGE_WEBHOOKS: u64 = 1 << 30;
const PIN_MESSAGES: u64 = 1 << 25;
const KICK_MEMBERS: u64 = 1 << 12;
const BAN_MEMBERS: u64 = 1 << 13;
const MODERATE_REPORTS: u64 = 1 << 16;
const VIEW_AUDIT_LOG: u64 = 1 << 17;
const MENTION_EVERYONE: u64 = 1 << 6;
const MUTE_MEMBERS: u64 = 1 << 21;
const DEAFEN_MEMBERS: u64 = 1 << 22;
const MOVE_MEMBERS: u64 = 1 << 23;
const CREATE_THREADS: u64 = 1 << 26;
const SEND_MESSAGES_IN_THREADS: u64 = 1 << 27;
const MANAGE_THREADS: u64 = 1 << 28;
const POST_ANNOUNCEMENTS: u64 = 1 << 29;
const ADMINISTRATOR: u64 = 1 << 31;

/// What the caller may do about moderation in a community: the owner and administrators
/// may everything; others have the bits of `@everyone` (whose ID is the community's) and of
/// their roles (spec §2.5.1). Channel overwrites are not looked at: they only matter for the
/// bypass of slow mode, which the host decides anyway.
pub fn perms(view: &sdk::CommunityView) -> ModPerms {
    let Some(me) = &view.me else {
        return ModPerms::default();
    };
    let bits = view
        .roles
        .iter()
        .filter(|r| r.id == view.community.id || me.roles.contains(&r.id))
        .filter_map(|r| r.permissions.parse::<u64>().ok())
        .fold(0, |a, b| a | b);
    let owner = view.community.owner == me.fid;
    if owner || bits & ADMINISTRATOR != 0 {
        return ModPerms {
            owner,
            ..ModPerms::all()
        };
    }
    let has = |bit: u64| bits & bit != 0;
    ModPerms {
        audit_log: has(VIEW_AUDIT_LOG),
        reports: has(MODERATE_REPORTS),
        manage_community: has(MANAGE_COMMUNITY),
        manage_channels: has(MANAGE_CHANNELS),
        kick: has(KICK_MEMBERS),
        ban: has(BAN_MEMBERS),
        manage_roles: has(MANAGE_ROLES),
        bypass_slowmode: has(MANAGE_MESSAGES) || has(MANAGE_CHANNELS),
        manage_expressions: has(MANAGE_EXPRESSIONS),
        // Moderators who can delete messages may pin them too (spec §2.17).
        pin_messages: has(PIN_MESSAGES) || has(MANAGE_MESSAGES),
        manage_messages: has(MANAGE_MESSAGES),
        mention_everyone: has(MENTION_EVERYONE),
        create_invite: has(CREATE_INVITE),
        owner: false,
        create_threads: has(CREATE_THREADS),
        send_in_threads: has(SEND_MESSAGES_IN_THREADS),
        manage_threads: has(MANAGE_THREADS),
        post_announcements: has(POST_ANNOUNCEMENTS),
        manage_webhooks: has(MANAGE_WEBHOOKS),
        mute_members: has(MUTE_MEMBERS),
        deafen_members: has(DEAFEN_MEMBERS),
        move_members: has(MOVE_MEMBERS),
    }
}

/// A DM as the UI lists it. `me` is left out of the participants.
#[cfg(test)]
pub fn dm(channel: &sdk::Channel, me: &str, people: &People, counts: &Counts) -> DmChannel {
    dm_as(channel, me, people, counts, &Personas::new())
}

/// Keeps who is known to be in the DM, and who has yet to accept, when the news about it does
/// not say (older servers leave the list out in some answers).
pub fn keep_people(known: Option<&sdk::Channel>, news: &mut sdk::Channel) {
    let pair = news.kind == "dm" && news.recipients.as_ref().is_some_and(|r| r.len() == 2);
    if let Some(known) = known.filter(|k| k.pending_recipients.is_some())
        && news.pending_recipients.is_none()
    {
        news.pending_recipients
            .clone_from(&known.pending_recipients);
        if !pair {
            news.recipients.clone_from(&known.recipients);
        }
    }
}

/// When the message with this id was made: the first ten characters of a ULID are the time.
fn made_at(id: &str) -> Option<Millis> {
    if !is_ulid(id) {
        return None;
    }
    id.bytes().take(10).try_fold(0, |ms: Millis, b| {
        let digit = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ"
            .iter()
            .position(|c| *c == b.to_ascii_uppercase())?;
        ms.checked_mul(32)?
            .checked_add(Millis::try_from(digit).ok()?)
    })
}

/// A DM with the verified personas of its participants.
pub fn dm_as(
    channel: &sdk::Channel,
    me: &str,
    people: &People,
    counts: &Counts,
    personas: &Personas,
) -> DmChannel {
    DmChannel {
        host: Some(channel.host.clone()).filter(|h| !h.is_empty()),
        id: ChannelId::new(&channel.id),
        participants: channel
            .recipients
            .iter()
            .flatten()
            .filter(|f| f.as_str() != me)
            .map(|f| as_persona(people.user(f), personas.get(f.as_str())))
            .collect(),
        group: channel.kind == "group_dm",
        name: channel.name.clone().filter(|n| !n.trim().is_empty()),
        unread: counts.get(&channel.id).map_or(0, |c| c.0),
        last_activity: (channel.last_message_id.as_deref())
            .and_then(made_at)
            .unwrap_or_else(|| millis(channel.created_at)),
        // The creator of a one-to-one request waits until the other person accepts.
        status: if channel.kind == "dm" && !channel.request && !channel.pending().is_empty() {
            crate::backend::DmStatus::Waiting
        } else {
            crate::backend::DmStatus::Open
        },
        pending: channel
            .pending()
            .iter()
            .filter(|f| f.as_str() != me)
            .map(UserId::new)
            .collect(),
        my_persona: channel
            .personas
            .get(me)
            .map(|c| c.statement().pid().to_string()),
    }
}

/// A message request as the UI lists it. The name is what the sender wrote or their server
/// said: nothing is fetched from the sender's server for it (spec §3.3.1).
pub fn dm_request(r: &sdk::DmRequest) -> crate::backend::DmRequestInfo {
    crate::backend::DmRequestInfo {
        id: r.id.clone(),
        from: User {
            id: UserId::new(&r.from),
            name: r
                .display_name
                .clone()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| local_part(&r.from).to_owned()),
            handle: r.from.clone(),
            presence: Presence::Offline,
            status: crate::status::UserStatus::default(),
            avatar: None,
            bot: false,
            persona: None,
        },
        channel: ChannelId::new(&r.channel_id),
        group: r.channel_type == "group_dm",
        server: (r.host != r.from.rsplit('@').next().unwrap_or_default()).then(|| r.host.clone()),
        text: r
            .message
            .as_ref()
            .map(|m| m.text.clone())
            .filter(|t| !t.trim().is_empty()),
        ignored: r.ignored,
        created_at: millis(r.created_at),
    }
}

/// The DM settings as the UI shows them.
pub fn privacy(s: &sdk::DmSettings) -> crate::backend::DmPrivacy {
    crate::backend::DmPrivacy {
        dm_from: s.dm_from.clone(),
        communities: s
            .communities
            .iter()
            .map(|(id, allow)| (CommunityId::new(id), *allow))
            .collect(),
    }
}

/// The text of a message and how it was delivered. A message that cannot be read yet or is
/// invalid says so, and nothing else about encryption ever shows.
pub fn content(content: &sdk::MessageContent) -> (String, Delivery) {
    match content {
        sdk::MessageContent::Ready(body) => (body.text.clone(), Delivery::Sent),
        sdk::MessageContent::Pending(_) => (
            crate::backend::LOCKED_TEXT.to_owned(),
            Delivery::Problem(
                "This message cannot be read yet. It appears once this device has the keys."
                    .to_owned(),
            ),
        ),
        sdk::MessageContent::Rejected(why) => (
            "This message could not be verified.".to_owned(),
            Delivery::Problem(why.clone()),
        ),
    }
}

pub fn attachment(a: &harmony_e2ee::attachment::AttachmentRef) -> Attachment {
    Attachment {
        id: a.id.clone(),
        name: crate::files::shown_name(&a.name),
        size: a.size,
        mime: a.mime.clone(),
    }
}

/// Reactions the UI can show: the SDK only tells how many reacted and whether this actor did,
/// so the others are anonymous placeholders. Reactions whose emoji is not readable are left out.
pub fn reactions(list: &[sdk::Reaction], me: &str) -> Vec<Reaction> {
    list.iter()
        .filter_map(|r| {
            let emoji = r.emoji.clone()?;
            let mut users = Vec::new();
            if r.me {
                users.push(UserId::new(me));
            }
            let others = r.count.saturating_sub(u64::from(r.me));
            users.extend((0..others).map(|i| UserId::new(format!("someone-{}-{i}", r.tag))));
            (!users.is_empty()).then(|| Reaction {
                emoji,
                users,
                tag: Some(r.tag.clone()),
                pictures: r.pictures.clone(),
            })
        })
        .collect()
}

/// What a message says about its device. While the answer is awaited it says nothing.
pub fn device_mark(verification: Verification) -> Option<DeviceMark> {
    match verification {
        Verification::Unapproved => Some(DeviceMark::Unapproved),
        Verification::ApprovalUnanswered => Some(DeviceMark::Unchecked),
        _ => None,
    }
}

pub fn message(m: &sdk::Message, me: &str, reply_to: Option<ReplyRef>) -> Message {
    let (text, mut delivery) = content(&m.content);
    if delivery == Delivery::Sent && m.host_verification == sdk::HostVerification::Degraded {
        delivery = Delivery::Unverified;
    }
    let attachments = match &m.content {
        sdk::MessageContent::Ready(b) => b.attachments.iter().map(attachment).collect(),
        _ => Vec::new(),
    };
    Message {
        id: MessageId::new(&m.id),
        channel: ChannelId::new(&m.channel_id),
        author: UserId::new(&m.author),
        content: text,
        timestamp: millis(m.created_at),
        edited: m.edited,
        reply_to,
        reactions: reactions(&m.reactions, me),
        attachments,
        emoji_pictures: match &m.content {
            sdk::MessageContent::Ready(b) => b.expressions.clone(),
            _ => vec![],
        },
        dropped_pictures: m.dropped_pictures.clone(),
        delivery,
        device: match &m.content {
            sdk::MessageContent::Ready(b) if b.webhook.is_none() => device_mark(b.verification),
            _ => None,
        },
        sticker: match &m.content {
            sdk::MessageContent::Ready(b) => b.sticker.clone(),
            _ => None,
        },
        thread: m.thread_id.as_deref().map(ThreadId::new),
        webhook: match &m.content {
            sdk::MessageContent::Ready(b) => b.webhook.as_ref().map(webhook_source),
            _ => None,
        },
        command: match &m.content {
            sdk::MessageContent::Ready(b) => b.command.as_ref().map(command_use),
            _ => None,
        },
    }
}

/// Who a webhook message is from.
pub fn webhook_source(w: &sdk::WebhookSource) -> WebhookSource {
    WebhookSource {
        id: w.id.clone(),
        name: w.name.clone(),
        avatar_url: w.avatar_url.clone(),
    }
}

/// A command invocation of a message. Options that are not text or numbers (they are strings,
/// numbers, FIDs or channel ids on the wire) are shown as the JSON they came as.
pub fn command_use(c: &sdk::CommandUse) -> CommandUseInfo {
    CommandUseInfo {
        bot: UserId::new(&c.bot),
        name: c.name.clone(),
        options: c
            .options
            .iter()
            .map(|(k, v)| {
                let value = match v {
                    serde_json::Value::String(s) => CommandValue::Text(s.clone()),
                    serde_json::Value::Number(n) => {
                        CommandValue::Number(n.as_f64().unwrap_or_default())
                    }
                    other => CommandValue::Text(other.to_string()),
                };
                (k.clone(), value)
            })
            .collect(),
    }
}

/// The wire form of a command invocation, to send.
/// The wire draft of an outgoing message, with its files already uploaded.
pub fn draft(
    msg: crate::backend::OutgoingMessage,
    attachments: Vec<harmony_e2ee::attachment::AttachmentRef>,
) -> sdk::MessageDraft {
    sdk::MessageDraft {
        client_ref: client_ref_of(&msg.client_id),
        command: msg.command.as_ref().map(command_wire),
        text: msg.content,
        reply_to: msg.reply_to.map(|m| m.0),
        attachments,
        mentions: sdk::Mentions {
            users: msg.mentions.iter().map(|u| u.0.clone()).collect(),
            roles: msg.roles.iter().map(|r| r.0.clone()).collect(),
            everyone: msg.everyone,
        },
        ..sdk::MessageDraft::default()
    }
}

/// The name a message with this local id is sent under, so that trying again does not post it
/// twice; none for an id that holds no name the host would take.
pub(super) fn client_ref_of(local: &crate::backend::MessageId) -> Option<String> {
    local
        .0
        .strip_prefix(crate::backend::LOCAL_ID)
        .filter(|name| harmony_e2ee::B64::decode(name).is_some_and(|b| b.len() == 16))
        .map(str::to_owned)
}

pub fn command_wire(c: &CommandUseInfo) -> sdk::CommandUse {
    sdk::CommandUse {
        bot: c.bot.0.clone(),
        name: c.name.clone(),
        options: c
            .options
            .iter()
            .map(|(k, v)| {
                let value = match v {
                    CommandValue::Text(t) => serde_json::Value::String(t.clone()),
                    CommandValue::Number(n) => serde_json::json!(n),
                };
                (k.clone(), value)
            })
            .collect(),
    }
}

pub fn webhook(w: &sdk::Webhook) -> WebhookInfo {
    WebhookInfo {
        id: w.id.clone(),
        community: CommunityId::new(&w.community_id),
        channel: ChannelId::new(&w.channel_id),
        name: w.name.clone(),
        avatar_url: w.avatar_url.clone(),
    }
}

/// The commands of the bots, one entry per command.
pub fn bot_commands(bot: &str, list: &[sdk::BotCommand]) -> Vec<BotCommandInfo> {
    list.iter()
        .map(|c| BotCommandInfo {
            bot: UserId::new(bot),
            name: c.name.clone(),
            description: c.description.clone(),
            options: c
                .options
                .iter()
                .map(|o| CommandOptionInfo {
                    name: o.name.clone(),
                    description: o.description.clone(),
                    kind: match o.kind {
                        sdk::OptionKind::String => CommandOptionKind::Text,
                        sdk::OptionKind::Number => CommandOptionKind::Number,
                        sdk::OptionKind::User => CommandOptionKind::User,
                        sdk::OptionKind::Channel => CommandOptionKind::Channel,
                    },
                    required: o.required,
                })
                .collect(),
        })
        .collect()
}

/// A thread as the UI shows it.
pub fn thread(t: &sdk::Thread) -> ThreadInfo {
    ThreadInfo {
        id: ThreadId::new(&t.id),
        channel: ChannelId::new(&t.channel_id),
        name: t.name.clone(),
        owner: UserId::new(&t.owner),
        origin: t.origin_message_id.as_deref().map(MessageId::new),
        archived: t.archived,
        locked: t.locked,
        auto_archive_minutes: t.auto_archive_minutes,
        last_activity: millis(t.last_activity_at),
        last_message: t.last_message_id.as_deref().map(MessageId::new),
        message_count: t.message_count,
        created_at: millis(t.created_at),
        last_read: t.last_read_id.as_deref().map(MessageId::new),
        mention_count: t.mention_count,
    }
}

/// The id of the message this one replies to.
pub fn reply_id(m: &sdk::Message) -> Option<String> {
    match &m.content {
        sdk::MessageContent::Ready(b) => b.reply_to.clone(),
        _ => None,
    }
}

/// This device's approval (harmony-chat §4.2.7); a device of an actor without a root is
/// approved as soon as it publishes one, so it does not wait.
pub fn approval(status: harmony_e2ee::ApprovalStatus) -> crate::backend::Approval {
    match status {
        harmony_e2ee::ApprovalStatus::Waiting => crate::backend::Approval::Waiting,
        _ => crate::backend::Approval::Approved,
    }
}

pub fn sign_in(s: sdk::SignIn) -> crate::backend::SignInNotice {
    crate::backend::SignInNotice {
        session: s.session_id,
        device: s.client_hint.unwrap_or_else(|| "Unknown device".to_owned()),
        method: s.sign_in_method,
        at: millis(s.signed_in_at),
        approved: s.approved,
    }
}

fn level_from(l: Option<sdk::NotificationLevel>) -> Option<crate::notif::Level> {
    use crate::notif::Level;
    l.map(|l| match l {
        sdk::NotificationLevel::All => Level::All,
        sdk::NotificationLevel::Mentions => Level::Mentions,
        sdk::NotificationLevel::None => Level::None,
    })
}

fn level_to(l: crate::notif::Level) -> sdk::NotificationLevel {
    use crate::notif::Level;
    match l {
        Level::All => sdk::NotificationLevel::All,
        Level::Mentions => sdk::NotificationLevel::Mentions,
        Level::None => sdk::NotificationLevel::None,
    }
}

pub fn notif_setting(s: &sdk::NotificationSetting) -> crate::notif::Setting {
    crate::notif::Setting {
        level: level_from(s.level),
        muted_until: s.muted_until,
    }
}

pub fn notif_settings(all: &sdk::NotificationSettings) -> crate::notif::Settings {
    crate::notif::Settings {
        communities: all
            .communities
            .iter()
            .filter_map(|s| Some((s.community_id.clone()?, notif_setting(s))))
            .collect(),
        channels: all
            .channels
            .iter()
            .filter_map(|s| Some((s.channel_id.clone()?, notif_setting(s))))
            .collect(),
    }
}

pub fn notif_change(c: &sdk::NotificationSettingChange) -> crate::notif::Change {
    crate::notif::Change {
        scope: if c.scope == "community" {
            crate::notif::Scope::Community
        } else {
            crate::notif::Scope::Channel
        },
        id: c.id.clone(),
        setting: crate::notif::Setting {
            level: level_from(c.level),
            muted_until: c.muted_until,
        },
    }
}

pub fn notif_update(u: &crate::notif::Update) -> sdk::NotificationUpdate {
    let mut out = sdk::NotificationUpdate::default();
    if let Some(l) = u.level {
        out = out.level(l.map(level_to));
    }
    if let Some(m) = u.muted_until {
        out = out.muted_until(m);
    }
    out
}

/// The people whose presence `host` told before, of which its new `ready` says anew: those of
/// its domain, or for the home server everybody but the people of the `others` servers that
/// stayed connected. Not this account, whose status is its own.
pub fn stale_presences(
    known: &HashMap<String, Presence>,
    me: &str,
    host: &str,
    home: bool,
    others: &HashSet<String>,
) -> Vec<String> {
    known
        .keys()
        .filter(|fid| {
            let domain = fid.rsplit_once('@').map_or("", |(_, d)| d);
            *fid != me
                && if home {
                    !others.contains(domain)
                } else {
                    domain == host
                }
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use harmony_client::chat::{Mentions, MessageBody, Pending};

    use super::*;

    #[test]
    fn a_request_names_the_server_when_it_is_not_the_senders() {
        let request = |host: &str| sdk::DmRequest {
            id: "q1".into(),
            from: "bob@b.example".into(),
            host: host.into(),
            channel_id: "d1".into(),
            channel_type: "group_dm".into(),
            created_at: 9,
            ignored: false,
            display_name: None,
            avatar: None,
            message: None,
        };
        assert_eq!(
            dm_request(&request("third.example")).server.as_deref(),
            Some("third.example")
        );
        assert_eq!(dm_request(&request("b.example")).server, None);
    }

    fn ch(id: &str, kind: &str, name: &str, parent: Option<&str>, position: i32) -> sdk::Channel {
        serde_json::from_value(serde_json::json!({
            "id": id, "type": kind, "name": name, "parent_id": parent, "position": position,
            "community_id": "c1", "host": "x.org"
        }))
        .unwrap()
    }

    fn view() -> sdk::CommunityView {
        serde_json::from_value(serde_json::json!({
            "community": { "id": "c1", "host": "x.org", "name": "Club", "owner": "ada@x.org" },
            "channels": [
                { "id": "k1", "type": "category", "name": "Text", "position": 0 },
                { "id": "t2", "type": "text", "name": "random", "parent_id": "k1", "position": 2 },
                { "id": "t1", "type": "text", "name": "general", "parent_id": "k1", "position": 1 },
                { "id": "v1", "type": "voice", "name": "Lounge", "parent_id": "k1", "position": 3 },
                { "id": "t3", "type": "text", "name": "lost", "parent_id": "gone", "position": 0 }
            ],
            "roles": [
                { "id": "r0", "community_id": "c1", "name": "Admin", "color": 16711680,
                  "position": 5, "permissions": "0", "hoist": true },
                { "id": "r1", "community_id": "c1", "name": "Mod", "position": 3, "permissions": "0" }
            ]
        }))
        .unwrap()
    }

    fn member(fid: &str, roles: &[&str]) -> sdk::Member {
        serde_json::from_value(serde_json::json!({
            "community_id": "c1", "fid": fid, "roles": roles
        }))
        .unwrap()
    }

    #[test]
    fn a_draft_carries_the_name_of_its_local_copy() {
        let out = crate::backend::OutgoingMessage {
            channel: ChannelId::new("c"),
            client_id: crate::backend::MessageId::new("local-AAECAwQFBgcICQoLDA0ODw"),
            content: "x".into(),
            reply_to: None,
            attachments: vec![],
            mentions: vec![],
            roles: vec![],
            everyone: false,
            command: None,
        };
        assert_eq!(
            draft(out, vec![]).client_ref.as_deref(),
            Some("AAECAwQFBgcICQoLDA0ODw")
        );
    }

    #[test]
    fn channels_group_by_category_in_order_and_voice_is_left_out() {
        let cats = categories(&view().channels, &Counts::new());
        let names: Vec<_> = cats
            .iter()
            .map(|c| {
                (
                    c.name.as_str(),
                    c.channels
                        .iter()
                        .map(|x| x.name.as_str())
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(
            names,
            [
                ("Channels", vec!["lost"]),
                ("Text", vec!["general", "random"])
            ]
        );
    }

    #[test]
    fn unread_counts_come_from_the_read_state() {
        let counts = Counts::from([("t1".to_owned(), (3, 1))]);
        let cats = categories(&view().channels, &counts);
        let general = &cats[1].channels[0];
        assert_eq!((general.unread, general.mentions), (3, 1));
    }

    const ULID: &str = "01J8ZQ4X9K7M3N5P2R6S8T0V1W";

    #[test]
    fn a_status_emoji_keeps_its_host_and_one_without_ids_is_only_its_name() {
        let of = |community: &str| {
            let custom = sdk::CustomStatus {
                emoji: Some(sdk::StatusEmoji::Custom {
                    community_id: community.into(),
                    id: ULID.into(),
                    name: "dog".into(),
                }),
                text: None,
                expires_at: None,
            };
            status_from(Some(&custom), None, Some("b.example"))
                .custom
                .unwrap()
                .emoji
        };
        assert_eq!(
            of(ULID),
            Some(StatusEmoji::Custom {
                community: ULID.into(),
                id: ULID.into(),
                name: "dog".into(),
                host: Some("b.example".into()),
            })
        );
        assert_eq!(
            of("evil.example"),
            Some(StatusEmoji::Unicode(":dog:".into()))
        );
    }

    #[test]
    fn sdk_status_maps_to_the_ui_status_and_back() {
        let custom = sdk::CustomStatus {
            emoji: Some(sdk::StatusEmoji::Custom {
                community_id: ULID.into(),
                id: ULID.into(),
                name: "party".into(),
            }),
            text: Some("Out".into()),
            expires_at: Some(42),
        };
        let activity = sdk::Activity {
            kind: sdk::ActivityKind::WorkingOn,
            text: "Harmony".into(),
        };
        let s = status_from(Some(&custom), Some(&activity), None);
        let c = s.custom.as_ref().unwrap();
        assert_eq!((c.text.as_str(), c.expires_at), ("Out", Some(42)));
        assert_eq!(c.emoji.as_ref().unwrap().glyph(), ":party:");
        assert_eq!(s.activity.as_ref().unwrap().line(), "Working on Harmony");
        let update = status_update(&s);
        let expected = sdk::StatusUpdate::default()
            .custom(Some(custom))
            .activity(Some(activity));
        assert_eq!(update, expected);
        // No custom text is no `text` on the wire; an empty status clears both parts.
        assert_eq!(status_from(None, None, None), UserStatus::default());
        assert_eq!(
            status_update(&UserStatus::default()),
            sdk::StatusUpdate::default().custom(None).activity(None)
        );
    }

    #[test]
    fn a_profile_learned_again_without_a_picture_loses_the_old_one() {
        let mut people = People::default();
        people.learned("ada@x.org", "Ada".into(), Some("pic".into()));
        people.learned("ada@x.org", String::new(), None);
        assert_eq!(people.user("ada@x.org").avatar, None);
        assert_eq!(people.user("ada@x.org").name, "ada");
    }

    #[test]
    fn people_carry_their_status_into_users() {
        let mut people = People::default();
        people.statuses.insert(
            "ada@x.org".into(),
            status_from(
                Some(&sdk::CustomStatus {
                    emoji: None,
                    text: Some("Hi".into()),
                    expires_at: None,
                }),
                None,
                None,
            ),
        );
        assert_eq!(
            people.user("ada@x.org").status.parts(0),
            Some((None, "Hi".to_owned()))
        );
        assert_eq!(people.user("bob@x.org").status, UserStatus::default());
    }

    #[test]
    fn a_new_ready_replaces_what_was_known_of_that_host() {
        let known = |fids: &[&str]| {
            fids.iter()
                .map(|f| ((*f).to_owned(), Presence::Online))
                .collect::<HashMap<_, _>>()
        };
        let cache = known(&["me@a.org", "bob@a.org", "carol@b.org", "dan@c.org"]);
        let mut gone = stale_presences(&cache, "me@a.org", "b.org", false, &HashSet::new());
        assert_eq!(gone, ["carol@b.org"]);
        // The home server's: all but what another connected server said.
        let others = HashSet::from(["b.org".to_owned()]);
        gone = stale_presences(&cache, "me@a.org", "a.org", true, &others);
        gone.sort();
        assert_eq!(gone, ["bob@a.org", "dan@c.org"]);
    }

    #[test]
    fn members_get_their_highest_role_and_a_fallback_role() {
        let people = People {
            names: HashMap::from([("ada@x.org".to_owned(), "Ada L".to_owned())]),
            presence: HashMap::from([("ada@x.org".to_owned(), Presence::Online)]),
            ..People::default()
        };
        let d = detail(
            &view(),
            &[member("ada@x.org", &["r1", "r0"]), member("bob@x.org", &[])],
            &people,
            &Counts::new(),
        );
        assert_eq!(
            d.members[0].roles,
            ["r1".into(), "r0".into()],
            "every known role"
        );
        assert!(d.members[1].roles.is_empty());
        assert_eq!(d.roles[0].id.0, "r0", "highest first");
        assert_eq!(d.roles[0].color, Some([255, 0, 0]));
        assert_eq!(d.roles[1].color, None, "no colour set");
        assert!(d.roles[0].hoisted);
        assert_eq!(d.users[0].name, "Ada L");
        assert_eq!(d.users[0].presence, Presence::Online);
        assert_eq!(d.users[1].name, "bob", "falls back to the local part");
        assert_eq!(d.users[1].handle, "bob@x.org");
    }

    fn shown(pid: &str, name: Option<&str>) -> PersonaShown {
        PersonaShown {
            pid: pid.to_owned(),
            display_name: name.map(str::to_owned),
            avatar: Some(format!("{pid}-pic")),
        }
    }

    #[test]
    fn a_persona_replaces_the_name_and_picture_where_it_is_presented() {
        let people = People {
            names: HashMap::from([("ada@x.org".to_owned(), "Ada L".to_owned())]),
            avatars: HashMap::from([("ada@x.org".to_owned(), "root-pic".to_owned())]),
            bots: HashSet::from(["bob@x.org".to_owned()]),
            ..People::default()
        };
        let personas =
            Personas::from([("ada@x.org".to_owned(), shown("work", Some("Ada (work)")))]);
        let d = detail_as(
            &view(),
            &[member("ada@x.org", &[]), member("bob@x.org", &[])],
            &people,
            &Counts::new(),
            "bob@x.org",
            &personas,
        );
        let ada = &d.users[0];
        assert_eq!(ada.name, "Ada (work)");
        assert_eq!(ada.avatar.as_deref(), Some("work-pic"));
        assert_eq!(ada.handle, "ada@x.org", "the root FID stays");
        let mark = ada.persona.as_ref().unwrap();
        assert_eq!(
            (
                mark.pid.as_str(),
                mark.root_name.as_str(),
                mark.root_avatar.as_deref()
            ),
            ("work", "Ada L", Some("root-pic"))
        );
        // The root view is recoverable, and the bot flag comes from the profile.
        assert_eq!(ada.as_root().name, "Ada L");
        assert!(ada.as_root().persona.is_none());
        assert!(d.users[1].bot && d.users[1].persona.is_none());
        assert!(!ada.bot);
        assert_eq!(d.my_persona, None);
        // Without a name the persona shows its ID, never the root's name.
        let nameless = as_persona(people.user("ada@x.org"), Some(&shown("side", None)));
        assert_eq!(nameless.name, "side");
    }

    #[test]
    fn a_persona_that_could_not_be_checked_shows_the_address_alone() {
        let mut people = People::default();
        people.names.insert("ada@x.org".into(), "Ada L".into());
        people.avatars.insert("ada@x.org".into(), "root-pic".into());
        let ada = as_persona(people.user("ada@x.org"), Some(&PersonaShown::unchecked()));
        assert_eq!((ada.name.as_str(), &ada.avatar), ("ada", &None));
        assert_eq!(crate::state::colour_seed(&ada), "ada@x.org");
        assert_eq!(ada.as_root().name, "Ada L");
    }

    #[test]
    fn a_nickname_stays_with_the_member_not_with_the_user() {
        let people = People {
            names: HashMap::from([
                ("ada@x.org".to_owned(), "Ada L".to_owned()),
                ("bob@x.org".to_owned(), "Bob B".to_owned()),
            ]),
            ..People::default()
        };
        let mut ada = member("ada@x.org", &[]);
        ada.nick = Some("Countess".into());
        let mut bob = member("bob@x.org", &[]);
        bob.nick = Some("  ".into());
        let personas =
            Personas::from([("ada@x.org".to_owned(), shown("work", Some("Ada (work)")))]);
        let d = detail_as(&view(), &[ada, bob], &people, &Counts::new(), "", &personas);
        assert_eq!(d.members[0].nick.as_deref(), Some("Countess"));
        assert_eq!(d.members[1].nick, None, "a blank nickname counts as none");
        assert_ne!(d.users[0].name, "Countess");
        // The persona is still marked, so the page can say what it is.
        assert_eq!(d.users[0].persona.as_ref().unwrap().pid, "work");
        assert_eq!(d.users[1].name, "Bob B");
    }

    #[test]
    fn my_own_persona_is_reported_for_communities_and_dms() {
        let cert = |scope: &str| -> serde_json::Value {
            let w = harmony_core::test_utils::home_server_with_key(
                harmony_core::keys::SigningKey::from_test_seed([1; 32]),
                "x.org",
            );
            let mut w = w;
            let ada = w.issue_actor_with_key(
                harmony_core::keys::SigningKey::from_test_seed([2; 32]),
                "ada@x.org",
                "laptop",
            );
            let st = harmony_core::persona::PersonaStatement::new(
                "ada@x.org".parse().unwrap(),
                "work".parse().unwrap(),
                "laptop".parse().unwrap(),
                ada.cert.serial(),
                scope,
                harmony_core::persona::PersonaProfile::default(),
                1_000,
                2_000,
            )
            .unwrap();
            serde_json::to_value(harmony_core::persona::PersonaCert::sign(&ada.key, st).unwrap())
                .unwrap()
        };
        let mut m = serde_json::json!({ "community_id": "c1", "fid": "ada@x.org" });
        m["persona"] = cert("chat:c1");
        let member: sdk::Member = serde_json::from_value(m).unwrap();
        let d = detail_as(
            &view(),
            &[member],
            &People::default(),
            &Counts::new(),
            "ada@x.org",
            &Personas::new(),
        );
        assert_eq!(d.my_persona.as_deref(), Some("work"));
        let c: sdk::Channel = serde_json::from_value(serde_json::json!({
            "id": "d1", "type": "dm", "recipients": ["ada@x.org", "bob@y.org"],
            "personas": { "ada@x.org": cert("dm:d1") }
        }))
        .unwrap();
        let personas = Personas::from([("bob@y.org".to_owned(), shown("play", Some("Bobby")))]);
        let d = dm_as(
            &c,
            "ada@x.org",
            &People::default(),
            &Counts::new(),
            &personas,
        );
        assert_eq!(d.my_persona.as_deref(), Some("work"));
        assert_eq!(d.participants[0].name, "Bobby");
        assert_eq!(d.participants[0].persona.as_ref().unwrap().root_name, "bob");
    }

    #[test]
    fn a_dm_is_dated_by_its_last_message() {
        let at = |last: Option<&str>| {
            let c: sdk::Channel = serde_json::from_value(serde_json::json!({
                "id": "d1", "type": "dm", "recipients": [], "created_at": 5, "last_message_id": last,
            }))
            .unwrap();
            let (people, counts) = (People::default(), Counts::new());
            dm_as(&c, "ada@x.org", &people, &counts, &Personas::new()).last_activity
        };
        assert_eq!(at(Some("01ARZ3NDEKTSV4RRFFQ69G5FAV")), 1_469_922_850_259);
        assert_eq!(at(Some("not an id")), 5);
        assert_eq!(at(None), 5);
    }

    #[test]
    fn news_without_the_pending_list_keeps_what_was_known() {
        let group = |pending: Option<&[&str]>, who: &[&str]| -> sdk::Channel {
            let mut json = serde_json::json!({ "id": "d1", "type": "group_dm", "recipients": who });
            if let Some(p) = pending {
                json["pending_recipients"] = serde_json::json!(p);
            }
            serde_json::from_value(json).unwrap()
        };
        let known = group(Some(&["bob@y.org"]), &["ada@x.org", "bob@y.org"]);
        let mut news = group(None, &["ada@x.org"]);
        keep_people(Some(&known), &mut news);
        assert_eq!(news.pending(), ["bob@y.org"]);
        assert_eq!(news.recipients, known.recipients);
        // A server that says nobody waits is believed.
        let mut news = group(Some(&[]), &["ada@x.org", "bob@y.org"]);
        keep_people(Some(&known), &mut news);
        assert!(news.pending().is_empty());
    }

    #[test]
    fn a_dm_keeps_who_has_yet_to_accept_without_me() {
        let c: sdk::Channel = serde_json::from_value(serde_json::json!({
            "id": "d1", "type": "group_dm", "recipients": ["ada@x.org", "bob@y.org"],
            "pending_recipients": ["ada@x.org", "bob@y.org"]
        }))
        .unwrap();
        let d = dm(&c, "ada@x.org", &People::default(), &Counts::new());
        assert_eq!(d.pending, [UserId::new("bob@y.org")]);
    }

    #[test]
    fn a_dm_leaves_me_out_of_the_participants() {
        let c: sdk::Channel = serde_json::from_value(serde_json::json!({
            "id": "d1", "type": "dm", "recipients": ["ada@x.org", "bob@y.org"], "created_at": 5
        }))
        .unwrap();
        let d = dm(
            &c,
            "ada@x.org",
            &People::default(),
            &Counts::from([("d1".into(), (2, 0))]),
        );
        assert_eq!(d.participants.len(), 1);
        assert_eq!(d.participants[0].id.0, "bob@y.org");
        assert_eq!(d.unread, 2);
        assert!(!d.is_group());
    }

    fn ready(text: &str) -> sdk::MessageContent {
        sdk::MessageContent::Ready(MessageBody {
            text: text.into(),
            format: "markdown".into(),
            reply_to: Some("m0".into()),
            attachments: vec![],
            mentions: Mentions::default(),
            silent: false,
            verification: Verification::CurrentVerified,
            sticker: None,
            expressions: vec![],
            command: None,
            webhook: None,
        })
    }

    #[test]
    fn a_device_is_marked_once_it_is_sure_or_nobody_answers() {
        for (verification, mark) in [
            (Verification::Unapproved, Some(DeviceMark::Unapproved)),
            (
                Verification::ApprovalUnanswered,
                Some(DeviceMark::Unchecked),
            ),
            (Verification::ApprovalPending, None),
            (Verification::CurrentVerified, None),
            (Verification::HistoricallyVerified, None),
            (Verification::RevokedAfter, None),
        ] {
            assert_eq!(device_mark(verification), mark);
        }
    }

    #[test]
    fn commands_cross_the_wire_both_ways() {
        let use_ = CommandUseInfo {
            bot: UserId::new("bot@x.org"),
            name: "roll".into(),
            options: vec![
                ("note".into(), CommandValue::Text("hi".into())),
                ("sides".into(), CommandValue::Number(6.0)),
            ],
        };
        let wire = command_wire(&use_);
        assert_eq!(wire.options["sides"], serde_json::json!(6.0));
        assert_eq!(command_use(&wire), use_);
    }

    #[test]
    fn manage_webhooks_is_bit_30() {
        assert_eq!(MANAGE_WEBHOOKS, 1 << 30);
    }

    #[test]
    fn only_unreadable_messages_show_a_problem() {
        assert_eq!(content(&ready("hi")), ("hi".to_owned(), Delivery::Sent));
        let (text, d) = content(&sdk::MessageContent::Pending(Pending::Key));
        assert!(text.contains("Waiting"));
        assert!(matches!(d, Delivery::Problem(_)));
        let (_, d) = content(&sdk::MessageContent::Rejected("bad signature".into()));
        assert_eq!(d, Delivery::Problem("bad signature".into()));
    }

    #[test]
    fn reactions_keep_their_count_and_mark_mine() {
        let list = vec![
            sdk::Reaction {
                pictures: vec![],
                tag: "a".into(),
                emoji: Some("+1".into()),
                count: 3,
                me: true,
            },
            sdk::Reaction {
                pictures: vec![],
                tag: "b".into(),
                emoji: None,
                count: 1,
                me: false,
            },
        ];
        let r = reactions(&list, "me@x.org");
        assert_eq!(r.len(), 1, "unreadable emoji are left out");
        assert_eq!(r[0].users.len(), 3);
        assert!(r[0].users.contains(&UserId::new("me@x.org")));
    }

    #[test]
    fn the_library_says_which_channels_are_private() {
        let mut v = view();
        // What the overwrites say is not looked at: the lock shows what is encrypted for whom.
        v.channels[2].overwrites = serde_json::from_value(serde_json::json!([
            { "type": "role", "id": "c1", "allow": "0", "deny": "1" }
        ]))
        .unwrap();
        v.channels[1].private = true;
        v.channels[3].private = true;
        let locked: Vec<String> = categories(&v.channels, &Counts::new())
            .into_iter()
            .flat_map(|c| c.channels)
            .chain(voice_channels(&v.channels))
            .filter(|c| c.private)
            .map(|c| c.name)
            .collect();
        assert_eq!(locked, ["random", "Lounge"]);
    }

    #[test]
    fn a_held_group_says_why_and_that_the_call_is_silent() {
        use harmony_e2ee::HoldReason::{NotInDm, NotMember, Unapproved, Unchecked};
        let say = |mine, reason, call| refused_text("eve@x.org", mine, reason, call);
        assert!(say(false, Unapproved, false).starts_with("eve@x.org has a device"));
        assert!(say(true, Unapproved, false).contains("on your account"));
        assert!(say(false, NotInDm, false).contains("without being in the DM"));
        assert!(!say(false, NotInDm, false).contains("call"));
        assert!(say(false, NotInDm, true).contains("Your call sends no sound or picture"));
        assert!(say(false, NotMember, false).contains("they are not a member"));
        let unchecked = "Cannot check eve@x.org's device, their server does not answer. Nothing \
                         is sent there until it does.";
        assert_eq!(say(false, Unchecked, false), unchecked);
        let silent = " Your call sends no sound or picture until then.";
        assert_eq!(say(false, Unchecked, true), format!("{unchecked}{silent}"));
    }

    #[test]
    fn the_line_of_a_held_chat_says_why_and_what_can_be_done() {
        use harmony_e2ee::HoldReason::{NotInDm, NotMember, Unapproved, Unchecked};
        let line = |mine, reason| held_line("eve@x.org", mine, reason);
        for reason in [Unapproved, NotInDm, NotMember, Unchecked] {
            assert!(line(false, reason).starts_with("Nothing can be sent here."));
            assert!(line(false, reason).contains("eve@x.org"));
        }
        assert!(line(false, Unapproved).contains("approves or removes"));
        assert!(line(true, Unapproved).contains("in the settings"));
        assert!(line(false, NotMember).contains("admin"));
    }

    #[test]
    fn unread_means_a_newer_message_than_the_last_read_one() {
        let mk = |id: &str, last: Option<&str>| -> sdk::Channel {
            serde_json::from_value(serde_json::json!({
                "id": id, "type": "text", "last_message_id": last
            }))
            .unwrap()
        };
        let channels = [
            mk("a", Some("05")),
            mk("b", Some("05")),
            mk("c", None),
            mk("d", Some("05")),
        ];
        let states: Vec<sdk::ReadState> = serde_json::from_value(serde_json::json!([
            { "channel_id": "a", "last_read_id": "03" },
            { "channel_id": "b", "last_read_id": "05" },
            { "channel_id": "d", "last_read_id": "05", "mention_count": 2 },
        ]))
        .unwrap();
        let c = counts(&channels, &states);
        assert_eq!(c.get("a"), Some(&(1, 0)), "newer than the last read");
        assert_eq!(c.get("b"), None, "read up to the newest");
        assert_eq!(c.get("c"), None, "no messages");
        assert_eq!(c.get("d"), Some(&(1, 2)), "mentions count as unread");
        assert_eq!(
            counts(&channels[..1], &[]).get("a"),
            Some(&(1, 0)),
            "never read"
        );
    }

    #[test]
    fn presence_round_trips() {
        for p in [
            Presence::Online,
            Presence::Idle,
            Presence::Dnd,
            Presence::Offline,
        ] {
            assert_eq!(presence_from(presence_to_status(p)), p);
        }
        assert_eq!(presence_from("something-new"), Presence::Offline);
    }

    #[test]
    fn a_channel_helper_builds() {
        assert_eq!(ch("a", "text", "n", None, 0).name.as_deref(), Some("n"));
    }

    #[test]
    fn the_create_invite_bit_decides_who_may_invite() {
        let with = |bits: &str| -> ModPerms {
            perms(
                &serde_json::from_value(serde_json::json!({
                    "community": { "id": "c1", "host": "x.org", "name": "Club", "owner": "ada@x.org" },
                    "channels": [],
                    "roles": [
                        { "id": "c1", "community_id": "c1", "name": "@everyone", "position": 0, "permissions": bits }
                    ],
                    "me": { "community_id": "c1", "fid": "bob@x.org", "roles": [] }
                }))
                .unwrap(),
            )
        };
        assert!(with("1024").create_invite);
        assert!(!with("2").create_invite);
    }

    #[test]
    fn the_mention_everyone_bit_decides_what_may_be_mentioned() {
        let with = |me: &str, bits: &str| -> ModPerms {
            perms(
                &serde_json::from_value(serde_json::json!({
                    "community": { "id": "c1", "host": "x.org", "name": "Club", "owner": "ada@x.org" },
                    "channels": [],
                    "roles": [
                        { "id": "c1", "community_id": "c1", "name": "@everyone", "position": 0, "permissions": "2" },
                        { "id": "r1", "community_id": "c1", "name": "Mod", "position": 3, "permissions": bits }
                    ],
                    "me": { "community_id": "c1", "fid": me, "roles": ["r1"] }
                }))
                .unwrap(),
            )
        };
        assert!(!with("bob@x.org", "2").mention_everyone);
        assert!(with("bob@x.org", "66").mention_everyone);
        assert!(
            with("bob@x.org", "2147483648").mention_everyone,
            "administrator"
        );
        assert!(with("ada@x.org", "0").mention_everyone, "owner");
    }
}
