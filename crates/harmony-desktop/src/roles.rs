// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Roles (harmony-chat §2.3, §2.5): the Roles tab of the moderation screen, and the role
//! checklist on a member's profile. State, messages and what they do; the widgets are in
//! [`crate::view_roles`].

use std::collections::{HashMap, HashSet};

use iced::Task;

use crate::app::{App, Dialog, Msg};
use crate::backend::{
    BackendError, CommunityId, Event, ProfileView, RoleId, RoleInfo, RolePatch, RoleSet, UserId,
};
use crate::moderation::{ModMsg, ModState};

type Res<T> = Result<T, BackendError>;

/// One permission as the Roles tab shows it.
pub struct Perm {
    pub bit: u64,
    pub label: &'static str,
    /// One line about what it allows.
    pub help: &'static str,
    /// Marked in the list: it hands over control.
    pub danger: bool,
}

pub struct PermGroup {
    pub title: &'static str,
    pub perms: &'static [Perm],
}

const fn p(bit: u32, label: &'static str, help: &'static str, danger: bool) -> Perm {
    Perm {
        bit: 1 << bit,
        label,
        help,
        danger,
    }
}

/// The permissions of spec §2.5.1, in plain words. The voice bits are left out until there is
/// voice; a role keeps whatever bits it has.
pub const GROUPS: &[PermGroup] = &[
    PermGroup {
        title: "Everything",
        perms: &[p(
            31,
            "Administrator",
            "Can do everything in every channel. Give it to very few people.",
            true,
        )],
    },
    PermGroup {
        title: "Channels and messages",
        perms: &[
            p(
                0,
                "View channels",
                "See channels and read what is posted.",
                false,
            ),
            p(1, "Send messages", "Write messages.", false),
            p(
                2,
                "Read message history",
                "Read what was posted before they joined.",
                false,
            ),
            p(
                3,
                "Add reactions",
                "Start new reactions with an emoji.",
                false,
            ),
            p(4, "Attach files", "Upload files and pictures.", false),
            p(
                5,
                "Embed links",
                "Show link previews in their messages.",
                false,
            ),
            p(
                6,
                "Mention everyone",
                "Notify everyone, and roles that are not mentionable.",
                false,
            ),
        ],
    },
    PermGroup {
        title: "People",
        perms: &[
            p(10, "Create invites", "Make invite links.", false),
            p(14, "Change nickname", "Change their own nickname.", false),
            p(
                15,
                "Manage nicknames",
                "Change other people's nicknames.",
                false,
            ),
            p(
                12,
                "Kick members",
                "Remove people. They can join again.",
                true,
            ),
            p(13, "Ban members", "Remove people for good.", true),
        ],
    },
    PermGroup {
        title: "Moderation",
        perms: &[
            p(
                7,
                "Manage messages",
                "Delete other people's messages. Slow mode does not hold them back.",
                false,
            ),
            p(16, "Handle reports", "See and close reports.", false),
            p(17, "View audit log", "Read what moderators did.", false),
            p(
                25,
                "Pin messages",
                "Pin and unpin messages. Moderators who can manage messages can too.",
                false,
            ),
        ],
    },
    PermGroup {
        title: "Threads and announcements",
        perms: &[
            p(
                26,
                "Create threads",
                "Start threads from messages and post in forum channels.",
                false,
            ),
            p(
                27,
                "Send messages in threads",
                "Write in threads, even where the channel itself is read-only.",
                false,
            ),
            p(
                28,
                "Manage threads",
                "Rename, archive, lock and delete anybody's threads.",
                false,
            ),
            p(
                29,
                "Post announcements",
                "Write in announcement channels.",
                false,
            ),
        ],
    },
    PermGroup {
        title: "The community",
        perms: &[
            p(
                8,
                "Manage channels",
                "Create, edit, order and delete channels.",
                false,
            ),
            p(
                9,
                "Manage roles",
                "Create and edit roles below their own, and give them out.",
                true,
            ),
            p(
                11,
                "Manage community",
                "Change the name, icon and rules, and manage invites.",
                true,
            ),
            p(
                24,
                "Manage emoji and stickers",
                "Add, rename and delete the community's emoji and stickers.",
                false,
            ),
        ],
    },
];

/// Colours to pick from, besides typing a hex code.
pub const PALETTE: [[u8; 3]; 8] = [
    [237, 112, 112],
    [240, 160, 90],
    [230, 200, 90],
    [96, 190, 150],
    [90, 180, 220],
    [110, 140, 235],
    [170, 130, 230],
    [190, 196, 210],
];

pub const MAX_NAME: usize = 100;

/// A colour typed as hex (`#rrggbb`, `rrggbb` or `#rgb`); empty means no colour.
pub fn parse_color(s: &str) -> Result<Option<[u8; 3]>, String> {
    let s = s.trim().trim_start_matches('#');
    if s.is_empty() {
        return Ok(None);
    }
    let bad = || "Type a colour like #5a8dee, or leave it empty.".to_owned();
    if !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let full: String = match s.len() {
        3 => s.chars().flat_map(|c| [c, c]).collect(),
        6 => s.to_owned(),
        _ => return Err(bad()),
    };
    let byte = |i: usize| u8::from_str_radix(&full[i..i + 2], 16).map_err(|_| bad());
    Ok(Some([byte(0)?, byte(2)?, byte(4)?]))
}

