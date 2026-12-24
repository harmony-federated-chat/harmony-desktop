// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Channel permission overwrites (harmony-chat §2.5.3) as the Permissions dialog edits them: the
//! "private channel" switch, who can see the channel, and the allow / inherit / deny choice per
//! permission. Pure logic; the dialog's widgets are in [`crate::view`], its messages in
//! [`crate::app`].

use std::collections::HashMap;

use crate::backend::{ADMINISTRATOR, CommunityId};

/// The permission that lets someone see a channel and be in its MLS group (spec §2.5.1).
pub const VIEW_CHANNEL: u64 = 1;

/// Bits that make sense in an overwrite (spec §2.5.1: scope "channel"), as the host accepts them.
pub const CHANNEL_SCOPE: u64 = 0x7FF | (0x3F << 18) | (1 << 25);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Role,
    Member,
}

/// One overwrite: what a role or a member is allowed and denied in a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overwrite {
    pub kind: Kind,
    /// Role ID or FID.
    pub id: String,
    pub allow: u64,
    pub deny: u64,
}

/// The three states of one permission in one overwrite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    Allow,
    Inherit,
    Deny,
}

/// What a channel has: its own overwrites, whether it uses its category's instead, and the
/// category's overwrites (empty without one).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChannelPerms {
    pub overwrites: Vec<Overwrite>,
    pub inherit: bool,
    /// The channel has a category.
    pub has_parent: bool,
    pub parent_name: String,
    pub parent: Vec<Overwrite>,
}

/// The overwrites to save, when they changed, and the new sync setting, when it changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub overwrites: Option<Vec<Overwrite>>,
    pub inherit: Option<bool>,
}

fn find<'a>(list: &'a [Overwrite], kind: Kind, id: &str) -> Option<&'a Overwrite> {
    list.iter().find(|o| o.kind == kind && o.id == id)
}

/// The state of one permission for a role or member.
pub fn tri(list: &[Overwrite], kind: Kind, id: &str, bit: u64) -> Tri {
    match find(list, kind, id) {
        Some(o) if o.allow & bit != 0 => Tri::Allow,
        Some(o) if o.deny & bit != 0 => Tri::Deny,
        _ => Tri::Inherit,
    }
}

/// Sets one permission for a role or member. An overwrite that ends up empty is removed.
pub fn set_tri(list: &mut Vec<Overwrite>, kind: Kind, id: &str, bit: u64, to: Tri) {
    let bit = bit & CHANNEL_SCOPE;
    let at = list.iter().position(|o| o.kind == kind && o.id == id);
    let i = at.unwrap_or_else(|| {
        list.push(Overwrite {
            kind,
            id: id.to_owned(),
            allow: 0,
            deny: 0,
        });
        list.len() - 1
    });
    let o = &mut list[i];
    o.allow &= !bit;
    o.deny &= !bit;
    match to {
        Tri::Allow => o.allow |= bit,
        Tri::Deny => o.deny |= bit,
        Tri::Inherit => {}
    }
    if o.allow == 0 && o.deny == 0 {
        list.remove(i);
    }
}

/// Whether `@everyone` (whose role ID is the community's) is denied the channel.
pub fn is_private(list: &[Overwrite], everyone: &str) -> bool {
    tri(list, Kind::Role, everyone, VIEW_CHANNEL) == Tri::Deny
}

/// Makes the channel private (`@everyone` is denied it) or public again. The roles and members
/// that were let in stay in the list, so switching back and forth loses nothing.
pub fn set_private(list: &mut Vec<Overwrite>, everyone: &str, on: bool) {
    let to = if on { Tri::Deny } else { Tri::Inherit };
    set_tri(list, Kind::Role, everyone, VIEW_CHANNEL, to);
}

/// Whether a role or member is let in explicitly.
pub fn can_view(list: &[Overwrite], kind: Kind, id: &str) -> bool {
    tri(list, kind, id, VIEW_CHANNEL) == Tri::Allow
}

/// Lets a role or member in, or takes that back.
pub fn set_can_view(list: &mut Vec<Overwrite>, kind: Kind, id: &str, on: bool) {
    let to = if on { Tri::Allow } else { Tri::Inherit };
    set_tri(list, kind, id, VIEW_CHANNEL, to);
}

/// The members let in one by one.
pub fn member_viewers(list: &[Overwrite]) -> Vec<&str> {
    list.iter()
        .filter(|o| o.kind == Kind::Member && o.allow & VIEW_CHANNEL != 0)
        .map(|o| o.id.as_str())
        .collect()
}

