// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The menu under a community's name, as the web client has it: what it offers, in its order,
//! and what an entry does. The widgets are in [`crate::view`].

use iced::Task;

use crate::app::{App, Dialog, Form, Msg};
use crate::backend::{CommunityId, ModPerms};

/// An entry of the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Invite,
    NewChannel,
    Moderation,
    Settings,
    Leave,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Invite => "Invite people",
            Self::NewChannel => "Create a channel",
            Self::Moderation => "Moderation",
            Self::Settings => "Community settings",
            Self::Leave => "Leave community",
        }
    }
}

/// What the menu offers, in its order: no entry that opens nothing.
pub fn actions(p: ModPerms) -> Vec<Action> {
    [
        (Action::Invite, p.create_invite),
        (Action::NewChannel, p.manage_channels),
        (Action::Moderation, !crate::moderation::mod_tabs(p).is_empty()),
        (Action::Settings, true),
        (Action::Leave, true),
    ]
    .into_iter()
    .filter_map(|(a, shown)| shown.then_some(a))
    .collect()
}

/// The open menu.
#[derive(Debug, Clone, PartialEq)]
pub struct Open {
    pub community: CommunityId,
    /// Where the name was pressed, in pixels from the top of the window: the menu opens below.
    pub y: f32,
}

#[derive(Debug, Clone)]
pub enum MenuMsg {
    /// The name was pressed.
    Toggle(CommunityId),
    Close,
    Choose(Action),
}

impl From<MenuMsg> for Msg {
    fn from(m: MenuMsg) -> Self {
        Self::CommunityMenu(m)
    }
}

impl App {
    pub(crate) fn update_community_menu(&mut self, msg: MenuMsg) -> Task<Msg> {
        match msg {
            MenuMsg::Toggle(community) => {
                if self.community_menu.take().is_none() {
                    if let Some(chat) = &mut self.chat {
                        chat.channel_menu = None;
                    }
                    self.community_menu = Some(Open {
                        community,
                        y: crate::pointer::position().y,
                    });
                }
                Task::none()
            }
            MenuMsg::Close => {
                self.community_menu = None;
                Task::none()
            }
            MenuMsg::Choose(action) => {
                let Some(open) = self.community_menu.take() else {
                    return Task::none();
                };
                let g = open.community;
                let msg = match action {
                    Action::Invite => Msg::OpenDialog(Dialog::Invite(g, None)),
                    Action::NewChannel => Msg::OpenDialog(Dialog::NewChannel(g, Form::default())),
                    Action::Moderation => crate::moderation::ModMsg::Open(g).into(),
                    Action::Settings => {
                        let Some(d) = self.chat.as_ref().and_then(|c| c.detail(&g)) else {
                            return Task::none();
                        };
                        let form = Form {
                            b: d.community.name.clone(),
                            c: d.community.description.clone(),
                            ..Form::default()
                        };
                        Msg::OpenDialog(Dialog::CommunitySettings(g, form))
                    }
                    Action::Leave => Msg::OpenDialog(Dialog::Leave(g, Form::default())),
                };
                self.update(msg)
            }
        }
    }

    /// The menu is about the community on screen: it goes with it, and under a dialog.
    pub(crate) fn sync_community_menu(&mut self) {
        let shown = self.community_menu.as_ref().is_some_and(|m| {
            self.dialog.is_none()
                && self
                    .chat
                    .as_ref()
                    .and_then(|c| c.current_community())
                    .is_some_and(|g| g == &m.community)
        });
        if !shown {
            self.community_menu = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wayout::app_tests::app;

    fn open(app: &mut App, g: &CommunityId) {
        let _ = app.update(Msg::SelectCommunity(g.clone()));
        let _ = app.update(MenuMsg::Toggle(g.clone()).into());
        assert!(app.community_menu.is_some());
    }

    fn none() -> ModPerms {
        ModPerms::default()
    }

    #[test]
    fn everybody_has_settings_and_leaving() {
        assert_eq!(actions(none()), [Action::Settings, Action::Leave]);
    }

    #[test]
    fn the_entries_of_somebody_who_may_do_everything_are_in_the_webs_order() {
        let labels: Vec<_> = actions(ModPerms::all()).iter().map(|a| a.label()).collect();
        assert_eq!(
            labels,
            [
                "Invite people",
                "Create a channel",
                "Moderation",
                "Community settings",
                "Leave community"
            ]
        );
    }

    #[test]
    fn moderation_shows_only_with_a_moderation_tab() {
        // Kicking, banning or looking after roles opens nothing there.
        let p = ModPerms {
            kick: true,
            ban: true,
            manage_roles: true,
            manage_expressions: true,
            manage_webhooks: true,
            ..none()
        };
        assert!(!actions(p).contains(&Action::Moderation));
        let p = ModPerms {
            manage_channels: true,
            ..none()
        };
        assert!(actions(p).contains(&Action::Moderation));
    }

    #[test]
    fn the_name_opens_and_closes_it_and_so_does_escape_or_a_click_outside() {
        let (mut app, g) = app();
        open(&mut app, &g);
        let _ = app.update(MenuMsg::Toggle(g.clone()).into());
        assert!(app.community_menu.is_none());
        open(&mut app, &g);
        let _ = app.update(Msg::Escape);
        assert!(app.community_menu.is_none());
        open(&mut app, &g);
        let _ = app.update(MenuMsg::Close.into());
        assert!(app.community_menu.is_none());
    }

    #[test]
    fn a_choice_closes_it_and_does_what_it_says() {
        let (mut app, g) = app();
        open(&mut app, &g);
        let _ = app.update(MenuMsg::Choose(Action::Leave).into());
        assert!(app.community_menu.is_none());
        assert!(matches!(&app.dialog, Some(Dialog::Leave(c, _)) if *c == g));
        app.dialog = None;
        open(&mut app, &g);
        let _ = app.update(MenuMsg::Choose(Action::NewChannel).into());
        assert!(matches!(&app.dialog, Some(Dialog::NewChannel(c, _)) if *c == g));
    }

    #[test]
    fn going_elsewhere_closes_it() {
        let (mut app, g) = app();
        open(&mut app, &g);
        let _ = app.update(Msg::GoHome);
        assert!(app.community_menu.is_none());
    }
}
