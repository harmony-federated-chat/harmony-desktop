// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Profiles and personas: the profile page, the identity choice and the bio.

use std::time::Duration;

use iced::Task;
use iced::widget::{operation, text_editor};

use crate::backend::{CommunityId, UserId};
use crate::state::Nav;
use crate::view_profile::CardMsg;

use super::*;

fn could_not_start(BackendError(e): BackendError) -> BackendError {
    BackendError(crate::write::start_problem(&e))
}

impl App {
    /// Closes the menu or the list open on the profile card; `false` when neither was.
    pub(super) fn close_card_menu(&mut self) -> bool {
        let Some(Dialog::Profile(page)) = &mut self.dialog else {
            return false;
        };
        let menu = std::mem::take(&mut page.card.menu);
        std::mem::take(&mut page.card.adding) || menu
    }

    /// The form of the open dialog that chooses a picture.
    pub(super) fn picture_form(&mut self) -> Option<&mut Form> {
        match &mut self.dialog {
            Some(
                Dialog::Avatar(f)
                | Dialog::Banner(f)
                | Dialog::PersonaPicture(_, _, f)
                | Dialog::CommunityBanner(_, f),
            ) => Some(f),
            None => self
                .moderation
                .as_mut()
                .filter(|m| m.tab == crate::moderation::ModTab::Overview)
                .map(|m| &mut m.overview),
            _ => None,
        }
    }

    /// The pictures a profile page shows, with where they are kept: the actor's own server.
    pub(super) fn profile_images(&self) -> Vec<(Option<CommunityId>, String)> {
        let Some(Dialog::Profile(page)) = &self.dialog else {
            return vec![];
        };
        let Some(v) = &page.view else {
            return vec![];
        };
        let home = CommunityId::new(format!("@{}", v.root));
        let mut out = vec![];
        for id in [&v.banner, &v.user.avatar].into_iter().flatten() {
            out.push((Some(home.clone()), id.clone()));
        }
        out
    }

    /// Does what a persona choice was for, with `persona` (`None`: the root identity).
    pub(super) fn run_persona(
        &mut self,
        purpose: PersonaFor,
        persona: Option<String>,
    ) -> Task<Msg> {
        match purpose {
            PersonaFor::Join(code) => self.call(
                move |b| Box::pin(async move { b.join_invite_as(code, persona).await }),
                |r| Msg::DialogDone(r.map(DialogOk::Joined)),
            ),
            PersonaFor::Create(name, host) => self.call(
                move |b| Box::pin(async move { b.create_community_as(name, host, persona).await }),
                |r| Msg::DialogDone(r.map(DialogOk::Community)),
            ),
            PersonaFor::OpenDm(users) => {
                self.dialog = None;
                self.call(
                    move |b| Box::pin(async move { b.open_dm_as(users, persona).await }),
                    |r| Msg::DmOpened(r.map_err(could_not_start)),
                )
            }
            PersonaFor::Write(users, form) => {
                let Some(attempt) = form.starting else {
                    return Task::none();
                };
                let name = Some(form.name.trim().to_owned()).filter(|n| !n.is_empty());
                // The dialog is back (a persona choice stood in its place) until the answer.
                self.dialog = Some(Dialog::Write(*form));
                self.call(
                    move |b| Box::pin(async move { b.open_group_dm(users, name, persona).await }),
                    move |r| Msg::Write(WriteMsg::Started(attempt, r)),
                )
            }
            PersonaFor::Community(g) => {
                let g2 = g.clone();
                self.call(
                    move |b| Box::pin(async move { b.set_community_persona(g, persona).await }),
                    move |r| Msg::DialogDone(r.map(|()| DialogOk::Channel(g2.clone()))),
                )
            }
            PersonaFor::Dm(c) => self.call(
                move |b| Box::pin(async move { b.set_dm_persona(c, persona).await }),
                |r| Msg::DialogDone(r.map(|()| DialogOk::DmsChanged)),
            ),
        }
    }

