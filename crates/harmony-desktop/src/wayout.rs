// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The ways out: logging out, leaving, blocking and being removed, and what a block hides.
//! The words are the web client's.

use std::collections::HashSet;
use std::time::Duration;

use iced::Task;

use crate::app::{App, Dialog, Form, Msg, Res};
use crate::backend::{BackupInfo, ChannelId, DmChannel, Message, MessageId, UserId};
use crate::refresh::Part;
use crate::state::{Chat, Nav};

/// What logging out would lose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogoutRisk {
    None,
    /// The only device, and no key backup.
    Lose,
    /// The only device, and it does not have the backup's key.
    Unopened,
    /// The newest keys could not be added to the backup.
    Unsaved,
    /// It cannot be told.
    Unknown,
}

/// `others`: other approved devices; `backup`: the key backup. `None`: not known. A backup only
/// counts when this device holds its key: without it nothing is added to it.
pub fn logout_risk(others: Option<usize>, backup: Option<&BackupInfo>) -> LogoutRisk {
    let openable = backup.is_some_and(|b| {
        b.exists && (b.passkey || b.recovery_code) && !b.needs_new_way && !b.foreign
    });
    if (openable && backup.is_some_and(|b| b.holds_key)) || others.is_some_and(|n| n > 0) {
        LogoutRisk::None
    } else if others.is_none() || backup.is_none() {
        LogoutRisk::Unknown
    } else if openable {
        LogoutRisk::Unopened
    } else {
        LogoutRisk::Lose
    }
}

/// How long both lookups may take together, and the upload before logging out.
pub const LOOKUP_LIMIT: Duration = Duration::from_secs(5);
pub const UPLOAD_LIMIT: Duration = Duration::from_secs(10);

/// What logging out risks now. It always answers: a server that does not is not waited for.
/// `upload` adds what the backup lacks and says whether the server has it.
pub async fn ask_logout_risk(
    others: impl Future<Output = Option<usize>>,
    backup: impl Future<Output = Option<BackupInfo>>,
    upload: impl Future<Output = bool>,
    lookup_limit: Duration,
    upload_limit: Duration,
) -> LogoutRisk {
    let (others, backup) = iced::futures::future::join(
        tokio::time::timeout(lookup_limit, others),
        tokio::time::timeout(lookup_limit, backup),
    )
    .await;
    let others = others.ok().flatten();
    let risk = logout_risk(others, backup.ok().flatten().as_ref());
    // With no other device to rely on, the backup has to have the newest keys too.
    if risk != LogoutRisk::None || others.is_some_and(|n| n > 0) {
        return risk;
    }
    match tokio::time::timeout(upload_limit, upload).await {
        Ok(true) => LogoutRisk::None,
        _ => LogoutRisk::Unsaved,
    }
}

/// The title and text of the question before logging out; `None` when nothing is at risk.
pub fn logout_words(risk: LogoutRisk) -> Option<(&'static str, &'static str)> {
    match risk {
        LogoutRisk::None => None,
        LogoutRisk::Lose => Some((
            "You will lose your messages",
            "This is your only device and you have no key backup. If you sign out, you cannot read your messages again.",
        )),
        LogoutRisk::Unopened => Some((
            "This device is not using your key backup",
            "This is your only device and it does not have the key of your backup. If you sign out, you may not be able to read your messages again.",
        )),
        LogoutRisk::Unsaved => Some((
            "Your newest messages may not be in the backup yet",
            "They could not be added to it just now. If you sign out, you may not be able to read them again.",
        )),
        LogoutRisk::Unknown => Some((
            "Sign out?",
            "Harmony does not know whether you have another device or a key backup. Without either, you lose your messages when you sign out.",
        )),
    }
}

/// The line about a missing backup in the settings.
pub fn no_backup_text(others: Option<usize>) -> &'static str {
    match others {
        None => "No backup on the server.",
        Some(0) => "No backup on the server. If you lose this device, you lose your messages.",
        Some(_) => "No backup on the server. Your other devices are your backup.",
    }
}