/// The roles and members that have an overwrite, roles first.
pub fn subjects(list: &[Overwrite]) -> Vec<(Kind, String)> {
    let mut v: Vec<_> = list.iter().map(|o| (o.kind, o.id.clone())).collect();
    v.sort();
    v
}

/// Where the signed-in member stands: what the host goes by when it takes a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rights {
    pub owner: bool,
    pub me: String,
    pub owner_id: String,
    /// The member's permissions in the community.
    pub base: u64,
    /// The position of their highest role.
    pub position: i32,
    pub role_positions: HashMap<String, i32>,
    /// The roles of each member, by FID.
    pub member_roles: HashMap<String, Vec<String>>,
}

const SEND_MESSAGES: u64 = 1 << 1;
/// `EMBED_LINKS`, `ATTACH_FILES` and `MENTION_EVERYONE`, which go with sending.
const WITH_SENDING: u64 = (1 << 4) | (1 << 5) | (1 << 6);

/// The permissions the member holds in a channel with these overwrites (spec §2.5.4). All bits
/// for the owner and administrators.
fn held(r: &Rights, everyone: &str, list: &[Overwrite]) -> u64 {
    if r.owner || r.base & ADMINISTRATOR != 0 {
        return u64::MAX;
    }
    let apply = |p: u64, allow: u64, deny: u64| (p & !deny) | allow;
    let one = |p, kind, id| find(list, kind, id).map_or(p, |o| apply(p, o.allow, o.deny));
    let p = one(r.base, Kind::Role, everyone);
    let mine = r.member_roles.get(&r.me);
    let (allow, deny) = list
        .iter()
        .filter(|o| o.kind == Kind::Role && mine.is_some_and(|m| m.contains(&o.id)))
        .fold((0, 0), |(a, d), o| (a | o.allow, d | o.deny));
    let p = one(apply(p, allow, deny), Kind::Member, &r.me);
    if p & VIEW_CHANNEL == 0 {
        p & !CHANNEL_SCOPE
    } else if p & SEND_MESSAGES == 0 {
        p & !WITH_SENDING
    } else {
        p
    }
}

/// Whether a role or member is below the signed-in member's highest role.
fn below(r: &Rights, kind: Kind, id: &str) -> bool {
    let position = |role: &String| r.role_positions.get(role).copied();
    match kind {
        Kind::Role => r.role_positions.get(id).is_none_or(|p| *p < r.position),
        Kind::Member if id == r.me => true,
        Kind::Member if id == r.owner_id => false,
        Kind::Member => r
            .member_roles
            .get(id)
            .is_none_or(|roles| roles.iter().filter_map(position).max().unwrap_or(0) < r.position),
    }
}

/// Whether the host takes the change from `was` to `next` (spec §2.5.3): only bits held in the
/// channel change, and denying, or taking an allowance away, is for those below.
pub fn may_change(r: &Rights, everyone: &str, was: &[Overwrite], next: &[Overwrite]) -> bool {
    if r.owner {
        return true;
    }
    let mine = held(r, everyone, was);
    let bits =
        |list, o: &Overwrite| find(list, o.kind, &o.id).map_or((0, 0), |o| (o.allow, o.deny));
    was.iter().chain(next).all(|o| {
        let (was_allow, was_deny) = bits(was, o);
        let (allow, deny) = bits(next, o);
        let changed = (was_allow ^ allow) | (was_deny ^ deny);
        let takes = (deny & !was_deny) | (was_allow & !allow);
        changed & !mine == 0 && (takes == 0 || below(r, o.kind, &o.id))
    })
}

/// What a member picked from the list is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// Let the member see the channel.
    Viewer,
    /// Show the member's permissions in the advanced part.
    Subject,
}

/// Messages of the Permissions dialog.
#[derive(Debug, Clone)]
pub enum ChanPermsMsg {
    Loaded(Result<ChannelPerms, crate::backend::BackendError>),
    /// The community's roles and where the user stands among them.
    Rights(Result<crate::backend::RoleSet, crate::backend::BackendError>),
    Private(bool),
    RoleView(String, bool),
    RemoveMember(String),
    Synced(bool),
    Advanced(bool),
    Subject(Kind, String),
    SetPerm(u64, Tri),
    /// Drop all overwrites of the shown role or member.
    ClearSubject,
    Picking(Option<Pick>),
    Filter(String),
    Picked(String),
    Save,
    Saved(Result<(), crate::backend::BackendError>),
}