/// The hex code of a colour, empty for none.
pub fn hex_of(c: Option<[u8; 3]>) -> String {
    c.map_or_else(String::new, |[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"))
}

/// A role being edited: what is typed so far.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct RoleDraft {
    pub name: String,
    pub color: String,
    pub permissions: u64,
    pub hoist: bool,
    pub mentionable: bool,
}

impl RoleDraft {
    pub fn of(r: &RoleInfo) -> Self {
        Self {
            name: r.name.clone(),
            color: hex_of(r.color),
            permissions: r.permissions,
            hoist: r.hoist,
            mentionable: r.mentionable,
        }
    }

    /// What to save, or what is wrong with the draft.
    pub fn patch(&self) -> Result<RolePatch, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Give the role a name.".into());
        }
        if name.chars().count() > MAX_NAME {
            return Err(format!("The name can have at most {MAX_NAME} characters."));
        }
        Ok(RolePatch {
            name: name.to_owned(),
            color: parse_color(&self.color)?,
            permissions: self.permissions,
            hoist: self.hoist,
            mentionable: self.mentionable,
        })
    }

    /// Whether saving would change `r`.
    pub fn differs(&self, r: &RoleInfo) -> bool {
        self.patch().map_or(true, |p| {
            p.name != r.name
                || p.color != r.color
                || p.permissions != r.permissions
                || p.hoist != r.hoist
                || p.mentionable != r.mentionable
        })
    }
}

/// The roles a member has after the checklist is saved: the ones chosen among those the user
/// may give, and the ones the member has that the user may not touch.
pub fn roles_to_save(set: &RoleSet, current: &[RoleId], chosen: &HashSet<RoleId>) -> Vec<RoleId> {
    set.roles
        .iter()
        .filter(|r| !set.is_everyone(r))
        .filter(|r| {
            if set.can_assign(r) {
                chosen.contains(&r.id)
            } else {
                current.contains(&r.id)
            }
        })
        .map(|r| r.id.clone())
        .collect()
}

/// The Roles tab.
#[derive(Debug, Clone)]
pub struct RolesTab {
    pub set: RoleSet,
    pub selected: Option<RoleId>,
    /// Edits not saved yet, by role.
    pub drafts: HashMap<RoleId, RoleDraft>,
    pub new_name: String,
    /// The role whose deletion waits for a second click.
    pub confirm_delete: Option<RoleId>,
}

impl RolesTab {
    fn new(set: RoleSet) -> Self {
        let selected = set
            .roles
            .iter()
            .find(|r| set.can_edit(r))
            .map(|r| r.id.clone());
        Self {
            set,
            selected,
            drafts: HashMap::new(),
            new_name: String::new(),
            confirm_delete: None,
        }
    }

    pub fn selected_role(&self) -> Option<&RoleInfo> {
        self.set.get(self.selected.as_ref()?)
    }

    /// The draft of a role, or the role as it is.
    pub fn draft_of(&self, r: &RoleInfo) -> RoleDraft {
        self.drafts
            .get(&r.id)
            .cloned()
            .unwrap_or_else(|| RoleDraft::of(r))
    }

    /// Whether the role has edits that differ from what is saved.
    pub fn dirty(&self, r: &RoleInfo) -> bool {
        self.drafts.get(&r.id).is_some_and(|d| d.differs(r))
    }
}

#[derive(Debug, Clone)]
pub enum RolesMsg {
    Loaded(Res<RoleSet>),
    Select(RoleId),
    Name(String),
    Color(String),
    Palette([u8; 3]),
    Perm(u64, bool),
    Hoist(bool),
    Mentionable(bool),
    Save,
    Discard,
    Saved(RoleId, Res<()>),
    NewName(String),
    Create,
    Created(Res<RoleId>),
    Move(RoleId, bool),
    Moved(Res<()>),
    AskDelete,
    CancelDelete,
    Delete,
    Deleted(Res<()>),
}

/// The role checklist on a member's profile.
#[derive(Debug, Clone, Default)]
pub struct MemberRoles {
    /// `None` while loading.
    pub set: Option<RoleSet>,
    /// The roles the member has now.
    pub current: Vec<RoleId>,
    pub chosen: HashSet<RoleId>,
    pub busy: bool,
    /// The member's highest role is at or above the user's own: nothing to change.
    pub locked: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub enum MemberRolesMsg {
    Open,
    Loaded(UserId, Res<RoleSet>),
    Toggle(RoleId, bool),
    Save,
    Saved(UserId, Res<()>),
    /// A chip's × or a line of the list behind +: toggle and save at once.
    Set(RoleId, bool),
}

impl MemberRoles {
    /// What the checklist says of `set` and the roles the member is shown with.
    fn load(&mut self, set: RoleSet, view: &ProfileView, community: &CommunityId) {
        self.current = view
            .roles
            .iter()
            .filter(|r| r.id.0 != community.0)
            .map(|r| r.id.clone())
            .collect();
        self.chosen = set
            .roles
            .iter()
            .filter(|r| set.can_assign(r) && self.current.contains(&r.id))
            .map(|r| r.id.clone())
            .collect();
        let highest = view.roles.iter().map(|r| r.rank).max().unwrap_or(0);
        self.locked = !set.owner && i64::from(highest) >= i64::from(set.position);
        self.note = if self.locked {
            Some("Their highest role is at or above yours, so you can't change their roles.".into())
        } else if !set.roles.iter().any(|r| set.can_assign(r)) {
            Some("There are no roles you can give.".into())
        } else {
            None
        };
        self.busy = false;
        self.set = Some(set);
    }
}

/// Turns a draft edit on the selected role into the draft, or into nothing when it matches the
/// saved role again. Roles the user may not touch, and a busy tab, take no edits.
#[allow(clippy::many_single_char_names)]
fn edit_draft(m: &mut ModState, f: impl FnOnce(&mut RoleDraft, &RoleSet, &RoleInfo)) {
    if m.busy {
        return;
    }
    let Some(t) = &mut m.roles else { return };
    let Some(r) = t.selected_role().cloned() else {
        return;
    };
    if !t.set.can_edit(&r) {
        return;
    }
    let mut d = t.draft_of(&r);
    f(&mut d, &t.set, &r);
    if d == RoleDraft::of(&r) {
        t.drafts.remove(&r.id);
    } else {
        t.drafts.insert(r.id.clone(), d);
    }
}

impl App {
    pub(crate) fn load_roles(&self, community: CommunityId) -> Task<Msg> {
        self.call(
            move |b| Box::pin(async move { b.roles(community).await }),
            |r| ModMsg::Roles(RolesMsg::Loaded(r)).into(),
        )
    }