/// The question before leaving a community; no button for the owner, who cannot.
pub fn leave_words(name: &str, owner: bool) -> (String, &'static str, Option<&'static str>) {
    if owner {
        (
            format!("You cannot leave {name}"),
            "You own this community. Hand it over to someone else or delete it first.",
            None,
        )
    } else {
        (
            format!("Leave {name}?"),
            "You will need a new invite to join again.",
            Some("Leave community"),
        )
    }
}

/// The question before blocking; the button says "Block".
pub fn block_words(name: &str) -> (String, &'static str) {
    (
        format!("Block {name}?"),
        "They can no longer send you a message request, start a new chat with you or use your invite link, and they are not told.",
    )
}

/// What to say when a community was taken away; nothing when the user left.
pub fn removed_text(reason: &str, name: &str) -> Option<String> {
    match reason {
        "kicked" => Some(format!("You were removed from {name}")),
        "banned" => Some(format!("You were banned from {name}")),
        "moved" => Some("Moved to your new account".into()),
        "closed" => Some(format!("{name} was closed by the server's administrator.")),
        _ => None,
    }
}

/// What to say about a community that went while nobody told why.
pub fn gone_text(name: &str) -> String {
    format!("You are no longer in {name}")
}

/// The line in the place of one or several hidden messages in a row.
pub fn blocked_line(n: usize) -> String {
    if n == 1 {
        "Message from somebody you blocked".to_owned()
    } else {
        format!("{n} messages from somebody you blocked")
    }
}

/// Whether the message is from a blocked person. A webhook's message is not a person's.
pub fn is_blocked_message(m: &Message, blocked: &HashSet<UserId>, me: &UserId) -> bool {
    m.webhook.is_none() && &m.author != me && blocked.contains(&m.author)
}

/// A conversation of only the two of you with a blocked person; a group stays.
pub fn is_blocked_dm(dm: &DmChannel, blocked: &HashSet<UserId>) -> bool {
    !dm.group && dm.participants.iter().any(|u| blocked.contains(&u.id))
}

/// Blocking and the list of blocks.
#[derive(Debug, Clone)]
pub enum BlockMsg {
    /// Ask before blocking.
    Ask(UserId, crate::state::Nav),
    Unblock(UserId),
    Unblocked(UserId, Res<()>),
    /// "Show" on a hidden message, or on the line of several.
    Show(ChannelId, Vec<MessageId>),
    /// The list, with the count of changes made here when it was asked for.
    Loaded(u64, Res<Vec<UserId>>),
}

impl From<BlockMsg> for Msg {
    fn from(m: BlockMsg) -> Self {
        Self::Block(m)
    }
}

impl App {
    /// Reads the list of blocks: at the start and after a reconnect.
    pub(crate) fn load_blocks(&self) -> Task<Msg> {
        let Some(rev) = self.chat.as_ref().map(Chat::blocks_rev) else {
            return Task::none();
        };
        self.call(
            |b| Box::pin(async move { b.list_blocks().await }),
            move |r| BlockMsg::Loaded(rev, r).into(),
        )
    }

    /// The list of blocks changed: lanes of conversations that are hidden now close, and the
    /// rings are those that still count.
    /// `was`: where the user was before the change.
    pub(crate) fn after_blocks(&mut self, was: Option<&Nav>) -> Task<Msg> {
        if self.chat.is_none() {
            return Task::none();
        }
        self.close_blocked_lanes();
        let voice = self.voice_refresh();
        // The open conversation may have been left for the start page.
        if self.chat.as_ref().map(|c| &c.nav) != was {
            return Task::batch([voice, self.after_navigation(vec![])]);
        }
        voice
    }

    /// Closes the lanes beside the chat of conversations that are hidden.
    pub(crate) fn close_blocked_lanes(&mut self) {
        let Some(chat) = &self.chat else {
            return;
        };
        let gone: Vec<u32> = self
            .extras
            .list
            .iter()
            .filter(|x| matches!(&x.nav, Nav::Dm(c) if chat.is_blocked_dm(c)))
            .map(|x| x.id)
            .collect();
        for id in gone {
            self.close_extra(id);
        }
    }