/// The state of the Permissions dialog.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    pub community: CommunityId,
    /// The channel or category.
    pub id: String,
    pub name: String,
    pub category: bool,
    /// `@everyone`'s role ID.
    pub everyone: String,
    /// The roles that can be let in, as (ID, name), without `@everyone`.
    pub roles: Vec<(String, String)>,
    /// The members that can be picked, as (FID, name).
    pub members: Vec<(String, String)>,
    /// `None` while loading.
    pub loaded: Option<ChannelPerms>,
    list: Vec<Overwrite>,
    inherit: bool,
    pub advanced: bool,
    /// The role or member whose permissions the advanced part shows.
    pub subject: Option<(Kind, String)>,
    /// The member picker is open, for letting someone in or for the advanced part.
    pub picking: Option<Pick>,
    pub filter: String,
    pub busy: bool,
    pub error: Option<String>,
    /// `None` while unknown: then nothing is locked, and the host refuses what it must.
    pub rights: Option<Rights>,
}

impl Editor {
    pub fn new(
        community: CommunityId,
        id: String,
        name: String,
        category: bool,
        roles: Vec<(String, String)>,
        members: Vec<(String, String)>,
    ) -> Self {
        Self {
            everyone: community.0.clone(),
            community,
            id,
            name,
            category,
            roles,
            members,
            loaded: None,
            list: Vec::new(),
            inherit: false,
            advanced: false,
            subject: None,
            picking: None,
            filter: String::new(),
            busy: false,
            error: None,
            rights: None,
        }
    }

    pub fn load(&mut self, perms: ChannelPerms) {
        self.list.clone_from(&perms.overwrites);
        self.inherit = perms.inherit && perms.has_parent;
        self.loaded = Some(perms);
    }

    /// The channel uses its category's overwrites.
    pub fn synced(&self) -> bool {
        self.inherit
    }

    /// The overwrites in force: the category's while synced.
    pub fn effective(&self) -> &[Overwrite] {
        match &self.loaded {
            Some(p) if self.inherit => &p.parent,
            _ => &self.list,
        }
    }

    /// Turns the sync with the category on or off. Turning it off keeps what the category had
    /// as the channel's own overwrites, so nothing changes until something is edited.
    pub fn set_synced(&mut self, on: bool) {
        let Some(p) = &self.loaded else { return };
        if !p.has_parent || on == self.inherit {
            return;
        }
        if on {
            self.list.clone_from(&p.overwrites);
        } else {
            self.list.clone_from(&p.parent);
        }
        self.inherit = on;
    }

    /// Edits the overwrites; a synced channel stops being synced first.
    pub fn edit(&mut self, f: impl FnOnce(&mut Vec<Overwrite>)) {
        if self.loaded.is_none() {
            return;
        }
        self.set_synced(false);
        f(&mut self.list);
    }

    /// Whether the overwrites may become what `change` makes of them.
    pub fn may(&self, change: impl FnOnce(&mut Vec<Overwrite>)) -> bool {
        let mut next = self.effective().to_vec();
        change(&mut next);
        self.takes(&next)
    }

    /// Whether the sync with the category may be turned on or off: both end with the
    /// category's overwrites in force.
    pub fn may_sync(&self) -> bool {
        self.loaded.as_ref().is_none_or(|p| self.takes(&p.parent))
    }

    /// Going by what is in force on the host, not by what was changed here since.
    fn takes(&self, next: &[Overwrite]) -> bool {
        let (Some(p), Some(r)) = (&self.loaded, &self.rights) else {
            return true;
        };
        let was = if p.inherit && p.has_parent {
            &p.parent
        } else {
            &p.overwrites
        };
        may_change(r, &self.everyone, was, next)
    }

    pub fn private(&self) -> bool {
        is_private(self.effective(), &self.everyone)
    }

    pub fn set_private(&mut self, on: bool) {
        let e = self.everyone.clone();
        self.edit(|l| set_private(l, &e, on));
    }

    pub fn set_role_view(&mut self, role: &str, on: bool) {
        self.edit(|l| set_can_view(l, Kind::Role, role, on));
    }

    pub fn set_member_view(&mut self, fid: &str, on: bool) {
        self.edit(|l| set_can_view(l, Kind::Member, fid, on));
    }

    /// Removes every overwrite of a role or member.
    pub fn clear(&mut self, kind: Kind, id: &str) {
        self.edit(|l| l.retain(|o| !(o.kind == kind && o.id == id)));
    }