    /// After a change: the roles again, and the community (member list, name colours).
    fn roles_changed(&mut self, community: &CommunityId) -> Task<Msg> {
        let reload = self.load_roles(community.clone());
        let refresh = self.update(Msg::Event(Event::CommunityChanged(community.clone())));
        Task::batch([reload, refresh])
    }

    #[allow(clippy::many_single_char_names)]
    pub(crate) fn update_roles_tab(&mut self, msg: RolesMsg) -> Task<Msg> {
        use RolesMsg as R;
        let Some(m) = &mut self.moderation else {
            return Task::none();
        };
        let c = m.community.clone();
        match msg {
            R::Loaded(Ok(set)) => {
                m.roles = Some(match m.roles.take() {
                    None => RolesTab::new(set),
                    Some(mut t) => {
                        t.drafts.retain(|id, _| set.get(id).is_some());
                        if t.selected.as_ref().is_none_or(|id| set.get(id).is_none()) {
                            t.selected = RolesTab::new(set.clone()).selected;
                        }
                        t.confirm_delete =
                            t.confirm_delete.take().filter(|id| set.get(id).is_some());
                        t.set = set;
                        t
                    }
                });
            }
            R::Loaded(Err(e)) => m.notice = Some(format!("Could not load the roles: {e}")),
            R::Select(id) => {
                if let Some(t) = &mut m.roles
                    && t.set.get(&id).is_some()
                {
                    t.selected = Some(id);
                    t.confirm_delete = None;
                }
            }
            R::Name(n) => edit_draft(m, |d, set, r| {
                if !set.is_everyone(r) {
                    d.name = n;
                }
            }),
            R::Color(c) => edit_draft(m, |d, _, _| d.color = c),
            R::Palette(rgb) => edit_draft(m, |d, _, _| d.color = hex_of(Some(rgb))),
            R::Perm(bit, on) => edit_draft(m, |d, set, _| {
                if !on {
                    d.permissions &= !bit;
                } else if set.can_grant(bit) {
                    d.permissions |= bit;
                }
            }),
            R::Hoist(v) => edit_draft(m, |d, _, _| d.hoist = v),
            R::Mentionable(v) => edit_draft(m, |d, _, _| d.mentionable = v),
            R::Discard => {
                if let Some(t) = &mut m.roles
                    && let Some(id) = t.selected.clone()
                {
                    t.drafts.remove(&id);
                    m.notice = None;
                }
            }
            R::Save => {
                let Some(t) = &m.roles else {
                    return Task::none();
                };
                let Some(r) = t.selected_role() else {
                    return Task::none();
                };
                if m.busy || !t.set.can_edit(r) || !t.dirty(r) {
                    return Task::none();
                }
                let id = r.id.clone();
                match t.draft_of(r).patch() {
                    Err(e) => m.notice = Some(e),
                    Ok(patch) => {
                        m.busy = true;
                        m.notice = None;
                        let rid = id.clone();
                        return self.call(
                            move |b| Box::pin(async move { b.save_role(c, rid, patch).await }),
                            move |r| ModMsg::Roles(RolesMsg::Saved(id.clone(), r)).into(),
                        );
                    }
                }
            }
            R::Saved(id, r) => {
                m.busy = false;
                match r {
                    Ok(()) => {
                        if let Some(t) = &mut m.roles {
                            t.drafts.remove(&id);
                        }
                        m.notice = Some("Saved.".into());
                        return self.roles_changed(&c);
                    }
                    Err(e) => m.notice = Some(e.0),
                }
            }
            R::NewName(n) => {
                if let Some(t) = &mut m.roles {
                    t.new_name = n;
                }
            }
            R::Create => {
                let Some(t) = &m.roles else {
                    return Task::none();
                };
                let name = t.new_name.trim().to_owned();
                if m.busy {
                    return Task::none();
                }
                if name.is_empty() {
                    m.notice = Some("Give the new role a name.".into());
                    return Task::none();
                }
                m.busy = true;
                m.notice = None;
                return self.call(
                    move |b| Box::pin(async move { b.create_role(c, name).await }),
                    |r| ModMsg::Roles(RolesMsg::Created(r)).into(),
                );
            }
            R::Created(r) => {
                m.busy = false;
                match r {
                    Ok(id) => {
                        if let Some(t) = &mut m.roles {
                            t.new_name.clear();
                            t.selected = Some(id);
                        }
                        m.notice = Some("Role made. Choose what it allows, then save.".into());
                        return self.roles_changed(&c);
                    }
                    Err(e) => m.notice = Some(e.0),
                }
            }
            R::Move(id, up) => {
                let Some(positions) = m.roles.as_ref().and_then(|t| t.set.moved(&id, up)) else {
                    return Task::none();
                };
                if m.busy {
                    return Task::none();
                }
                m.busy = true;
                m.notice = None;
                return self.call(
                    move |b| Box::pin(async move { b.move_roles(c, positions).await }),
                    |r| ModMsg::Roles(RolesMsg::Moved(r)).into(),
                );
            }
            R::Moved(r) => {
                m.busy = false;
                if let Err(e) = r {
                    m.notice = Some(e.0);
                }
                return self.roles_changed(&c);
            }
            R::AskDelete => {
                if let Some(t) = &mut m.roles
                    && let Some(r) = t.selected_role()
                    && t.set.can_move(r)
                {
                    t.confirm_delete = Some(r.id.clone());
                }
            }
            R::CancelDelete => {
                if let Some(t) = &mut m.roles {
                    t.confirm_delete = None;
                }
            }
            R::Delete => {
                let Some(t) = &m.roles else {
                    return Task::none();
                };
                let Some(id) = t
                    .confirm_delete
                    .clone()
                    .filter(|id| t.selected.as_ref() == Some(id))
                else {
                    return Task::none();
                };
                if m.busy {
                    return Task::none();
                }
                m.busy = true;
                m.notice = None;
                return self.call(
                    move |b| Box::pin(async move { b.delete_role(c, id).await }),
                    |r| ModMsg::Roles(RolesMsg::Deleted(r)).into(),
                );
            }
            R::Deleted(r) => {
                m.busy = false;
                if let Some(t) = &mut m.roles {
                    if let Some(id) = t.confirm_delete.take() {
                        t.drafts.remove(&id);
                    }
                }
                match r {
                    Ok(()) => {
                        m.notice = Some("Role deleted.".into());
                        return self.roles_changed(&c);
                    }
                    Err(e) => m.notice = Some(e.0),
                }
            }
        }
        Task::none()
    }