    pub(crate) fn update_blocks(&mut self, msg: BlockMsg) -> Task<Msg> {
        match msg {
            BlockMsg::Ask(user, nav) => {
                self.dialog = Some(Dialog::Block(user, Form::default(), nav));
                // The keyboard is not the message box's while this asks.
                return iced::widget::operation::focus("no-field");
            }
            BlockMsg::Unblock(user) => {
                // From the member menu: that closes.
                if matches!(self.dialog, Some(Dialog::UserMenu(..))) {
                    self.dialog = None;
                }
                let who = user.clone();
                return self.call(
                    move |b| Box::pin(async move { b.unblock(who).await }),
                    move |r| BlockMsg::Unblocked(user.clone(), r).into(),
                );
            }
            BlockMsg::Unblocked(user, Ok(())) => {
                let was = self.chat.as_ref().map(|c| c.nav.clone());
                if let Some(chat) = &mut self.chat {
                    chat.set_block(&user, false);
                    return self.after_blocks(was.as_ref());
                }
            }
            BlockMsg::Unblocked(_, Err(e)) => self.toast(e.0),
            BlockMsg::Loaded(rev, Ok(list)) => {
                self.retries.ok(&Part::Blocks);
                let was = self.chat.as_ref().map(|c| c.nav.clone());
                if let Some(chat) = &mut self.chat {
                    // Overtaken by a change made here: the answer may lack it.
                    if !chat.take_blocks(rev, list) {
                        return self.load_blocks();
                    }
                    return self.after_blocks(was.as_ref());
                }
            }
            BlockMsg::Show(channel, ids) => {
                if let Some(chat) = &mut self.chat {
                    chat.show_blocked(&channel, ids);
                }
            }
            // The list from before stays until it is read.
            BlockMsg::Loaded(_, Err(_)) => self.load_failed(Part::Blocks, None),
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backup(recovery_code: bool, needs_new_way: bool, foreign: bool) -> BackupInfo {
        BackupInfo {
            exists: true,
            holds_key: true,
            recovery_code,
            needs_new_way,
            foreign,
            ..BackupInfo::default()
        }
    }

    #[test]
    fn logging_out_asks_only_without_another_device_and_a_usable_backup() {
        let none = BackupInfo::default();
        assert_eq!(logout_risk(Some(0), Some(&none)), LogoutRisk::Lose);
        assert_eq!(logout_risk(Some(1), Some(&none)), LogoutRisk::None);
        assert_eq!(logout_risk(Some(1), None), LogoutRisk::None);
        assert_eq!(logout_risk(None, Some(&none)), LogoutRisk::Unknown);
        assert_eq!(logout_risk(Some(0), None), LogoutRisk::Unknown);
        let code = backup(true, false, false);
        assert_eq!(logout_risk(Some(0), Some(&code)), LogoutRisk::None);
        assert_eq!(logout_risk(None, Some(&code)), LogoutRisk::None);
        let passkey = BackupInfo {
            passkey: true,
            ..backup(false, false, false)
        };
        assert_eq!(logout_risk(Some(0), Some(&passkey)), LogoutRisk::None);
        for bad in [
            backup(false, false, false),
            backup(true, true, false),
            backup(true, false, true),
        ] {
            assert_eq!(logout_risk(Some(0), Some(&bad)), LogoutRisk::Lose);
        }
        // Without the backup's key nothing is added to it.
        let unopened = BackupInfo {
            holds_key: false,
            ..code
        };
        assert_eq!(logout_risk(Some(0), Some(&unopened)), LogoutRisk::Unopened);
        assert_eq!(logout_risk(None, Some(&unopened)), LogoutRisk::Unknown);
        assert_eq!(logout_risk(Some(1), Some(&unopened)), LogoutRisk::None);
    }

    const LONG: Duration = Duration::from_secs(60);
    const SHORT: Duration = Duration::from_millis(20);

    async fn ask(others: usize, saved: Option<bool>) -> LogoutRisk {
        ask_logout_risk(
            async move { Some(others) },
            async { Some(backup(true, false, false)) },
            async move {
                match saved {
                    Some(saved) => saved,
                    None => std::future::pending().await,
                }
            },
            LONG,
            SHORT,
        )
        .await
    }

    #[tokio::test]
    async fn the_backup_gets_what_is_left_before_it_counts() {
        assert_eq!(ask(0, Some(true)).await, LogoutRisk::None);
        assert_eq!(ask(0, Some(false)).await, LogoutRisk::Unsaved);
        // Too slow.
        assert_eq!(ask(0, None).await, LogoutRisk::Unsaved);
        // Another device has the keys: nothing is uploaded, or waited for.
        assert_eq!(ask(1, Some(false)).await, LogoutRisk::None);
    }

    #[tokio::test]
    async fn a_lookup_without_an_answer_is_not_waited_for() {
        let risk = ask_logout_risk(
            std::future::pending(),
            std::future::pending(),
            async { true },
            SHORT,
            LONG,
        )
        .await;
        assert_eq!(risk, LogoutRisk::Unknown);
    }

    #[test]
    fn the_backup_line_names_other_devices_only_when_there_is_one() {
        assert!(no_backup_text(Some(1)).contains("Your other devices are your backup"));
        assert!(!no_backup_text(Some(0)).contains("other devices"));
        assert!(!no_backup_text(None).contains("other devices"));
    }

    #[test]
    fn the_owner_has_no_button_to_leave() {
        assert_eq!(leave_words("One", true).2, None);
        assert_eq!(leave_words("One", false).2, Some("Leave community"));
    }

    #[test]
    fn a_membership_that_moved_is_not_said_as_a_removal() {
        assert_eq!(
            removed_text("moved", "One").unwrap(),
            "Moved to your new account"
        );
    }

    #[test]
    fn only_kicks_and_bans_are_told() {
        assert_eq!(
            removed_text("kicked", "One").unwrap(),
            "You were removed from One"
        );
        assert_eq!(
            removed_text("banned", "One").unwrap(),
            "You were banned from One"
        );
        assert_eq!(removed_text("left", "One"), None);
    }

    #[test]
    fn one_hidden_message_and_several() {
        assert_eq!(blocked_line(1), "Message from somebody you blocked");
        assert_eq!(blocked_line(3), "3 messages from somebody you blocked");
    }
}

#[cfg(test)]
pub(crate) mod app_tests {
    use std::sync::Arc;

    use super::BlockMsg;
    use crate::app::{App, Dialog, DialogOk, Form, Msg, Screen};
    use crate::backend::{Backend, ChannelId, CommunityId, DmChannel, Event, UserId};
    use crate::mock::MockBackend;
    use crate::state::{Chat, Nav};

    /// The mock waits with tokio's timer.
    pub(super) fn block_on<T>(f: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(f)
    }

    /// Signed in, with the mock's communities and DMs loaded, and the first community's id.
    pub(crate) fn app() -> (App, CommunityId) {
        let backend = Arc::new(MockBackend::new());
        let (mut app, _) = App::boot(
            Arc::clone(&backend) as Arc<dyn Backend>,
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let mut chat = crate::state::Chat::new(crate::mock::seed_user());
        let list = block_on(backend.list_communities()).unwrap();
        for c in &list {
            chat.communities.push(c.clone());
            chat.set_detail(block_on(backend.community_detail(c.id.clone())).unwrap());
        }
        chat.set_dms(block_on(backend.list_dms()).unwrap());
        app.backend = backend;
        app.chat = Some(chat);
        app.screen = Screen::Main;
        (app, list[0].id.clone())
    }

    fn open(app: &mut App, id: &CommunityId) {
        let _ = app.chat.as_mut().unwrap().select_community(id);
    }

    fn removed(community: &CommunityId, reason: &str) -> Msg {
        Msg::Event(Event::CommunityRemoved {
            community: community.clone(),
            reason: reason.to_owned(),
        })
    }

    #[test]
    fn being_removed_from_the_community_on_screen_is_told() {
        for (reason, words) in [("kicked", "removed"), ("banned", "banned")] {
            let (mut app, id) = app();
            open(&mut app, &id);
            let name = app.chat.as_ref().unwrap().communities[0].name.clone();
            let _ = app.update(removed(&id, reason));
            assert_eq!(
                app.toast.as_ref().unwrap().0,
                format!("You were {words} from {name}")
            );
            assert_eq!(app.chat.as_ref().unwrap().nav, crate::state::Nav::Home);
        }
    }

    #[test]
    fn leaving_elsewhere_and_a_community_not_on_screen_say_nothing() {
        let (mut app, id) = app();
        open(&mut app, &id);
        let _ = app.update(removed(&id, "left"));
        assert!(app.toast.is_none());
        let (mut app, id) = self::app();
        let _ = app.update(removed(&id, "kicked"));
        assert!(app.toast.is_none());
    }

    fn owns(app: &mut App, id: &CommunityId, owner: bool) {
        let chat = app.chat.as_mut().unwrap();
        let mut d = chat.detail(id).unwrap().clone();
        d.perms.owner = owner;
        chat.set_detail(d);
    }

    fn leave(app: &mut App, id: &CommunityId) {
        app.rail_menu = Some(crate::app::RailMenuState {
            item: crate::rail::RailItem::Community(id.clone()),
            y: 0.0,
        });
        let _ = app.update(Msg::OpenDialog(Dialog::Leave(id.clone(), Form::default())));
    }

    #[test]
    fn leaving_asks_and_then_goes_home_without_a_word() {
        let (mut app, id) = app();
        owns(&mut app, &id, false);
        open(&mut app, &id);
        leave(&mut app, &id);
        assert!(app.rail_menu.is_none());
        let _ = app.update(Msg::Escape);
        assert!(app.dialog.is_none());
        leave(&mut app, &id);
        let _ = app.update(Msg::DialogSubmit);
        assert!(matches!(&app.dialog, Some(Dialog::Leave(_, f)) if f.busy));
        let _ = app.update(Msg::DialogDone(Ok(DialogOk::Left(id.clone()))));
        assert!(app.dialog.is_none() && app.toast.is_none());
        let chat = app.chat.as_ref().unwrap();
        assert!(!chat.communities.iter().any(|c| c.id == id));
        assert_eq!(chat.nav, crate::state::Nav::Home);
    }

    #[test]
    fn a_refused_leave_says_why_in_the_dialog() {
        let (mut app, id) = app();
        owns(&mut app, &id, false);
        leave(&mut app, &id);
        let _ = app.update(Msg::DialogSubmit);
        let _ = app.update(Msg::DialogDone(Err(crate::backend::BackendError(
            "no".into(),
        ))));
        assert!(matches!(&app.dialog, Some(Dialog::Leave(_, f)) if !f.busy && f.error.is_some()));
    }

    #[test]
    fn the_owner_cannot_leave() {
        let (mut app, id) = app();
        owns(&mut app, &id, true);
        leave(&mut app, &id);
        let _ = app.update(Msg::DialogSubmit);
        assert!(matches!(&app.dialog, Some(Dialog::Leave(_, f)) if !f.busy));
    }

    #[test]
    fn a_list_read_before_a_block_made_here_is_dropped() {
        let (mut app, _) = app();
        let chat = app.chat.as_mut().unwrap();
        let ada = UserId::new("ada");
        let rev = chat.blocks_rev();
        chat.set_block(&ada, true);
        chat.take_blocks(rev, vec![]);
        assert!(chat.is_blocked(&ada));
        chat.take_blocks(chat.blocks_rev(), vec![UserId::new("bob")]);
        assert!(!chat.is_blocked(&ada) && chat.is_blocked(&UserId::new("bob")));
    }

    #[test]
    fn blocking_asks_first_and_unblocking_does_not() {
        let (mut app, _) = app();
        let ada = UserId::new("ada");
        let _ = app.update(Msg::Block(BlockMsg::Ask(
            ada.clone(),
            crate::state::Nav::Home,
        )));
        assert!(matches!(&app.dialog, Some(Dialog::Block(u, ..)) if *u == ada));
        let _ = app.update(Msg::Escape);
        assert!(app.dialog.is_none());
        let _ = app.update(Msg::Block(BlockMsg::Ask(
            ada.clone(),
            crate::state::Nav::Home,
        )));
        let _ = app.update(Msg::DialogSubmit);
        assert!(matches!(&app.dialog, Some(Dialog::Block(_, f, _)) if f.busy));
        let _ = app.update(Msg::DialogDone(Ok(DialogOk::Blocked(ada.clone()))));
        assert!(app.dialog.is_none());
        assert!(app.chat.as_ref().unwrap().is_blocked(&ada));
        let _ = app.update(Msg::Block(BlockMsg::Unblocked(ada.clone(), Ok(()))));
        assert!(!app.chat.as_ref().unwrap().is_blocked(&ada));
    }

    #[tokio::test]
    async fn a_call_from_somebody_blocked_does_not_ring() {
        let b = Arc::new(MockBackend::new());
        let (mut app, _) = App::boot(
            Arc::clone(&b) as Arc<dyn Backend>,
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let mut chat = crate::state::Chat::new(crate::mock::seed_user());
        chat.set_dms(b.list_dms().await.unwrap());
        app.chat = Some(chat);
        app.screen = Screen::Main;
        let rec = Arc::new(crate::callnotify::Recording::default());
        app.notifier = rec.clone();
        b.ring("dm-ada", "u-ada", false);
        let _ = app.update(Msg::Event(Event::VoiceChanged));
        assert_eq!(app.voice.snap.rings.len(), 1);
        // Blocked while it rings: the card, the sound and the notification go.
        app.dialog = Some(Dialog::Block(
            UserId::new("u-ada"),
            Form::default(),
            crate::state::Nav::Home,
        ));
        let _ = app.update(Msg::DialogDone(Ok(DialogOk::Blocked(UserId::new("u-ada")))));
        assert!(app.voice.snap.rings.is_empty() && !b.ring_sound_on());
        let _ = app.update(Msg::Event(Event::VoiceChanged));
        assert!(app.voice.snap.rings.is_empty());
    }

    fn fresh() -> App {
        let (mut app, _) = App::boot(
            Arc::new(crate::mock::MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        app.chat = Some(Chat::new(crate::mock::seed_user()));
        app.screen = crate::app::Screen::Main;
        app.lane_memory = crate::lanes::Memory::default();
        app.pending_extras.clear();
        app
    }

    fn with_ada() -> DmChannel {
        DmChannel {
            host: None,
            id: ChannelId::new("a"),
            participants: vec![crate::mock::seed_user()],
            group: false,
            name: None,
            unread: 0,
            last_activity: 0,
            status: crate::backend::DmStatus::Open,
            pending: vec![],
            my_persona: None,
        }
    }

    fn ada() -> UserId {
        crate::mock::seed_user().id
    }

    #[test]
    fn blocking_the_sender_of_a_request_reads_the_list_again() {
        let mut app = fresh();
        let rev = app.chat.as_ref().unwrap().blocks_rev();
        let _ = app.update(Msg::RequestBlocked(Ok(())));
        assert_ne!(app.chat.as_ref().unwrap().blocks_rev(), rev);
    }

    #[test]
    fn a_list_of_blocks_that_could_not_be_read_is_tried_again() {
        let mut app = fresh();
        let failed = Err(crate::backend::BackendError("500".into()));
        let _ = app.update(BlockMsg::Loaded(0, failed).into());
        let later = crate::backend::now_ms() + crate::refresh::RETRY_FIRST;
        assert_eq!(app.retries.due(later), [crate::refresh::Part::Blocks]);
    }

    #[test]
    fn an_overtaken_list_of_blocks_is_not_taken_and_says_so() {
        let mut chat = Chat::new(crate::mock::seed_user());
        let rev = chat.blocks_rev();
        chat.set_block(&UserId::new("cy"), true);
        assert!(!chat.take_blocks(rev, vec![]));
        assert!(chat.is_blocked(&UserId::new("cy")));
        assert!(chat.take_blocks(chat.blocks_rev(), vec![]));
    }

    #[test]
    fn a_saved_lane_with_a_blocked_person_does_not_come_back() {
        let mut app = fresh();
        app.chat.as_mut().unwrap().set_block(&ada(), true);
        app.pending_extras = vec![crate::lanes::SavedExtra {
            id: 1,
            community: None,
            channel: "a".into(),
            collapsed: false,
        }];
        let _ = app.update(Msg::DmsLoaded(Ok(vec![with_ada()])));
        assert!(app.lanes.extras().is_empty() && app.pending_extras.is_empty());
    }

    #[test]
    fn an_open_lane_closes_when_the_conversations_show_it_is_a_blocked_one() {
        let mut app = fresh();
        let nav = Nav::Dm(ChannelId::new("a"));
        let id = app.extras.add(nav, None);
        app.lanes.open(crate::lanes::Lane::Extra(id));
        app.chat.as_mut().unwrap().set_block(&ada(), true);
        let _ = app.update(Msg::DmsLoaded(Ok(vec![with_ada()])));
        assert!(app.lanes.extras().is_empty());
    }

    #[test]
    fn a_community_gone_from_the_list_is_told_when_it_was_on_the_screen() {
        let (mut app, id) = app();
        open(&mut app, &id);
        let mut list = app.chat.as_ref().unwrap().communities.clone();
        let gone = list.remove(0);
        let _ = app.update(Msg::Listed(Ok((list, vec![]))));
        assert_eq!(app.chat.as_ref().unwrap().nav, Nav::Home);
        assert_eq!(
            app.toast.as_ref().unwrap().0,
            format!("You are no longer in {}", gone.name)
        );
    }
}

#[cfg(test)]
mod settings_page_tests {
    use super::app_tests::app;
    use crate::app::{Msg, SettingsTab};

    #[test]
    fn personas_have_a_page_of_their_own_which_reads_what_there_is() {
        let (mut app, _) = app();
        let _ = app.update(Msg::OpenSettings);
        let task = app.update(Msg::SettingsTab(SettingsTab::Personas));
        assert_eq!(app.settings.as_ref().unwrap().tab, SettingsTab::Personas);
        assert!(task.units() > 0);
    }

    #[test]
    fn a_copy_says_so_until_the_code_is_another() {
        let (mut app, _) = app();
        assert_eq!(app.copy_label("abc"), "Copy");
        let _ = app.update(Msg::CopyText("abc".into()));
        assert_eq!(app.copy_label("abc"), "Copied");
        assert_eq!(app.copy_label("def"), "Copy");
    }

    #[test]
    fn closing_the_settings_goes_back_to_the_conversation_and_thread() {
        let (mut app, g) = app();
        let _ = app.update(Msg::SelectCommunity(g));
        let nav = app.chat.as_ref().unwrap().nav.clone();
        let channel = app
            .chat
            .as_ref()
            .unwrap()
            .current_channel()
            .unwrap()
            .clone();
        let thread = crate::backend::ThreadId::new("t");
        let _ = app.update(crate::threads::ThreadMsg::Open(channel, thread.clone()).into());
        let _ = app.update(Msg::OpenSettings);
        let _ = app.update(Msg::SettingsTab(SettingsTab::Personas));
        let _ = app.update(Msg::Escape);
        assert!(app.settings.is_none());
        assert_eq!(app.chat.as_ref().unwrap().nav, nav);
        let open = app.chat.as_ref().unwrap().threads.open.as_ref();
        assert_eq!(open.map(|o| &o.id), Some(&thread));
    }
}