    /// The members matching the filter, for the picker.
    pub fn matching_members(&self) -> Vec<&(String, String)> {
        let q = self.filter.trim().to_lowercase();
        self.members
            .iter()
            .filter(|(f, n)| q.is_empty() || n.to_lowercase().contains(&q) || f.contains(&q))
            .take(8)
            .collect()
    }

    pub fn set_perm(&mut self, kind: Kind, id: &str, bit: u64, to: Tri) {
        self.edit(|l| set_tri(l, kind, id, bit, to));
    }

    /// What the host gets; `None` when nothing changed.
    pub fn patch(&self) -> Option<Patch> {
        let p = self.loaded.as_ref()?;
        let overwrites = (!self.inherit && self.list != p.overwrites).then(|| self.list.clone());
        let inherit = (p.has_parent && self.inherit != p.inherit).then_some(self.inherit);
        (overwrites.is_some() || inherit.is_some()).then_some(Patch {
            overwrites,
            inherit,
        })
    }

    /// The name shown for a role or member.
    pub fn label(&self, kind: Kind, id: &str) -> String {
        let from = match kind {
            Kind::Role if id == self.everyone => return "@everyone".to_owned(),
            Kind::Role => &self.roles,
            Kind::Member => &self.members,
        };
        from.iter()
            .find(|(i, _)| i == id)
            .map_or_else(|| id.to_owned(), |(_, n)| n.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEND: u64 = 1 << 1;
    const EVERYONE: &str = "C1";

    fn ow(kind: Kind, id: &str, allow: u64, deny: u64) -> Overwrite {
        Overwrite {
            kind,
            id: id.into(),
            allow,
            deny,
        }
    }

    fn editor(perms: ChannelPerms) -> Editor {
        let mut e = Editor::new(
            CommunityId::new(EVERYONE),
            "ch".into(),
            "secret".into(),
            false,
            vec![("R1".into(), "Mods".into())],
            vec![("bob@x.org".into(), "Bob".into())],
        );
        e.load(perms);
        e
    }

    fn own(overwrites: Vec<Overwrite>) -> ChannelPerms {
        ChannelPerms {
            overwrites,
            ..ChannelPerms::default()
        }
    }

    #[test]
    fn a_permission_goes_through_allow_deny_and_inherit() {
        let mut l = Vec::new();
        assert_eq!(tri(&l, Kind::Role, "R1", SEND), Tri::Inherit);
        set_tri(&mut l, Kind::Role, "R1", SEND, Tri::Allow);
        assert_eq!(l, [ow(Kind::Role, "R1", SEND, 0)]);
        set_tri(&mut l, Kind::Role, "R1", SEND, Tri::Deny);
        assert_eq!(l, [ow(Kind::Role, "R1", 0, SEND)]);
        assert_eq!(tri(&l, Kind::Role, "R1", SEND), Tri::Deny);
        set_tri(&mut l, Kind::Role, "R1", SEND, Tri::Inherit);
        assert!(l.is_empty(), "an empty overwrite is dropped");
    }

    #[test]
    fn other_bits_and_other_subjects_are_left_alone() {
        let mut l = vec![
            ow(Kind::Role, "R1", SEND | 1, 0),
            ow(Kind::Member, "R1", 0, SEND),
        ];
        set_tri(&mut l, Kind::Role, "R1", SEND, Tri::Deny);
        assert_eq!(l[0], ow(Kind::Role, "R1", 1, SEND));
        assert_eq!(l[1], ow(Kind::Member, "R1", 0, SEND));
    }

    #[test]
    fn bits_outside_the_channel_scope_are_never_written() {
        let mut l = Vec::new();
        set_tri(&mut l, Kind::Role, "R1", 1 << 31, Tri::Allow);
        assert!(l.is_empty());
    }

    #[test]
    fn private_denies_view_to_everyone_and_keeps_the_roles_let_in() {
        let mut l = Vec::new();
        set_can_view(&mut l, Kind::Role, "R1", true);
        assert!(!is_private(&l, EVERYONE));
        set_private(&mut l, EVERYONE, true);
        assert!(is_private(&l, EVERYONE));
        assert!(can_view(&l, Kind::Role, "R1"));
        set_private(&mut l, EVERYONE, false);
        assert!(!is_private(&l, EVERYONE));
        assert!(can_view(&l, Kind::Role, "R1"));
        assert_eq!(l.len(), 1, "@everyone's overwrite is gone");
    }

    #[test]
    fn private_replaces_an_allow_for_everyone() {
        let mut l = vec![ow(Kind::Role, EVERYONE, VIEW_CHANNEL | SEND, 0)];
        set_private(&mut l, EVERYONE, true);
        assert_eq!(l, [ow(Kind::Role, EVERYONE, SEND, VIEW_CHANNEL)]);
    }

    #[test]
    fn members_are_let_in_and_listed() {
        let mut l = Vec::new();
        set_can_view(&mut l, Kind::Member, "bob@x.org", true);
        set_can_view(&mut l, Kind::Role, "R1", true);
        assert_eq!(member_viewers(&l), ["bob@x.org"]);
        set_can_view(&mut l, Kind::Member, "bob@x.org", false);
        assert!(member_viewers(&l).is_empty());
        assert_eq!(subjects(&l), [(Kind::Role, "R1".to_owned())]);
    }

    #[test]
    fn the_editor_makes_a_private_channel_for_a_role() {
        let mut e = editor(own(vec![]));
        assert_eq!(e.patch(), None);
        e.set_private(true);
        e.set_role_view("R1", true);
        assert!(e.private());
        let p = e.patch().unwrap();
        assert_eq!(p.inherit, None);
        let list = p.overwrites.unwrap();
        assert!(is_private(&list, EVERYONE) && can_view(&list, Kind::Role, "R1"));
        // Undoing it by hand is no change.
        e.set_role_view("R1", false);
        e.set_private(false);
        assert_eq!(e.patch(), None);
    }

    #[test]
    fn a_synced_channel_shows_its_categorys_overwrites() {
        let parent = vec![ow(Kind::Role, EVERYONE, 0, VIEW_CHANNEL)];
        let e = editor(ChannelPerms {
            inherit: true,
            has_parent: true,
            parent,
            ..ChannelPerms::default()
        });
        assert!(e.synced() && e.private());
        assert_eq!(e.patch(), None);
    }

    #[test]
    fn editing_a_synced_channel_unsyncs_it_and_keeps_the_categorys_overwrites() {
        let parent = vec![ow(Kind::Role, EVERYONE, 0, VIEW_CHANNEL)];
        let mut e = editor(ChannelPerms {
            inherit: true,
            has_parent: true,
            parent: parent.clone(),
            ..ChannelPerms::default()
        });
        e.set_role_view("R1", true);
        assert!(!e.synced());
        assert!(e.private(), "the category's rules came along");
        let p = e.patch().unwrap();
        assert_eq!(p.inherit, Some(false));
        let list = p.overwrites.unwrap();
        assert!(can_view(&list, Kind::Role, "R1") && is_private(&list, EVERYONE));
        // Syncing again drops the changes.
        e.set_synced(true);
        assert_eq!(e.patch(), None);
    }

    #[test]
    fn only_a_channel_in_a_category_can_sync() {
        let mut e = editor(own(vec![]));
        e.set_synced(true);
        assert!(!e.synced());
        let mut e = editor(ChannelPerms {
            has_parent: true,
            ..ChannelPerms::default()
        });
        e.set_synced(true);
        assert_eq!(e.patch().unwrap().inherit, Some(true));
    }

    #[test]
    fn the_sync_may_change_whatever_the_channel_stored_before() {
        // Synced, with old overwrites of its own that hold a bit the moderator lacks.
        let mut e = editor(ChannelPerms {
            overwrites: vec![ow(Kind::Role, "low", HISTORY, 0)],
            inherit: true,
            has_parent: true,
            ..ChannelPerms::default()
        });
        e.rights = Some(rights());
        assert!(e.may_sync());
    }

    #[test]
    fn nothing_is_edited_before_the_channel_loaded() {
        let mut e = Editor::new(
            CommunityId::new(EVERYONE),
            "c".into(),
            "c".into(),
            false,
            vec![],
            vec![],
        );
        e.set_private(true);
        assert_eq!(e.patch(), None);
        assert!(!e.private());
    }

    #[test]
    fn clearing_a_subject_removes_all_its_overwrites() {
        let mut e = editor(own(vec![ow(Kind::Role, "R1", SEND, VIEW_CHANNEL << 2)]));
        e.clear(Kind::Role, "R1");
        assert_eq!(e.patch().unwrap().overwrites, Some(vec![]));
    }

    #[test]
    fn the_picker_filters_members_by_name() {
        let mut e = editor(own(vec![]));
        assert_eq!(e.matching_members().len(), 1);
        e.filter = "zz".into();
        assert!(e.matching_members().is_empty());
        e.filter = "BO".into();
        assert_eq!(e.matching_members().len(), 1);
    }

    #[test]
    fn labels_name_roles_members_and_everyone() {
        let e = editor(own(vec![]));
        assert_eq!(e.label(Kind::Role, EVERYONE), "@everyone");
        assert_eq!(e.label(Kind::Role, "R1"), "Mods");
        assert_eq!(e.label(Kind::Member, "bob@x.org"), "Bob");
        assert_eq!(e.label(Kind::Member, "zed@x.org"), "zed@x.org");
    }

    const HISTORY: u64 = 1 << 2;

    /// A moderator: may see and send, their role is at 5; "low" is below, "high" above.
    fn rights() -> Rights {
        Rights {
            owner: false,
            me: "me@x".into(),
            owner_id: "boss@x".into(),
            base: VIEW_CHANNEL | SEND,
            position: 5,
            role_positions: [("g", 0), ("low", 1), ("mods", 5), ("high", 9)]
                .map(|(r, p)| (r.to_owned(), p))
                .into(),
            member_roles: [("me@x", "mods"), ("new@x", "low"), ("peer@x", "mods")]
                .map(|(m, r)| (m.to_owned(), vec![r.to_owned()]))
                .into(),
        }
    }

    fn may(was: &[Overwrite], next: &[Overwrite]) -> bool {
        may_change(&rights(), "g", was, next)
    }

    #[test]
    fn only_bits_held_in_the_channel_can_be_changed() {
        assert!(!may(&[], &[ow(Kind::Role, "low", HISTORY, 0)]));
        assert!(may(&[], &[ow(Kind::Role, "low", SEND, 0)]));
        // Denied in this channel: no longer held, so it cannot be given back.
        let was = [ow(Kind::Member, "me@x", 0, SEND)];
        assert!(!may(
            &was,
            &[was[0].clone(), ow(Kind::Role, "low", SEND, 0)]
        ));
        // What is untouched does not matter.
        let other = ow(Kind::Role, "high", HISTORY, 0);
        let next = [other.clone(), ow(Kind::Role, "low", SEND, 0)];
        assert!(may(std::slice::from_ref(&other), &next));
    }

    #[test]
    fn an_allowance_is_for_anybody_but_denying_only_for_those_below() {
        for (kind, id) in [
            (Kind::Role, "mods"),
            (Kind::Role, "high"),
            (Kind::Member, "boss@x"),
            (Kind::Member, "peer@x"),
        ] {
            assert!(may(&[], &[ow(kind, id, SEND, 0)]), "{id}");
            assert!(!may(&[ow(kind, id, SEND, 0)], &[]), "{id}: taken away");
            assert!(!may(&[], &[ow(kind, id, 0, SEND)]), "{id}: denied");
        }
        for (kind, id) in [
            (Kind::Role, "low"),
            (Kind::Role, "g"),
            (Kind::Member, "new@x"),
            (Kind::Member, "me@x"),
        ] {
            assert!(may(&[], &[ow(kind, id, 0, SEND)]), "{id}: denied");
            assert!(may(&[ow(kind, id, SEND, 0)], &[]), "{id}: taken away");
        }
    }

    #[test]
    fn the_owner_may_do_everything() {
        let r = Rights {
            owner: true,
            ..rights()
        };
        let next = [ow(Kind::Role, "high", 0, HISTORY)];
        assert!(may_change(&r, "g", &[], &next));
    }

    #[test]
    fn the_dialog_locks_what_the_host_would_refuse() {
        let mut e = Editor::new(
            CommunityId("g".into()),
            "c".into(),
            "c".into(),
            false,
            vec![],
            vec![],
        );
        e.load(ChannelPerms {
            overwrites: vec![ow(Kind::Role, "high", VIEW_CHANNEL, 0)],
            ..ChannelPerms::default()
        });
        // Not known yet: nothing is locked.
        assert!(e.may(|l| set_tri(l, Kind::Role, "low", HISTORY, Tri::Allow)));
        e.rights = Some(rights());
        assert!(!e.may(|l| set_tri(l, Kind::Role, "low", HISTORY, Tri::Allow)));
        assert!(!e.may(|l| set_can_view(l, Kind::Role, "high", false)));
        assert!(e.may(|l| set_can_view(l, Kind::Role, "low", true)));
    }
}