    /// Once the profile is there: loads what can be given and taken, for who may manage roles
    /// there, or reads the roles shown again into what was loaded.
    pub(crate) fn load_member_roles(&mut self) -> Task<Msg> {
        let Some(Dialog::Profile(page)) = &mut self.dialog else {
            return Task::none();
        };
        let (Some(view), Some(community)) = (&page.view, &page.scope.community) else {
            return Task::none();
        };
        if let Some(state) = &mut page.roles {
            if let Some(set) = state.set.clone() {
                state.load(set, view, community);
            }
            return Task::none();
        }
        let may = self
            .chat
            .as_ref()
            .and_then(|c| c.detail(community))
            .is_some_and(|d| d.perms.manage_roles);
        if may {
            self.update_member_roles(MemberRolesMsg::Open)
        } else {
            Task::none()
        }
    }

    pub(crate) fn update_member_roles(&mut self, msg: MemberRolesMsg) -> Task<Msg> {
        use MemberRolesMsg as R;
        let Some(Dialog::Profile(page)) = &mut self.dialog else {
            return Task::none();
        };
        let Some(community) = page.scope.community.clone() else {
            return Task::none();
        };
        let user = page.user.clone();
        match msg {
            R::Open => {
                if page.view.is_none() {
                    return Task::none();
                }
                page.roles = Some(MemberRoles::default());
                let who = user.clone();
                return self.call(
                    move |b| Box::pin(async move { b.roles(community).await }),
                    move |r| Msg::MemberRoles(MemberRolesMsg::Loaded(who.clone(), r)),
                );
            }
            R::Loaded(who, r) => {
                let (Some(state), Some(view)) = (&mut page.roles, &page.view) else {
                    return Task::none();
                };
                if who != user {
                    return Task::none();
                }
                match r {
                    Err(e) => state.note = Some(e.0),
                    Ok(set) => state.load(set, view, &community),
                }
            }
            R::Toggle(id, on) => {
                if let Some(state) = &mut page.roles
                    && !state.locked
                    && !state.busy
                    && state
                        .set
                        .as_ref()
                        .and_then(|s| s.get(&id).map(|r| s.can_assign(r)))
                        .unwrap_or(false)
                {
                    if on {
                        state.chosen.insert(id);
                    } else {
                        state.chosen.remove(&id);
                    }
                }
            }
            R::Save => {
                let Some(state) = &mut page.roles else {
                    return Task::none();
                };
                let Some(set) = &state.set else {
                    return Task::none();
                };
                if state.locked || state.busy {
                    return Task::none();
                }
                let roles = roles_to_save(set, &state.current, &state.chosen);
                state.busy = true;
                state.note = None;
                let who = user.clone();
                return self.call(
                    move |b| {
                        Box::pin(async move { b.set_member_roles(community, user, roles).await })
                    },
                    move |r| Msg::MemberRoles(MemberRolesMsg::Saved(who.clone(), r)),
                );
            }
            R::Saved(who, r) => {
                if who != user {
                    return Task::none();
                }
                let Some(state) = &mut page.roles else {
                    return Task::none();
                };
                {
                    if let Err(e) = r {
                        // Back to what the member has, and why it stays so.
                        if let (Some(set), Some(view)) = (state.set.clone(), &page.view) {
                            state.load(set, view, &community);
                        }
                        state.busy = false;
                        state.note = Some(e.0);
                    } else {
                        // Busy until the profile is here again: the next change starts from it.
                        let scope = page.scope.clone();
                        let reload = self.call(
                            {
                                let user = user.clone();
                                move |b| Box::pin(async move { b.profile_of(user, scope).await })
                            },
                            move |r| Msg::ProfileLoaded(who.clone(), r),
                        );
                        let refresh = self.update(Msg::Event(Event::CommunityChanged(community)));
                        return Task::batch([reload, refresh]);
                    }
                }
            }
            R::Set(id, on) => {
                if page
                    .roles
                    .as_ref()
                    .is_none_or(|s| s.busy || s.set.is_none())
                {
                    return Task::none();
                }
                page.card.adding = false;
                let toggled = self.update_member_roles(R::Toggle(id, on));
                let saved = self.update_member_roles(R::Save);
                return Task::batch([toggled, saved]);
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::backend::{ADMINISTRATOR, Backend, LoginStatus, ModPerms};
    use crate::mock::MockBackend;
    use crate::moderation::{ModMsg, ModTab};

    const MANAGE_ROLES: u64 = 1 << 9;
    const SEND: u64 = 1 << 1;
    const BAN: u64 = 1 << 13;

    fn role(id: &str, name: &str, position: i32, permissions: u64) -> RoleInfo {
        RoleInfo {
            id: RoleId::new(id),
            name: name.into(),
            color: Some([1, 2, 3]),
            position,
            permissions,
            hoist: false,
            mentionable: false,
        }
    }

    /// Admin (3), Mods (2), Fans (1) and `@everyone`; the user is a Mods member who holds
    /// `MANAGE_ROLES` and `SEND_MESSAGES`.
    fn set() -> RoleSet {
        RoleSet {
            community: crate::backend::CommunityId::new("g"),
            roles: vec![
                role("admin", "Admin", 3, ADMINISTRATOR),
                role("mods", "Mods", 2, MANAGE_ROLES | SEND),
                role("fans", "Fans", 1, SEND),
                role("g", "@everyone", 0, SEND),
            ],
            owner: false,
            position: 2,
            permissions: MANAGE_ROLES | SEND,
        }
    }

    fn rid(s: &str) -> RoleId {
        RoleId::new(s)
    }

    #[test]
    fn colours_are_typed_as_hex() {
        assert_eq!(parse_color(""), Ok(None));
        assert_eq!(parse_color("  "), Ok(None));
        assert_eq!(parse_color("#ff8000"), Ok(Some([255, 128, 0])));
        assert_eq!(parse_color("FF8000"), Ok(Some([255, 128, 0])));
        assert_eq!(parse_color("#f80"), Ok(Some([255, 136, 0])));
        assert!(parse_color("#ff80").is_err());
        assert!(parse_color("#gg0000").is_err());
        assert_eq!(hex_of(Some([255, 128, 0])), "#ff8000");
        assert_eq!(hex_of(None), "");
    }

    #[test]
    fn the_hierarchy_decides_what_can_be_touched() {
        let s = set();
        let get = |id: &str| s.get(&rid(id)).unwrap().clone();
        assert!(!s.can_edit(&get("admin")), "above the user");
        assert!(!s.can_edit(&get("mods")), "the user's own highest role");
        assert!(s.can_edit(&get("fans")));
        assert!(s.can_edit(&get("g")), "@everyone sits at 0");
        assert!(!s.can_move(&get("g")), "but it never moves");
        assert!(!s.can_assign(&get("g")), "and is implicit");
        let owner = RoleSet {
            owner: true,
            position: i32::MAX,
            permissions: u64::MAX,
            ..set()
        };
        assert!(owner.can_edit(&get("admin")));
        assert!(owner.can_move(&get("admin")));
    }

    #[test]
    fn only_permissions_the_user_holds_can_be_granted() {
        let s = set();
        assert!(s.can_grant(SEND));
        assert!(!s.can_grant(BAN));
        let admin = RoleSet {
            permissions: ADMINISTRATOR,
            ..set()
        };
        assert!(admin.can_grant(BAN));
    }

    #[test]
    fn roles_trade_places_with_their_neighbour() {
        let mut s = set();
        s.roles.insert(3, role("new", "New", 0, 0));
        s.roles[3].position = 1;
        s.roles[2].position = 2;
        s.roles[1].position = 3;
        s.roles[0].position = 4;
        s.position = 3;
        // Admin 4, Mods 3, Fans 2, New 1, @everyone 0 — the user is Mods.
        assert_eq!(
            s.moved(&rid("fans"), false),
            Some(vec![(rid("fans"), 1), (rid("new"), 2)])
        );
        assert_eq!(
            s.moved(&rid("new"), false),
            None,
            "nothing below but @everyone"
        );
        assert_eq!(
            s.moved(&rid("new"), true),
            Some(vec![(rid("new"), 2), (rid("fans"), 1)])
        );
        assert_eq!(
            s.moved(&rid("fans"), true),
            None,
            "Mods is the user's own role"
        );
        assert_eq!(s.moved(&rid("admin"), false), None, "above the user");
        assert_eq!(s.moved(&rid("g"), true), None);
        assert_eq!(s.moved(&rid("missing"), true), None);
    }

    #[test]
    fn a_draft_is_checked_before_it_is_saved() {
        let r = role("fans", "Fans", 1, SEND);
        let mut d = RoleDraft::of(&r);
        assert!(!d.differs(&r));
        d.name = "  Friends ".into();
        assert!(d.differs(&r));
        assert_eq!(d.patch().unwrap().name, "Friends");
        d.name = "   ".into();
        assert!(d.patch().is_err());
        d.name = "x".repeat(MAX_NAME + 1);
        assert!(d.patch().is_err());
        d = RoleDraft::of(&r);
        d.color = "nope".into();
        assert!(d.patch().is_err());
        assert!(
            d.differs(&r),
            "a bad colour is a change to fix, not to hide"
        );
        d.color = "#010203".into();
        assert!(!d.differs(&r), "the same colour typed again is no change");
        d.permissions |= BAN;
        let patch = d.patch().unwrap();
        assert_eq!(patch.permissions, SEND | BAN);
        assert_eq!(patch.color, Some([1, 2, 3]));
    }

    #[test]
    fn saving_a_members_roles_keeps_the_ones_the_user_may_not_touch() {
        let s = set();
        let current = [rid("admin"), rid("fans")];
        let chosen: HashSet<RoleId> = HashSet::new();
        assert_eq!(roles_to_save(&s, &current, &chosen), vec![rid("admin")]);
        let chosen: HashSet<RoleId> = [rid("fans")].into();
        assert_eq!(
            roles_to_save(&s, &[rid("admin")], &chosen),
            vec![rid("admin"), rid("fans")]
        );
        // Not assignable: ignored even if chosen.
        let chosen: HashSet<RoleId> = [rid("mods"), rid("g")].into();
        assert!(roles_to_save(&s, &[], &chosen).is_empty());
    }

    async fn signed_in() -> App {
        let backend = Arc::new(MockBackend::new());
        let (mut app, _) = App::boot(
            backend.clone(),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let user = backend.start_login(None).await.unwrap();
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedIn(user))));
        let list = backend.list_communities().await.unwrap();
        let c = list[0].id.clone();
        let detail = backend.community_detail(c.clone()).await.unwrap();
        app.chat.as_mut().unwrap().set_communities(list);
        app.chat.as_mut().unwrap().set_detail(detail);
        app
    }

    fn community(app: &App) -> crate::backend::CommunityId {
        app.chat.as_ref().unwrap().communities[0].id.clone()
    }

    fn mod_send(app: &mut App, m: ModMsg) {
        let _ = app.update(Msg::Moderation(m));
    }

    fn send(app: &mut App, m: RolesMsg) {
        mod_send(app, ModMsg::Roles(m));
    }

    fn tab(app: &App) -> &RolesTab {
        app.moderation.as_ref().unwrap().roles.as_ref().unwrap()
    }

    async fn open_tab() -> App {
        let mut app = signed_in().await;
        let c = community(&app);
        mod_send(&mut app, ModMsg::Open(c));
        mod_send(&mut app, ModMsg::Tab(ModTab::Roles));
        let mut s = set();
        s.community = community(&app);
        s.roles[3].id = RoleId::new(s.community.0.clone());
        send(&mut app, RolesMsg::Loaded(Ok(s)));
        app
    }

    #[tokio::test]
    async fn the_roles_are_in_community_settings_not_under_moderation() {
        let mut app = signed_in().await;
        let c = community(&app);
        let mut detail = app.chat.as_ref().unwrap().detail(&c).unwrap().clone();
        detail.perms = ModPerms {
            manage_roles: true,
            ..ModPerms::default()
        };
        assert!(detail.perms.manage_roles);
        app.chat.as_mut().unwrap().set_detail(detail);
        mod_send(&mut app, ModMsg::Open(c.clone()));
        assert!(app.moderation.is_none());
        mod_send(&mut app, ModMsg::OpenSettings(c));
        mod_send(&mut app, ModMsg::Tab(ModTab::Roles));
        assert_eq!(app.moderation.as_ref().unwrap().tab, ModTab::Roles);
    }

    #[tokio::test]
    async fn the_first_role_the_user_may_edit_is_selected() {
        let app = open_tab().await;
        assert_eq!(tab(&app).selected, Some(rid("fans")));
    }

    #[tokio::test]
    async fn edits_are_a_draft_until_saved_and_can_be_discarded() {
        let mut app = open_tab().await;
        send(&mut app, RolesMsg::Name("Friends".into()));
        send(&mut app, RolesMsg::Perm(SEND, false));
        send(&mut app, RolesMsg::Hoist(true));
        send(&mut app, RolesMsg::Palette([9, 9, 9]));
        let t = tab(&app);
        let fans = t.set.get(&rid("fans")).unwrap();
        assert_eq!(fans.name, "Fans", "the saved role is not touched");
        let d = t.draft_of(fans);
        assert_eq!(d.name, "Friends");
        assert_eq!(d.permissions & SEND, 0);
        assert!(d.hoist);
        assert_eq!(d.color, "#090909");
        assert!(t.dirty(fans));
        send(&mut app, RolesMsg::Discard);
        let t = tab(&app);
        assert!(!t.dirty(t.set.get(&rid("fans")).unwrap()));
        assert!(t.drafts.is_empty());
    }

    #[tokio::test]
    async fn permissions_the_user_lacks_cannot_be_switched_on() {
        let mut app = open_tab().await;
        send(&mut app, RolesMsg::Perm(BAN, true));
        let t = tab(&app);
        assert_eq!(t.draft_of(t.selected_role().unwrap()).permissions & BAN, 0);
        // Switching one off that the user does not hold is fine.
        send(&mut app, RolesMsg::Perm(SEND, false));
        let t = tab(&app);
        assert_eq!(t.draft_of(t.selected_role().unwrap()).permissions & SEND, 0);
    }

    #[tokio::test]
    async fn roles_above_the_user_and_everyones_name_are_read_only() {
        let mut app = open_tab().await;
        send(&mut app, RolesMsg::Select(rid("admin")));
        send(&mut app, RolesMsg::Name("Boss".into()));
        assert!(tab(&app).drafts.is_empty());
        let g = community(&app).0;
        send(&mut app, RolesMsg::Select(RoleId::new(g.clone())));
        send(&mut app, RolesMsg::Name("Everybody".into()));
        send(&mut app, RolesMsg::Perm(SEND, false));
        let t = tab(&app);
        let d = t.draft_of(t.selected_role().unwrap());
        assert_eq!(d.name, "@everyone");
        assert_eq!(d.permissions & SEND, 0, "its permissions can change");
    }

    #[tokio::test]
    async fn saving_is_busy_until_the_answer_and_keeps_the_draft_on_failure() {
        let mut app = open_tab().await;
        send(&mut app, RolesMsg::Name("Friends".into()));
        send(&mut app, RolesMsg::Save);
        assert!(app.moderation.as_ref().unwrap().busy);
        send(
            &mut app,
            RolesMsg::Saved(rid("fans"), Err(BackendError("Not allowed.".into()))),
        );
        let m = app.moderation.as_ref().unwrap();
        assert!(!m.busy);
        assert_eq!(m.notice.as_deref(), Some("Not allowed."));
        assert!(m.roles.as_ref().unwrap().drafts.contains_key(&rid("fans")));
        send(&mut app, RolesMsg::Save);
        send(&mut app, RolesMsg::Saved(rid("fans"), Ok(())));
        let m = app.moderation.as_ref().unwrap();
        assert!(!m.busy);
        assert!(m.roles.as_ref().unwrap().drafts.is_empty());
    }

    #[tokio::test]
    async fn a_bad_draft_is_not_sent() {
        let mut app = open_tab().await;
        send(&mut app, RolesMsg::Color("zzz".into()));
        send(&mut app, RolesMsg::Save);
        let m = app.moderation.as_ref().unwrap();
        assert!(!m.busy);
        assert!(m.notice.is_some());
    }

    #[tokio::test]
    async fn a_reload_keeps_the_drafts() {
        let mut app = open_tab().await;
        send(&mut app, RolesMsg::Name("Friends".into()));
        let mut s = tab(&app).set.clone();
        s.roles[2].name = "Fans!".into();
        send(&mut app, RolesMsg::Loaded(Ok(s)));
        let t = tab(&app);
        assert_eq!(t.set.get(&rid("fans")).unwrap().name, "Fans!");
        assert_eq!(t.draft_of(t.selected_role().unwrap()).name, "Friends");
        // A draft of a role that is gone is dropped.
        let mut s = t.set.clone();
        s.roles.retain(|r| r.id != rid("fans"));
        send(&mut app, RolesMsg::Loaded(Ok(s)));
        let t = tab(&app);
        assert!(t.drafts.is_empty());
        assert_ne!(t.selected, Some(rid("fans")));
    }

    #[tokio::test]
    async fn a_new_role_needs_a_name_and_is_selected_when_made() {
        let mut app = open_tab().await;
        send(&mut app, RolesMsg::Create);
        assert!(!app.moderation.as_ref().unwrap().busy, "no name, no call");
        send(&mut app, RolesMsg::NewName("  Helpers ".into()));
        send(&mut app, RolesMsg::Create);
        assert!(app.moderation.as_ref().unwrap().busy);
        send(&mut app, RolesMsg::Created(Ok(rid("helpers"))));
        let m = app.moderation.as_ref().unwrap();
        assert!(!m.busy);
        let t = m.roles.as_ref().unwrap();
        assert!(t.new_name.is_empty());
        assert_eq!(t.selected, Some(rid("helpers")));
    }

    #[tokio::test]
    async fn moving_a_role_is_busy_until_the_answer() {
        let mut app = open_tab().await;
        send(&mut app, RolesMsg::Move(rid("admin"), false));
        assert!(!app.moderation.as_ref().unwrap().busy, "above the user");
        send(&mut app, RolesMsg::Move(rid("fans"), true));
        assert!(
            !app.moderation.as_ref().unwrap().busy,
            "it would trade with the user's own role"
        );
        send(&mut app, RolesMsg::Move(rid("fans"), false));
        assert!(
            !app.moderation.as_ref().unwrap().busy,
            "nothing below but @everyone"
        );
    }

    #[tokio::test]
    async fn deleting_asks_first_and_never_deletes_everyone() {
        let mut app = open_tab().await;
        send(&mut app, RolesMsg::Delete);
        assert!(!app.moderation.as_ref().unwrap().busy, "asked first");
        send(&mut app, RolesMsg::AskDelete);
        assert_eq!(tab(&app).confirm_delete, Some(rid("fans")));
        send(&mut app, RolesMsg::CancelDelete);
        assert_eq!(tab(&app).confirm_delete, None);
        send(&mut app, RolesMsg::AskDelete);
        send(&mut app, RolesMsg::Delete);
        assert!(app.moderation.as_ref().unwrap().busy);
        send(&mut app, RolesMsg::Deleted(Ok(())));
        assert!(!app.moderation.as_ref().unwrap().busy);
        assert_eq!(tab(&app).confirm_delete, None);
        let g = community(&app).0;
        send(&mut app, RolesMsg::Select(RoleId::new(g)));
        send(&mut app, RolesMsg::AskDelete);
        assert_eq!(tab(&app).confirm_delete, None, "@everyone stays");
    }

    fn open_profile(app: &mut App, user: &str) {
        let c = community(app);
        app.dialog = Some(crate::app::Dialog::Profile(Box::new(
            crate::app::ProfilePage {
                user: UserId::new(user),
                at: None,
                scope: crate::backend::ProfileScope {
                    community: Some(c),
                    dm: None,
                },
                view: None,
                error: None,
                roles: None,
                card: crate::view_profile::CardUi::default(),
            },
        )));
    }

    fn profile(app: &App) -> &crate::app::ProfilePage {
        match app.dialog.as_ref() {
            Some(crate::app::Dialog::Profile(p)) => p,
            _ => panic!("no profile open"),
        }
    }

    fn profile_view(app: &App, user: &str, roles: &[RoleInfo]) -> crate::backend::ProfileView {
        crate::backend::ProfileView {
            user: app.chat.as_ref().unwrap().me.clone(),
            root: user.into(),
            server: "example.org".into(),
            banner: None,
            bio: None,
            custom_status: None,
            mutual: vec![],
            roles: roles
                .iter()
                .map(|r| crate::backend::Role {
                    id: r.id.clone(),
                    name: r.name.clone(),
                    color: r.color,
                    rank: u32::try_from(r.position).unwrap(),
                    hoisted: false,
                    mentionable: r.mentionable,
                })
                .collect(),
            joined: None,
            created: None,
            note: None,
            mine: None,
        }
    }

    #[tokio::test]
    async fn the_checklist_offers_the_roles_the_user_may_give() {
        let mut app = signed_in().await;
        open_profile(&mut app, "ada");
        let s = set();
        let view = profile_view(&app, "ada", &[s.roles[2].clone()]);
        if let Some(crate::app::Dialog::Profile(p)) = &mut app.dialog {
            p.view = Some(view);
        }
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Open));
        assert!(profile(&app).roles.as_ref().unwrap().set.is_none());
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Loaded(
            UserId::new("ada"),
            Ok(s),
        )));
        let r = profile(&app).roles.as_ref().unwrap();
        assert!(r.set.is_some());
        assert_eq!(r.current, vec![rid("fans")]);
        assert!(r.chosen.contains(&rid("fans")));
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Toggle(rid("fans"), false)));
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Toggle(rid("admin"), true)));
        let r = profile(&app).roles.as_ref().unwrap();
        assert!(r.chosen.is_empty(), "admin is above the user");
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Save));
        assert!(profile(&app).roles.as_ref().unwrap().busy);
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Saved(
            UserId::new("ada"),
            Err(BackendError("Nope.".into())),
        )));
        let r = profile(&app).roles.as_ref().unwrap();
        assert!(!r.busy);
        assert_eq!(r.note.as_deref(), Some("Nope."));
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Saved(
            UserId::new("ada"),
            Ok(()),
        )));
        assert!(
            profile(&app).roles.as_ref().unwrap().set.is_some(),
            "saved: the chips stay while the profile is read again"
        );
    }

    #[tokio::test]
    async fn the_loaded_profile_brings_the_roles_that_can_be_changed() {
        let mut app = signed_in().await;
        open_profile(&mut app, "ada");
        let s = set();
        let view = profile_view(&app, "ada", &[s.roles[2].clone()]);
        let _ = app.update(Msg::ProfileLoaded(UserId::new("ada"), Ok(view)));
        assert!(profile(&app).roles.is_some(), "no button to press first");
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Loaded(
            UserId::new("ada"),
            Ok(s),
        )));
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Set(rid("fans"), false)));
        let r = profile(&app).roles.as_ref().unwrap();
        assert!(r.chosen.is_empty() && r.busy, "a chip's x saves at once");
    }

    #[tokio::test]
    async fn escape_closes_the_cards_menu_before_the_card() {
        use crate::view_profile::CardMsg;
        let mut app = signed_in().await;
        open_profile(&mut app, "ada");
        let _ = app.update(Msg::ProfileCard(CardMsg::Menu));
        assert!(profile(&app).card.menu);
        let _ = app.update(Msg::Escape);
        assert!(!profile(&app).card.menu);
        let _ = app.update(Msg::Escape);
        assert!(app.dialog.is_none());
    }

    #[tokio::test]
    async fn a_member_above_the_user_cannot_be_changed() {
        let mut app = signed_in().await;
        open_profile(&mut app, "ada");
        let s = set();
        let view = profile_view(&app, "ada", &[s.roles[0].clone()]);
        if let Some(crate::app::Dialog::Profile(p)) = &mut app.dialog {
            p.view = Some(view);
        }
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Open));
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Loaded(
            UserId::new("ada"),
            Ok(s),
        )));
        let r = profile(&app).roles.as_ref().unwrap();
        assert!(r.locked && r.note.is_some());
        let _ = app.update(Msg::MemberRoles(MemberRolesMsg::Save));
        assert!(!profile(&app).roles.as_ref().unwrap().busy);
    }
}