    /// Opens the profile of `user` as the conversation `nav` shows them.
    pub(crate) fn open_profile(&mut self, user: UserId, nav: &Nav) -> Task<Msg> {
        let scope = match nav {
            Nav::Channel(g, _) => crate::backend::ProfileScope {
                community: Some(g.clone()),
                dm: None,
            },
            Nav::Dm(c) => crate::backend::ProfileScope {
                community: None,
                dm: Some(c.clone()),
            },
            Nav::Home => crate::backend::ProfileScope::default(),
        };
        self.dialog = Some(Dialog::Profile(Box::new(ProfilePage {
            user: user.clone(),
            at: Some(crate::pointer::position()),
            scope: scope.clone(),
            view: None,
            error: None,
            roles: None,
            card: crate::view_profile::CardUi::default(),
        })));
        let who = user.clone();
        self.call(
            move |b| Box::pin(async move { b.profile_of(user, scope).await }),
            move |r| Msg::ProfileLoaded(who.clone(), r),
        )
    }

    pub(super) fn update_profile(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::BioEdit(action) => self.bio_editor.perform(action),
            Msg::Shot(0) => {
                let who = std::env::var("HARMONY_DESKTOP_SHOT_USER").unwrap_or("u-ada".into());
                let open = if who == "none" {
                    Task::none()
                } else {
                    self.update(Msg::OpenProfile(UserId::new(who)))
                };
                let wait = Task::perform(tokio::time::sleep(Duration::from_secs(3)), |()| {
                    Msg::Shot(1)
                });
                return Task::batch([open, wait]);
            }
            Msg::Shot(_) => {
                return iced::window::latest()
                    .and_then(iced::window::screenshot)
                    .map(Msg::ShotTaken);
            }
            Msg::ShotTaken(shot) => {
                if let Some(path) = &self.profile_shot
                    && let Some(img) = image::RgbaImage::from_raw(
                        shot.size.width,
                        shot.size.height,
                        shot.rgba.to_vec(),
                    )
                {
                    let _ = img.save(path);
                }
                return self.quit();
            }
            Msg::ProfileCommunity(g) => {
                self.dialog = None;
                return self.update(Msg::SelectCommunity(g));
            }
            Msg::OpenProfile(user) => {
                let Some(nav) = self.chat.as_ref().map(|c| c.nav.clone()) else {
                    return Task::none();
                };
                return self.open_profile(user, &nav);
            }
            Msg::OpenProfileIn(user, channel) => {
                let Some(nav) = self.chat.as_ref().map(|c| c.nav_of(&channel)) else {
                    return Task::none();
                };
                return self.open_profile(user, &nav);
            }
            Msg::ProfileLoaded(user, result) => {
                if let Some(Dialog::Profile(page)) = &mut self.dialog
                    && page.user == user
                {
                    match result {
                        Ok(v) => {
                            page.view = Some(v);
                            return self.load_member_roles();
                        }
                        Err(e) => {
                            page.error = Some(e.0);
                            if let Some(roles) = &mut page.roles {
                                roles.busy = false;
                            }
                        }
                    }
                }
            }
            Msg::ProfileCard(msg) => {
                if let Some(Dialog::Profile(page)) = &mut self.dialog {
                    let card = &mut page.card;
                    match msg {
                        CardMsg::Menu => card.menu = !card.menu,
                        CardMsg::Adding => card.adding = !card.adding,
                        CardMsg::Bio => card.all_bio = !card.all_bio,
                        CardMsg::Roles => card.all_roles = !card.all_roles,
                    }
                }
            }
            Msg::AskPersona(purpose) => {
                let p = purpose.clone();
                return self.call(
                    |b| Box::pin(async move { b.personas().await }),
                    move |r| Msg::PersonasFor(p.clone(), r),
                );
            }
            // A list that did not come leaves the one there was.
            Msg::MyPersonas(Ok(personas)) => {
                self.personas = personas;
                self.personas_listed = true;
            }
            Msg::MyPersonas(Err(e)) => eprintln!("personas not loaded: {}", e.0),
            Msg::PersonasFor(purpose, result) => {
                // A dialog closed in the meantime takes its attempt with it.
                if let PersonaFor::Write(_, form) = &purpose
                    && !matches!(&self.dialog, Some(Dialog::Write(f)) if f.starting == form.starting)
                {
                    return Task::none();
                }
                if let Ok(personas) = &result {
                    self.personas.clone_from(personas);
                    self.personas_listed = true;
                }
                let personas = result.unwrap_or_default();
                // Only the places that change an existing choice ask even without personas.
                if personas.is_empty()
                    && !matches!(purpose, PersonaFor::Community(_) | PersonaFor::Dm(_))
                {
                    return self.run_persona(purpose, None);
                }
                let selected = self.chat.as_ref().and_then(|c| match &purpose {
                    PersonaFor::Community(g) => c.detail(g).and_then(|d| d.my_persona.clone()),
                    PersonaFor::Dm(d) => c.dm(d).and_then(|d| d.my_persona.clone()),
                    _ => None,
                });
                // Nothing to choose, unless a persona is still shown here (one deleted since):
                // then "Your account" must stay reachable.
                if personas.is_empty() && selected.is_none() {
                    self.toast_as(
                        crate::theme::ToastKind::Info,
                        "You have no personas yet. Make one in Settings, Personas.".to_owned(),
                    );
                    return Task::none();
                }
                self.dialog = Some(Dialog::ChoosePersona {
                    purpose,
                    personas,
                    selected,
                    form: Form::default(),
                });
            }
            Msg::PickPersona(choice) => {
                if let Some(Dialog::ChoosePersona { selected, .. }) = &mut self.dialog {
                    *selected = choice;
                }
            }
            Msg::EditBio => {
                return self.call(
                    |b| Box::pin(async move { b.own_profile().await }),
                    Msg::BioLoaded,
                );
            }
            Msg::BioLoaded(result) => {
                let applied = match &result {
                    Ok(own) => self.apply_own(own.clone()),
                    Err(_) => Task::none(),
                };
                let bio = result
                    .map(|p| p.fields.bio.unwrap_or_default())
                    .unwrap_or_default();
                self.bio_editor = text_editor::Content::with_text(&bio);
                self.dialog = Some(Dialog::Bio(Form::default()));
                return Task::batch([applied, operation::focus("dialog-input")]);
            }
            _ => {}
        }
        Task::none()
    }
}

