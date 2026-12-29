// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The menu on a user: right-click a member in the list, or the name or avatar of a message's
//! author. Everyone gets Profile, Message and Mention; moderators get Roles, Time out, Kick and
//! Ban for members below them, each behind a confirmation. Deleting other people's messages
//! (`MANAGE_MESSAGES`) also asks here.

use std::sync::Arc;

use iced::Task;

use crate::app::{App, Dialog, DialogOk, Form, Msg, Res};
use crate::backend::{Backend, ChannelId, CommunityId, MemberAction, MessageId, ModPerms, UserId};
use crate::operator::OperatorMsg;
use crate::state::{Chat, Nav};
use crate::wayout::BlockMsg;

/// The lengths offered for a timeout, in seconds, with their labels.
pub const TIMEOUTS: [(u64, &str); 4] = [
    (600, "10 min"),
    (3_600, "1 hour"),
    (86_400, "1 day"),
    (604_800, "1 week"),
];

/// One line of the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Profile,
    Message,
    Mention,
    Block,
    Unblock,
    /// "Report this server", on somebody from another one.
    ReportServer,
    Roles,
    Timeout(u64),
    Kick,
    Ban,
}

/// What decides which lines a user's menu has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subject {
    /// The menu is on the signed-in user.
    pub is_me: bool,
    /// The menu is on a community's member (not in a DM).
    pub in_community: bool,
    pub perms: ModPerms,
    /// Position of the highest role of the signed-in user, and of the person the menu is on.
    pub my_rank: u32,
    pub their_rank: u32,
    /// The person owns the community.
    pub their_owner: bool,
    /// The signed-in user has blocked the person.
    pub blocked: bool,
    /// The person is from another server.
    pub foreign: bool,
}

impl Subject {
    /// Whether the signed-in user may act on this person at all: not on themselves, not on the
    /// owner, and only on someone whose top role is below theirs (the owner may on everybody).
    pub fn may_act(&self) -> bool {
        self.in_community
            && !self.is_me
            && !self.their_owner
            && (self.perms.owner || self.my_rank > self.their_rank)
    }
}

/// The lines of the menu, in order.
pub fn items(s: &Subject) -> Vec<Item> {
    let mut out = vec![Item::Profile];
    if !s.is_me {
        if !s.blocked {
            out.push(Item::Message);
        }
        out.push(Item::Mention);
        out.push(if s.blocked {
            Item::Unblock
        } else {
            Item::Block
        });
        if s.foreign {
            out.push(Item::ReportServer);
        }
    }
    if s.may_act() {
        if s.perms.manage_roles {
            out.push(Item::Roles);
        }
        if s.perms.kick {
            out.extend(TIMEOUTS.iter().map(|(secs, _)| Item::Timeout(*secs)));
            out.push(Item::Kick);
        }
        if s.perms.ban {
            out.push(Item::Ban);
        }
    }
    out
}

/// What a confirmation dialog is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Member {
        community: CommunityId,
        user: UserId,
        name: String,
        action: MemberAction,
    },
    /// Somebody else's message.
    Message { channel: ChannelId, id: MessageId },
}

impl Target {
    /// The question and the label of the button.
    pub fn words(&self) -> (String, &'static str) {
        match self {
            Self::Member {
                name,
                action: MemberAction::Kick,
                ..
            } => (format!("Kick {name}?"), "Kick"),
            Self::Member {
                name,
                action: MemberAction::Ban,
                ..
            } => (format!("Ban {name}?"), "Ban"),
            Self::Member {
                name,
                action: MemberAction::Timeout(secs),
                ..
            } => (
                format!("Time {name} out for {}?", timeout_label(*secs)),
                "Time out",
            ),
            Self::Message { .. } => ("Delete this message?".into(), "Delete"),
        }
    }

