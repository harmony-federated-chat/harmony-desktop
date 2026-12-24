// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The ways out: logging out, leaving, blocking and being removed, and what a block hides.
//! The words are the web client's.

use std::collections::HashSet;

use crate::backend::{BackupInfo, DmChannel, Message, UserId};

/// What logging out would lose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogoutRisk {
    None,
    /// The only device, and no key backup.
    Lose,
    /// It cannot be told.
    Unknown,
}

/// `others`: other approved devices; `backup`: the key backup. `None`: not known.
pub fn logout_risk(others: Option<usize>, backup: Option<&BackupInfo>) -> LogoutRisk {
    let usable = backup.is_some_and(|b| {
        b.exists && (b.passkey || b.recovery_code) && !b.needs_new_way && !b.foreign
    });
    if usable || others.is_some_and(|n| n > 0) {
        LogoutRisk::None
    } else if others.is_none() || backup.is_none() {
        LogoutRisk::Unknown
    } else {
        LogoutRisk::Lose
    }
}

/// The title and text of the question before logging out; `None` when nothing is at risk.
pub fn logout_words(risk: LogoutRisk) -> Option<(&'static str, &'static str)> {
    match risk {
        LogoutRisk::None => None,
        LogoutRisk::Lose => Some((
            "You will lose your messages",
            "This is your only device and you have no key backup. If you log out, you cannot read your messages again.",
        )),
        LogoutRisk::Unknown => Some((
            "Log out?",
            "Harmony does not know whether you have another device or a key backup. Without either, you lose your messages when you log out.",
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
        _ => None,
    }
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
    !dm.is_group() && dm.participants.iter().any(|u| blocked.contains(&u.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backup(recovery_code: bool, needs_new_way: bool, foreign: bool) -> BackupInfo {
        BackupInfo {
            exists: true,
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
    fn only_kicks_and_bans_are_told() {
        assert_eq!(removed_text("kicked", "One").unwrap(), "You were removed from One");
        assert_eq!(removed_text("banned", "One").unwrap(), "You were banned from One");
        assert_eq!(removed_text("left", "One"), None);
    }

    #[test]
    fn one_hidden_message_and_several() {
        assert_eq!(blocked_line(1), "Message from somebody you blocked");
        assert_eq!(blocked_line(3), "3 messages from somebody you blocked");
    }
}

#[cfg(test)]
mod app_tests {
    use std::sync::Arc;

    use crate::app::{App, Dialog, DialogOk, Form, Msg, Screen};
    use crate::backend::{Backend, CommunityId, Event};
    use crate::mock::MockBackend;

    /// The mock waits with tokio's timer.
    pub(super) fn block_on<T>(f: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(f)
    }

    /// Signed in, with the mock's communities and DMs loaded, and the first community's id.
    pub(super) fn app() -> (App, CommunityId) {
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
            assert_eq!(app.toast.as_ref().unwrap().0, format!("You were {words} from {name}"));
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
        let _ = app.update(Msg::DialogDone(Err(crate::backend::BackendError("no".into()))));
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
}