#[cfg(test)]
mod persona_tests {
    use super::*;
    use crate::backend::PersonaInfo;
    use crate::mock::MockBackend;

    fn app() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoggedIn(Ok(crate::mock::seed_user())));
        app.chat = Some(Chat::new(crate::mock::seed_user()));
        app
    }

    fn persona(pid: &str) -> PersonaInfo {
        PersonaInfo {
            pid: pid.into(),
            display_name: None,
            bio: None,
            avatar: None,
            banner: None,
        }
    }

    #[test]
    fn without_personas_there_is_nothing_to_choose() {
        let mut app = app();
        let _ = app.update(Msg::PersonasFor(
            PersonaFor::Join("code".into()),
            Ok(vec![]),
        ));
        assert!(!matches!(app.dialog, Some(Dialog::ChoosePersona { .. })));
    }

    #[test]
    fn with_personas_joining_asks_which_identity() {
        let mut app = app();
        let _ = app.update(Msg::PersonasFor(
            PersonaFor::Join("code".into()),
            Ok(vec![persona("work")]),
        ));
        let Some(Dialog::ChoosePersona { selected, .. }) = &app.dialog else {
            panic!("no choice shown");
        };
        assert_eq!(*selected, None, "the root identity is the default");
        let _ = app.update(Msg::PickPersona(Some("work".into())));
        let Some(Dialog::ChoosePersona { selected, .. }) = &app.dialog else {
            panic!();
        };
        assert_eq!(selected.as_deref(), Some("work"));
    }

    #[test]
    fn changing_the_persona_of_a_community_needs_a_persona() {
        let mut app = app();
        let _ = app.update(Msg::PersonasFor(
            PersonaFor::Community(CommunityId::new("g")),
            Ok(vec![]),
        ));
        assert!(app.dialog.is_none());
        assert!(app.toast.is_some());
    }

    #[test]
    fn the_conversation_menu_opens_and_closes() {
        let mut app = app();
        let chat = app.chat.as_mut().unwrap();
        chat.add_dm(crate::backend::DmChannel {
            host: None,
            id: ChannelId::new("d1"),
            participants: vec![],
            group: false,
            name: None,
            unread: 0,
            last_activity: 0,
            status: crate::backend::DmStatus::Open,
            pending: vec![],
            my_persona: None,
        });
        chat.nav = crate::state::Nav::Dm(ChannelId::new("d1"));
        let _ = app.update(Msg::ConvMenu);
        assert_eq!(app.conv_menu, Some(ChannelId::new("d1")));
        let _ = app.update(Msg::ConvMenu);
        assert_eq!(app.conv_menu, None);
        let _ = app.update(Msg::ConvMenu);
        let _ = app.update(Msg::Escape);
        assert_eq!(app.conv_menu, None, "Escape closes it");
        let _ = app.update(Msg::ConvMenu);
        let _ = app.after_navigation(vec![]);
        assert_eq!(app.conv_menu, None, "another chat has its own");
        let _ = app.update(Msg::MyPersonas(Ok(vec![persona("work")])));
        assert_eq!(app.personas.len(), 1);
    }

    #[test]
    fn a_persona_still_shown_after_it_was_deleted_can_be_switched_off() {
        // The DM still shows a persona that no longer exists (deleted elsewhere, or the clean-up
        // failed): the choice opens anyway, so "Your account" can be picked.
        let mut app = app();
        app.chat
            .as_mut()
            .unwrap()
            .add_dm(crate::backend::DmChannel {
                host: None,
                id: ChannelId::new("d1"),
                participants: vec![],
                group: false,
                name: None,
                unread: 0,
                last_activity: 0,
                status: crate::backend::DmStatus::Open,
                pending: vec![],
                my_persona: Some("gone".into()),
            });
        let _ = app.update(Msg::PersonasFor(
            PersonaFor::Dm(ChannelId::new("d1")),
            Ok(vec![]),
        ));
        let Some(Dialog::ChoosePersona { selected, .. }) = &app.dialog else {
            panic!("no choice shown");
        };
        assert_eq!(selected.as_deref(), Some("gone"));
        let _ = app.update(Msg::PickPersona(None));
        let Some(Dialog::ChoosePersona { selected, .. }) = &app.dialog else {
            panic!();
        };
        assert_eq!(*selected, None);
    }

    #[test]
    fn a_name_opens_the_profile_page() {
        let mut app = app();
        let _ = app.update(Msg::OpenProfile(UserId::new("ada@x.org")));
        assert!(matches!(app.dialog, Some(Dialog::Profile(_))));
    }

    #[test]
    fn a_community_in_common_closes_the_profile_and_opens_it() {
        let mut app = app();
        let _ = app.update(Msg::OpenProfile(UserId::new("ada@x.org")));
        let _ = app.update(Msg::ProfileCommunity(CommunityId::new("g")));
        assert!(app.dialog.is_none());
    }
}

/// The bio as typed, ready to save: trailing blank lines and spaces go (the editor keeps a final
/// newline), the rest stays as written.
pub fn bio_text(typed: &str) -> String {
    typed.trim_end().to_owned()
}

#[cfg(test)]
mod bio_tests {
    use super::bio_text;

    #[test]
    fn a_bio_keeps_its_lines_but_not_the_trailing_newline() {
        assert_eq!(bio_text("Hi\n\n**me**\n"), "Hi\n\n**me**");
        assert_eq!(bio_text("  \n"), "");
    }
}