    /// What the dialog explains.
    pub fn body(&self) -> &'static str {
        match self {
            Self::Member {
                action: MemberAction::Kick,
                ..
            } => "They leave the community and can join again with an invite.",
            Self::Member {
                action: MemberAction::Ban,
                ..
            } => "They leave the community and can't join again until you lift the ban.",
            Self::Member { .. } => {
                "They can read but not write, react or join voice until it ends."
            }
            Self::Message { .. } => "It disappears for everyone. This can't be undone.",
        }
    }
}

fn timeout_label(secs: u64) -> &'static str {
    TIMEOUTS
        .iter()
        .find(|(s, _)| *s == secs)
        .map_or("a while", |(_, l)| l)
}

/// Does what a confirmed dialog asked for, and says what to show afterwards.
pub async fn run(b: Arc<dyn Backend>, what: Target, reason: String) -> Res<DialogOk> {
    let reason = Some(reason.trim().to_owned()).filter(|r| !r.is_empty());
    match what {
        Target::Member {
            community,
            user,
            name,
            action,
        } => {
            b.moderate_member(community.clone(), user, action, reason)
                .await?;
            let text = match action {
                MemberAction::Kick => format!("{name} was kicked."),
                MemberAction::Ban => format!("{name} was banned."),
                MemberAction::Timeout(secs) => {
                    format!("{name} is timed out for {}.", timeout_label(secs))
                }
            };
            Ok(DialogOk::Moderated(community, text))
        }
        Target::Message { channel, id } => {
            b.delete_message(channel.clone(), id.clone()).await?;
            Ok(DialogOk::Deleted(channel, id))
        }
    }
}

impl Chat {
    /// What decides the menu of `user`, in the open community (or DM).
    #[cfg(test)]
    pub fn menu_subject(&self, user: &UserId) -> Subject {
        self.menu_subject_in(&self.nav, user)
    }

    /// As [`Chat::menu_subject`], for the conversation `nav`.
    /// The server of somebody from another one.
    pub fn server_of_user(&self, nav: &Nav, user: &UserId) -> Option<String> {
        let handle = &self.user_in(nav, user)?.handle;
        crate::operator::other_server(handle, &self.me.handle)
    }

    pub fn menu_subject_in(&self, nav: &Nav, user: &UserId) -> Subject {
        let Nav::Channel(g, _) = nav else {
            return Subject {
                is_me: *user == self.me.id,
                in_community: false,
                perms: ModPerms::default(),
                my_rank: 0,
                their_rank: 0,
                their_owner: false,
                blocked: self.is_blocked(user),
                foreign: self.server_of_user(nav, user).is_some(),
            };
        };
        let d = self.detail(g);
        let rank = |u: &UserId| {
            d.and_then(|d| {
                let m = d.members.iter().find(|m| &m.user == u)?;
                d.roles
                    .iter()
                    .filter(|r| m.roles.contains(&r.id))
                    .map(|r| r.rank)
                    .max()
            })
            .unwrap_or(0)
        };
        Subject {
            foreign: self.server_of_user(nav, user).is_some(),
            is_me: *user == self.me.id,
            in_community: d.is_some(),
            perms: d.map(|d| d.perms).unwrap_or_default(),
            my_rank: rank(&self.me.id),
            their_rank: rank(user),
            their_owner: d.is_some_and(|d| d.owner.as_ref() == Some(user)),
            blocked: self.is_blocked(user),
        }
    }

    /// Whether the signed-in user may delete other people's messages in `channel`.
    pub fn can_delete_others(&self, channel: &ChannelId) -> bool {
        self.perms_of_channel(channel).manage_messages
    }
}

/// Messages of the user menu.
#[derive(Debug, Clone)]
pub enum UserMenuMsg {
    /// Right click on somebody.
    Open(UserId),
    /// Right click on somebody in the conversation of this channel.
    OpenIn(UserId, ChannelId),
    /// A line was chosen.
    Pick(UserId, Item),
    /// "Delete" on somebody else's message was pressed.
    DeleteMessage(ChannelId, MessageId),
}

impl App {
    pub(crate) fn update_user_menu(&mut self, msg: UserMenuMsg) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        match msg {
            UserMenuMsg::Open(user) => {
                let nav = chat.nav.clone();
                self.dialog = Some(Dialog::UserMenu(user, crate::pointer::position(), nav));
            }
            UserMenuMsg::OpenIn(user, channel) => {
                let nav = chat.nav_of(&channel);
                self.dialog = Some(Dialog::UserMenu(user, crate::pointer::position(), nav));
            }
            UserMenuMsg::DeleteMessage(channel, id) => {
                if chat.can_delete_others(&channel) {
                    self.dialog = Some(Dialog::ModConfirm(
                        Target::Message { channel, id },
                        Form::default(),
                    ));
                }
            }
            UserMenuMsg::Pick(user, item) => {
                // Where the menu was opened.
                let nav = match &self.dialog {
                    Some(Dialog::UserMenu(_, _, nav)) => nav.clone(),
                    _ => chat.nav.clone(),
                };
                // Checked again: the menu may be stale (roles change while it is open).
                if !items(&chat.menu_subject_in(&nav, &user)).contains(&item) {
                    self.dialog = None;
                    return Task::none();
                }
                let name = chat.user_name_in(&nav, &user);
                let community = match &nav {
                    Nav::Channel(g, _) => Some(g.clone()),
                    _ => None,
                };
                self.dialog = None;
                let member = |action| {
                    community.clone().map(|community| Target::Member {
                        community,
                        user: user.clone(),
                        name: name.clone(),
                        action,
                    })
                };
                let target = match item {
                    Item::Profile => return self.open_profile(user, &nav),
                    Item::Message => return self.update(Msg::OpenDm(user)),
                    Item::Mention => return self.insert_mention(&nav, &name),
                    Item::Block => return self.update(BlockMsg::Ask(user, nav).into()),
                    Item::Unblock => return self.update(BlockMsg::Unblock(user).into()),
                    Item::ReportServer => {
                        let Some(chat) = &self.chat else {
                            return Task::none();
                        };
                        let Some(domain) = chat.server_of_user(&nav, &user) else {
                            return Task::none();
                        };
                        return self.update(OperatorMsg::ReportServer(domain).into());
                    }
                    Item::Roles => {
                        // The checklist opens once the profile has loaded (see `Msg::Tick`).
                        self.demo_member_roles = Some(user.clone());
                        return self.open_profile(user, &nav);
                    }
                    Item::Timeout(secs) => member(MemberAction::Timeout(secs)),
                    Item::Kick => member(MemberAction::Kick),
                    Item::Ban => member(MemberAction::Ban),
                };
                if let Some(t) = target {
                    self.dialog = Some(Dialog::ModConfirm(t, Form::default()));
                }
            }
        }
        Task::none()
    }

    /// Puts `@name ` into the composer, at the cursor.
    fn insert_mention(&mut self, nav: &Nav, name: &str) -> Task<Msg> {
        use iced::widget::{operation, text_editor};
        let paste =
            text_editor::Action::Edit(text_editor::Edit::Paste(Arc::new(format!("@{name} "))));
        // A chat beside the main one has its own box.
        if let Some(id) = self.extras.find(nav)
            && let Some(x) = self.extras.get_mut(id)
        {
            x.ui.draft.perform(paste);
            return Task::none();
        }
        self.composer.perform(paste);
        operation::focus("composer")
    }

    /// The confirmation was answered with "go": ask the backend.
    pub(crate) fn submit_mod_confirm(&mut self) -> Task<Msg> {
        let Some(Dialog::ModConfirm(what, form)) = &mut self.dialog else {
            return Task::none();
        };
        if form.busy {
            return Task::none();
        }
        form.busy = true;
        let (what, reason) = (what.clone(), form.a.clone());
        self.call(move |b| Box::pin(run(b, what, reason)), Msg::DialogDone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{
        Category, CommunityDetail, Expressions, Member, Presence, Role, RoleId, User,
    };
    use crate::mock::MockBackend;

    fn subject(perms: ModPerms, my_rank: u32, their_rank: u32) -> Subject {
        Subject {
            is_me: false,
            in_community: true,
            perms,
            my_rank,
            their_rank,
            their_owner: false,
            blocked: false,
            foreign: false,
        }
    }

    #[test]
    fn the_menu_offers_block_or_unblock_but_not_on_oneself() {
        let mut s = subject(ModPerms::default(), 0, 0);
        assert!(items(&s).contains(&Item::Block));
        assert!(items(&s).contains(&Item::Message));
        s.blocked = true;
        assert!(items(&s).contains(&Item::Unblock) && !items(&s).contains(&Item::Block));
        assert!(!items(&s).contains(&Item::Message), "nobody writes to them");
        s.is_me = true;
        assert!(!items(&s).contains(&Item::Unblock));
    }

    fn mod_perms() -> ModPerms {
        ModPerms {
            kick: true,
            ban: true,
            manage_roles: true,
            ..ModPerms::default()
        }
    }

    fn has_mod_items(v: &[Item]) -> bool {
        v.iter()
            .any(|i| matches!(i, Item::Roles | Item::Timeout(_) | Item::Kick | Item::Ban))
    }

    #[test]
    fn everybody_gets_profile_message_and_mention() {
        let v = items(&subject(ModPerms::default(), 0, 0));
        assert_eq!(
            v,
            vec![Item::Profile, Item::Message, Item::Mention, Item::Block]
        );
    }

    #[test]
    fn a_moderator_gets_the_actions_their_permissions_allow() {
        let v = items(&subject(mod_perms(), 5, 1));
        assert!(v.contains(&Item::Roles) && v.contains(&Item::Kick) && v.contains(&Item::Ban));
        assert_eq!(
            v.iter().filter(|i| matches!(i, Item::Timeout(_))).count(),
            4
        );
        let kick_only = ModPerms {
            kick: true,
            ..ModPerms::default()
        };
        let v = items(&subject(kick_only, 5, 1));
        assert!(v.contains(&Item::Kick) && !v.contains(&Item::Ban) && !v.contains(&Item::Roles));
        let ban_only = ModPerms {
            ban: true,
            ..ModPerms::default()
        };
        let v = items(&subject(ban_only, 5, 1));
        assert!(v.contains(&Item::Ban) && !v.contains(&Item::Kick));
        assert!(!v.iter().any(|i| matches!(i, Item::Timeout(_))));
    }

    #[test]
    fn nobody_acts_on_themselves_the_owner_or_people_at_or_above_them() {
        let mut s = subject(mod_perms(), 5, 1);
        s.is_me = true;
        assert_eq!(items(&s), vec![Item::Profile]);
        let mut s = subject(mod_perms(), 5, 1);
        s.their_owner = true;
        assert!(!has_mod_items(&items(&s)));
        assert!(!has_mod_items(&items(&subject(mod_perms(), 5, 5))));
        assert!(!has_mod_items(&items(&subject(mod_perms(), 5, 7))));
    }

    #[test]
    fn the_owner_may_act_on_everybody_but_themselves_and_not_in_a_dm() {
        let owner = ModPerms {
            owner: true,
            ..ModPerms::all()
        };
        assert!(has_mod_items(&items(&subject(owner, 0, 9))));
        let mut dm = subject(owner, 0, 0);
        dm.in_community = false;
        assert!(!has_mod_items(&items(&dm)));
        let mut s = subject(owner, 0, 0);
        s.is_me = true;
        assert!(!has_mod_items(&items(&s)));
    }

    fn user(id: &str) -> User {
        User {
            id: UserId::new(id),
            name: id.into(),
            handle: format!("{id}@x.org"),
            presence: Presence::Online,
            status: crate::status::UserStatus::default(),
            avatar: None,
            bot: false,
            persona: None,
        }
    }

    fn role(id: &str, rank: u32) -> Role {
        Role {
            id: RoleId::new(id),
            name: id.into(),
            color: None,
            rank,
            hoisted: false,
            mentionable: false,
        }
    }

    /// Me (role "mod", rank 5), ada (rank 1), bob (rank 7), eve (the owner, rank 9), zed (none).
    fn chat(perms: ModPerms) -> Chat {
        let g = CommunityId::new("g1");
        let mut chat = Chat::new(user("me"));
        let member = |u: &str, r: &[&str]| Member {
            user: UserId::new(u),
            roles: r.iter().map(|r| RoleId::new(*r)).collect(),
            nick: None,
        };
        chat.set_detail(CommunityDetail {
            voice: vec![],
            community: crate::backend::Community {
                id: g.clone(),
                name: "G".into(),
                icon: None,
                banner: None,
                description: String::new(),
                host: String::new(),
            },
            categories: Vec::<Category>::new(),
            roles: vec![
                role("mod", 5),
                role("low", 1),
                role("high", 7),
                role("own", 9),
            ],
            members: vec![
                member("me", &["mod"]),
                member("ada", &["low"]),
                member("bob", &["high"]),
                member("eve", &["own"]),
                member("zed", &[]),
            ],
            users: ["ada", "bob", "eve", "zed"].map(user).to_vec(),
            perms,
            owner: Some(UserId::new("eve")),
            my_persona: None,
            expressions: Expressions::default(),
            integrations: crate::backend::Integrations::default(),
        });
        chat.nav = Nav::Channel(g, ChannelId::new("c1"));
        chat
    }

    /// A community is the main chat and a conversation with ada is open beside it: what is
    /// opened from that conversation is about its place.
    #[test]
    fn the_menu_and_profile_of_a_chat_beside_are_of_its_conversation() {
        let mut c = chat(ModPerms::all());
        c.add_dm(crate::app::test_dm_of("d1", vec![user("ada")]));
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        app.chat = Some(c);
        let (ada, d1) = (UserId::new("ada"), ChannelId::new("d1"));
        let _ = app.update(Msg::UserMenu(UserMenuMsg::OpenIn(ada.clone(), d1.clone())));
        let Some(Dialog::UserMenu(_, _, nav)) = &app.dialog else {
            panic!("no menu");
        };
        assert_eq!(*nav, Nav::Dm(d1.clone()));
        // Kick is a line of the community's menu, not of this one.
        let _ = app.update(Msg::UserMenu(UserMenuMsg::Pick(ada.clone(), Item::Kick)));
        assert!(app.dialog.is_none());
        let _ = app.update(Msg::OpenProfileIn(ada, d1.clone()));
        let Some(Dialog::Profile(page)) = &app.dialog else {
            panic!("no profile");
        };
        assert_eq!((&page.scope.community, &page.scope.dm), (&None, &Some(d1)));
    }

    #[test]
    fn the_subject_reads_ranks_and_the_owner_from_the_community() {
        let c = chat(mod_perms());
        let who = |u: &str| items(&c.menu_subject(&UserId::new(u)));
        assert!(who("ada").contains(&Item::Kick));
        assert!(who("zed").contains(&Item::Kick), "no role is below a role");
        assert!(!who("bob").contains(&Item::Kick), "above me");
        assert!(!who("eve").contains(&Item::Kick), "the owner");
        assert!(!who("me").contains(&Item::Kick), "myself");
    }

    #[test]
    fn in_a_dm_there_are_no_mod_items() {
        let mut c = chat(ModPerms::all());
        c.nav = Nav::Home;
        assert_eq!(
            items(&c.menu_subject(&UserId::new("ada"))),
            vec![Item::Profile, Item::Message, Item::Mention, Item::Block]
        );
    }

    fn app_with(chat: Chat) -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        app.chat = Some(chat);
        app
    }

    fn pick(app: &mut App, who: &str, item: Item) {
        let _ = app.update(Msg::UserMenu(UserMenuMsg::Pick(UserId::new(who), item)));
    }

    #[test]
    fn the_menu_opens_and_each_line_leads_where_it_says() {
        let mut app = app_with(chat(mod_perms()));
        let _ = app.update(Msg::UserMenu(UserMenuMsg::Open(UserId::new("ada"))));
        assert!(matches!(&app.dialog, Some(Dialog::UserMenu(u, ..)) if u.0 == "ada"));
        pick(&mut app, "ada", Item::Profile);
        assert!(matches!(&app.dialog, Some(Dialog::Profile(p)) if p.user.0 == "ada"));
        pick(&mut app, "ada", Item::Mention);
        assert!(app.dialog.is_none());
        assert!(app.composer.text().starts_with("@ada"));
        pick(&mut app, "ada", Item::Kick);
        assert!(matches!(
            &app.dialog,
            Some(Dialog::ModConfirm(Target::Member { action: MemberAction::Kick, .. }, f)) if !f.busy
        ));
        pick(&mut app, "ada", Item::Timeout(3_600));
        assert!(matches!(
            &app.dialog,
            Some(Dialog::ModConfirm(
                Target::Member {
                    action: MemberAction::Timeout(3_600),
                    ..
                },
                _
            ))
        ));
        pick(&mut app, "ada", Item::Roles);
        assert!(matches!(&app.dialog, Some(Dialog::Profile(_))));
        assert_eq!(app.demo_member_roles, Some(UserId::new("ada")));
    }

    #[test]
    fn a_line_the_user_may_not_use_does_nothing() {
        let mut app = app_with(chat(ModPerms::default()));
        pick(&mut app, "ada", Item::Ban);
        assert!(app.dialog.is_none());
        let mut app = app_with(chat(mod_perms()));
        pick(&mut app, "bob", Item::Kick);
        assert!(app.dialog.is_none());
    }

    #[test]
    fn deleting_somebody_elses_message_needs_manage_messages() {
        let ch = ChannelId::new("c1");
        let id = MessageId::new("m1");
        let ask = |app: &mut App| {
            let _ = app.update(Msg::UserMenu(UserMenuMsg::DeleteMessage(
                ch.clone(),
                id.clone(),
            )));
        };
        let mut app = app_with(chat(ModPerms::default()));
        ask(&mut app);
        assert!(app.dialog.is_none());
        let mut c = chat(ModPerms {
            manage_messages: true,
            ..ModPerms::default()
        });
        // The channel has to belong to the community.
        let g = CommunityId::new("g1");
        let mut d = c.detail(&g).unwrap().clone();
        d.categories.push(Category {
            id: crate::backend::CategoryId::new("cat"),
            name: "T".into(),
            channels: vec![crate::backend::Channel {
                id: ch.clone(),
                kind: crate::backend::ChannelKind::Text,
                name: "c".into(),
                topic: String::new(),
                unread: 0,
                mentions: 0,
                slowmode: 0,
                private: false,
            }],
        });
        c.set_detail(d);
        let mut app = app_with(c);
        ask(&mut app);
        assert!(matches!(
            &app.dialog,
            Some(Dialog::ModConfirm(Target::Message { .. }, _))
        ));
    }

    #[test]
    fn a_moderator_deletes_somebody_elses_thread_message_after_the_confirm() {
        let mut cht = chat(ModPerms {
            manage_messages: true,
            ..ModPerms::default()
        });
        let gid = CommunityId::new("g1");
        let mut det = cht.detail(&gid).unwrap().clone();
        det.categories.push(Category {
            id: crate::backend::CategoryId::new("cat"),
            name: "T".into(),
            channels: vec![crate::backend::Channel {
                id: ChannelId::new("c1"),
                kind: crate::backend::ChannelKind::Text,
                name: "c".into(),
                topic: String::new(),
                unread: 0,
                mentions: 0,
                slowmode: 0,
                private: false,
            }],
        });
        cht.set_detail(det);
        let tid = crate::backend::ThreadId::new("t1");
        cht.threads.open(&ChannelId::new("c1"), &tid);
        let msg = crate::backend::Message {
            dropped_pictures: vec![],
            emoji_pictures: vec![],
            id: MessageId::new("m9"),
            channel: ChannelId::new("c1"),
            author: UserId::new("ada"),
            content: "hi".into(),
            timestamp: 1,
            edited: false,
            reply_to: None,
            reactions: vec![],
            attachments: vec![],
            delivery: crate::backend::Delivery::Sent,
            device: None,
            sticker: None,
            thread: Some(tid.clone()),
            webhook: None,
            command: None,
        };
        cht.threads.on_page(
            &tid,
            crate::backend::MessagePage {
                messages: vec![msg],
                has_more: false,
            },
        );
        let mut app = app_with(cht);
        let _ = app.update(Msg::UserMenu(UserMenuMsg::DeleteMessage(
            ChannelId::new("c1"),
            MessageId::new("m9"),
        )));
        assert!(matches!(
            &app.dialog,
            Some(Dialog::ModConfirm(Target::Message { .. }, _))
        ));
        let _ = app.update(Msg::DialogDone(Ok(DialogOk::Deleted(
            ChannelId::new("c1"),
            MessageId::new("m9"),
        ))));
        assert!(app.chat.unwrap().threads.open.unwrap().messages.is_empty());
    }

    #[test]
    fn submitting_marks_the_dialog_busy_once_and_a_failure_closes_it_with_a_toast() {
        let mut app = app_with(chat(mod_perms()));
        pick(&mut app, "ada", Item::Ban);
        let _ = app.update(Msg::DialogSubmit);
        assert!(matches!(&app.dialog, Some(Dialog::ModConfirm(_, f)) if f.busy));
        let _ = app.update(Msg::DialogDone(Err(crate::backend::BackendError(
            "no".into(),
        ))));
        assert!(app.dialog.is_none());
        assert!(matches!(&app.toast, Some((t, _, crate::theme::ToastKind::Error)) if t == "no"));
    }

    #[tokio::test]
    async fn confirming_sends_the_right_call_with_the_reason() {
        let b = Arc::new(MockBackend::new());
        let g = CommunityId::new("g1");
        let target = |action| Target::Member {
            community: g.clone(),
            user: UserId::new("u-ada"),
            name: "Ada".into(),
            action,
        };
        let done = run(b.clone(), target(MemberAction::Ban), "  spam ".into())
            .await
            .unwrap();
        assert!(matches!(done, DialogOk::Moderated(_, t) if t == "Ada was banned."));
        run(b.clone(), target(MemberAction::Timeout(600)), String::new())
            .await
            .unwrap();
        run(b.clone(), target(MemberAction::Kick), String::new())
            .await
            .unwrap();
        let calls = b.mod_calls();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].action, MemberAction::Ban);
        assert_eq!(calls[0].reason.as_deref(), Some("spam"));
        assert_eq!(calls[1].action, MemberAction::Timeout(600));
        assert_eq!(calls[1].reason, None);
        assert_eq!(calls[2].action, MemberAction::Kick);
        assert!(
            calls
                .iter()
                .all(|c| c.user.0 == "u-ada" && c.community == g)
        );
    }

    #[tokio::test]
    async fn confirming_a_delete_removes_the_message() {
        let b = Arc::new(MockBackend::new());
        let ch = ChannelId::new(crate::mock_threads::GENERAL);
        let page = b.load_messages(ch.clone(), None, 50).await.unwrap();
        let id = page.messages[0].id.clone();
        let done = run(
            b.clone(),
            Target::Message {
                channel: ch.clone(),
                id: id.clone(),
            },
            String::new(),
        )
        .await
        .unwrap();
        assert!(matches!(done, DialogOk::Deleted(c, i) if c == ch && i == id));
        let after = b.load_messages(ch, None, 500).await.unwrap();
        assert!(after.messages.iter().all(|m| m.id != id));
    }
}
