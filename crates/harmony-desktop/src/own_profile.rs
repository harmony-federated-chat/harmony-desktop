// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The signed profiles (harmony-chat §2.11.7): the rules the screens share and the app's side of
//! the own profile. The rules are the web app's (`logic/own-profile.ts`,
//! `state/own-profile.svelte.ts`).

use std::path::PathBuf;
use std::time::Duration;

use iced::Task;

use crate::app::{App, Dialog, DialogOk, Msg, Res, SettingsTab};
use crate::backend::{BackendError, OwnProfile, ProfileValues, UploadedPicture, UserId};

/// On the card of a profile that is shown as it was checked last.
pub const DOUBT_NOTE: &str = "Could not be checked just now. It may be an older version.";
pub const CHANGED_NOTE: &str = "Your profile changed. Try again.";
pub const QUESTION: &str = "Is this still your profile?";

/// How long after "could not be checked" the profile is asked for again.
const RETRY: Duration = Duration::from_secs(10);

/// The own profile, and what is under way with it.
#[derive(Debug, Default)]
pub struct OwnUi {
    pub profile: Option<OwnProfile>,
    /// What was reported as seen, so that it is told once.
    pub told: ProfileValues,
    retried: bool,
    /// The answer to the question is under way.
    pub busy: bool,
    pub error: Option<String>,
    /// What was typed in the display name field and not saved.
    pub name_draft: Option<String>,
    /// The typed name is to go to the profile once the account is saved.
    pub rename: Option<String>,
}

#[derive(Debug, Clone)]
pub enum OwnMsg {
    /// The profile as it was loaded, or as a report of what was seen answered.
    Loaded(Res<OwnProfile>),
    Retry,
    Confirm,
    Confirmed(Res<OwnProfile>),
    Change,
    /// The display name was saved with the account.
    Renamed(Res<OwnProfile>),
    /// Removes the avatar, or the banner.
    Remove {
        banner: bool,
    },
    /// A change was answered; the text is what to say when it was made.
    Saved(&'static str, Res<OwnProfile>),
    /// The picture at this path was uploaded.
    Uploaded(String, Res<UploadedPicture>),
}

impl From<OwnMsg> for Msg {
    fn from(m: OwnMsg) -> Self {
        Self::Own(m)
    }
}

/// What to save for `change`: all four values, so that the profile is signed. Of an invalid one,
/// a value that shows as empty may not be: it is left alone, unless the user is asked about it.
pub fn edit_values(own: &OwnProfile, change: ProfileValues) -> ProfileValues {
    let asked = own.to_confirm.clone().unwrap_or_default();
    let pick = |new: Option<String>, held: &Option<String>, asked: Option<String>| {
        new.or_else(|| {
            let unseen =
                own.invalid && held.as_deref().is_none_or(str::is_empty) && asked.is_none();
            held.clone().filter(|_| !unseen)
        })
    };
    ProfileValues {
        name: pick(change.name, &own.fields.name, asked.name),
        bio: pick(change.bio, &own.fields.bio, asked.bio),
        avatar: pick(change.avatar, &own.fields.avatar, asked.avatar),
        banner: pick(change.banner, &own.fields.banner, asked.banner),
    }
}

/// A picture counts as seen by its id once it is on screen, as `""` if there is none, and not at
/// all while it is loading or could not be loaded.
fn seen_picture(id: Option<&String>, ready: impl Fn(&str) -> bool) -> Option<String> {
    id.filter(|id| id.is_empty() || ready(id)).cloned()
}

/// What the own card shows of `mine`: a cut bio and a picture that is not loaded do not count.
pub fn card_seen(
    mine: &ProfileValues,
    bio_cut: bool,
    ready: impl Fn(&str) -> bool,
) -> ProfileValues {
    ProfileValues {
        name: mine.name.clone(),
        bio: mine.bio.clone().filter(|b| b.is_empty() || !bio_cut),
        avatar: seen_picture(mine.avatar.as_ref(), &ready),
        banner: seen_picture(mine.banner.as_ref(), &ready),
    }
}

/// The text of the display name field: what is typed, else the chosen name, else the account's.
pub fn name_shown<'a>(
    draft: Option<&'a str>,
    own: Option<&'a OwnProfile>,
    account: &'a str,
) -> &'a str {
    let chosen = || own.and_then(|o| o.fields.name.as_deref());
    draft
        .or_else(|| chosen().filter(|n| !n.is_empty()))
        .unwrap_or(account)
}

/// A value that is there and not empty.
pub fn some(value: Option<&String>) -> Option<&str> {
    value.map(String::as_str).filter(|v| !v.is_empty())
}

impl App {
    /// Asks for the own profile.
    pub(crate) fn load_own(&self) -> Task<Msg> {
        self.call(
            |b| Box::pin(async move { b.own_profile().await }),
            |r| OwnMsg::Loaded(r).into(),
        )
    }

    /// The own profile as it is now: its name and picture show everywhere.
    pub(crate) fn apply_own(&mut self, now: OwnProfile) -> Task<Msg> {
        if self.own.profile.as_ref() == Some(&now) {
            return Task::none();
        }
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        let me = chat.me.id.clone();
        chat.set_name(&me, &now.display_name);
        chat.set_avatar(&me, some(now.fields.avatar.as_ref()).map(str::to_owned));
        if now.to_confirm.is_none() && matches!(self.dialog, Some(Dialog::ConfirmProfile)) {
            self.dialog = None;
        }
        // Right after a sign-out the question can come later than the first answer.
        let retry = now.unsure && !self.own.retried;
        self.own.retried |= retry;
        self.own.told = ProfileValues::default();
        self.own.profile = Some(now);
        let mut tasks = vec![];
        if retry {
            tasks.push(Task::perform(tokio::time::sleep(RETRY), |()| {
                OwnMsg::Retry.into()
            }));
        }
        // The own card follows.
        if let Some(Dialog::Profile(page)) = &self.dialog
            && page.user == me
        {
            let (user, scope) = (page.user.clone(), page.scope.clone());
            let who: UserId = me.clone();
            tasks.push(self.call(
                move |b| Box::pin(async move { b.profile_of(user, scope).await }),
                move |r| Msg::ProfileLoaded(who.clone(), r),
            ));
        }
        Task::batch(tasks)
    }

    fn picture_ready(&self, id: &str) -> bool {
        self.images.get(id, 1, 1).is_some()
    }

    fn settings_account(&self) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|s| s.tab == SettingsTab::Account)
    }

    /// The pictures of the own profile that the settings or the question show, to be fetched.
    pub(crate) fn own_images(&self) -> Vec<String> {
        let shown = self.settings_account() || matches!(self.dialog, Some(Dialog::ConfirmProfile));
        let Some(own) = self.own.profile.as_ref().filter(|_| shown) else {
            return vec![];
        };
        [&own.fields.avatar, &own.fields.banner]
            .into_iter()
            .filter_map(|id| some(id.as_ref()).map(str::to_owned))
            .collect()
    }

    /// Whether a picture that is asked about is not on the screen: it cannot be said to be right.
    pub(crate) fn own_unseen(&self) -> bool {
        let asked = self
            .own
            .profile
            .as_ref()
            .and_then(|o| o.to_confirm.as_ref());
        asked.is_some_and(|a| {
            [&a.avatar, &a.banner]
                .into_iter()
                .filter_map(|id| some(id.as_ref()))
                .any(|id| !self.picture_ready(id))
        })
    }

    /// The values of the own profile that are on screen as the user's own.
    fn own_seen(&self) -> ProfileValues {
        let Some(chat) = &self.chat else {
            return ProfileValues::default();
        };
        let ready = |id: &str| self.picture_ready(id);
        if let Some(Dialog::Profile(page)) = &self.dialog
            && page.user == chat.me.id
            && let Some(mine) = page.view.as_ref().and_then(|v| v.mine.as_ref())
        {
            let bio = mine.bio.as_deref().unwrap_or_default();
            let cut = crate::view_profile::bio_is_long(bio) && !page.card.all_bio;
            return card_seen(mine, cut, ready);
        }
        match &self.own.profile {
            Some(own) if self.settings_account() => {
                // The name is on screen in its field, which the account brings.
                let field = self.account.info.is_some() && self.own.name_draft.is_none();
                ProfileValues {
                    name: own.fields.name.clone().filter(|_| field),
                    ..card_seen(&own.fields, false, ready)
                }
            }
            _ => ProfileValues::default(),
        }
    }

    /// Tells the backend which values of the own profile are on screen, when that changed.
    pub(crate) fn tell_seen(&mut self) -> Task<Msg> {
        let seen = self.own_seen();
        if seen == self.own.told {
            return Task::none();
        }
        self.own.told = seen.clone();
        if seen == ProfileValues::default() {
            return Task::none();
        }
        self.call(
            move |b| Box::pin(async move { b.own_profile_shown(seen).await }),
            |r| OwnMsg::Loaded(r).into(),
        )
    }

    /// Saves `change` to the own profile.
    fn save_own(
        &self,
        change: ProfileValues,
        answer: impl Fn(Res<OwnProfile>) -> OwnMsg + Send + 'static,
    ) -> Task<Msg> {
        let known = self.own.profile.clone();
        self.call(
            move |b| {
                Box::pin(async move {
                    let own = match known {
                        Some(own) => own,
                        None => b.own_profile().await?,
                    };
                    b.save_profile(edit_values(&own, change)).await
                })
            },
            move |r| answer(r).into(),
        )
    }

    pub(crate) fn save_bio(&self, bio: String) -> Task<Msg> {
        let change = ProfileValues {
            bio: Some(bio),
            ..Default::default()
        };
        self.save_own(change, |r| OwnMsg::Saved("Bio saved.", r))
    }

    /// The button of the avatar or banner dialog: the chosen file is uploaded first, to be shown
    /// as it is served, and the next press uses it.
    pub(crate) fn submit_own_picture(&mut self) -> Task<Msg> {
        let (f, banner) = match &mut self.dialog {
            Some(Dialog::Avatar(f)) => (f, false),
            Some(Dialog::Banner(f)) => (f, true),
            _ => return Task::none(),
        };
        f.busy = true;
        f.error = None;
        if f.b.is_empty() {
            let path = f.a.trim().to_owned();
            let from = PathBuf::from(&path);
            return self.call(
                move |b| Box::pin(async move { b.upload_picture(from).await }),
                move |r| OwnMsg::Uploaded(path.clone(), r).into(),
            );
        }
        let id = Some(f.b.clone());
        let (change, done) = if banner {
            let change = ProfileValues {
                banner: id,
                ..Default::default()
            };
            (change, "Banner changed.")
        } else {
            let change = ProfileValues {
                avatar: id,
                ..Default::default()
            };
            (change, "Avatar changed.")
        };
        self.save_own(change, move |r| OwnMsg::Saved(done, r))
    }

    /// The account's name and address were saved: a changed name goes to the profile too.
    pub(crate) fn rename_own(&mut self) -> Task<Msg> {
        let Some(name) = self.own.rename.take() else {
            self.own.name_draft = None;
            return Task::none();
        };
        let change = ProfileValues {
            name: Some(name),
            ..Default::default()
        };
        self.save_own(change, OwnMsg::Renamed)
    }

    pub(crate) fn update_own(&mut self, msg: OwnMsg) -> Task<Msg> {
        match msg {
            OwnMsg::Loaded(Ok(own)) | OwnMsg::Renamed(Ok(own)) => {
                if self.own.rename.is_none() && self.own.name_draft == own.fields.name {
                    self.own.name_draft = None;
                }
                return self.apply_own(own);
            }
            // Told again when the screen is opened again, or the connection is back.
            OwnMsg::Loaded(Err(e)) => eprintln!("own profile not loaded: {}", e.0),
            OwnMsg::Renamed(Err(e)) => {
                let reload = self.reload_if_overtaken(&e);
                self.account.notice = Some(e.0);
                return reload;
            }
            OwnMsg::Retry => {
                return self.call(
                    |b| {
                        Box::pin(async move { b.own_profile_shown(ProfileValues::default()).await })
                    },
                    |r| OwnMsg::Loaded(r).into(),
                );
            }
            OwnMsg::Confirm => {
                let asked = self.own.profile.as_ref().and_then(|o| o.to_confirm.clone());
                if let Some(values) = asked
                    && !self.own.busy
                    && !self.own_unseen()
                {
                    self.own.busy = true;
                    self.own.error = None;
                    return self.call(
                        move |b| Box::pin(async move { b.confirm_profile(values).await }),
                        |r| OwnMsg::Confirmed(r).into(),
                    );
                }
            }
            OwnMsg::Confirmed(r) => {
                self.own.busy = false;
                match r {
                    Ok(own) => return self.apply_own(own),
                    Err(e) => {
                        let reload = self.reload_if_overtaken(&e);
                        self.own.error = Some(e.0);
                        return reload;
                    }
                }
            }
            OwnMsg::Change => {
                self.dialog = None;
                return self.update(Msg::OpenSettings);
            }
            OwnMsg::Remove { banner } => {
                let none = Some(String::new());
                let (change, done) = if banner {
                    let change = ProfileValues {
                        banner: none,
                        ..Default::default()
                    };
                    (change, "Banner removed.")
                } else {
                    let change = ProfileValues {
                        avatar: none,
                        ..Default::default()
                    };
                    (change, "Avatar removed.")
                };
                return self.save_own(change, move |r| OwnMsg::Saved(done, r));
            }
            OwnMsg::Saved(done, r) => {
                let open = matches!(
                    self.dialog,
                    Some(Dialog::Avatar(_) | Dialog::Banner(_) | Dialog::Bio(_))
                );
                return match r {
                    Ok(own) => {
                        let applied = self.apply_own(own);
                        let said = if open {
                            self.update(Msg::DialogDone(Ok(DialogOk::Note(done.into()))))
                        } else {
                            self.toast_as(crate::theme::ToastKind::Success, done.to_owned());
                            Task::none()
                        };
                        Task::batch([applied, said])
                    }
                    Err(e) => {
                        let reload = self.reload_if_overtaken(&e);
                        let said = if open {
                            self.update(Msg::DialogDone(Err(e)))
                        } else {
                            self.toast(e.0);
                            Task::none()
                        };
                        Task::batch([reload, said])
                    }
                };
            }
            OwnMsg::Uploaded(path, r) => {
                if let Some(Dialog::Avatar(f) | Dialog::Banner(f)) = &mut self.dialog
                    && f.a.trim() == path
                {
                    f.busy = false;
                    let shown = r.map_err(|e| e.0).and_then(|up| {
                        let versions = crate::images::decode_picture(&up.bytes)?;
                        let full = versions.into_iter().next().ok_or("Empty picture.")?;
                        Ok((up.id, full))
                    });
                    match shown {
                        Ok((id, d)) => {
                            f.b = id;
                            f.preview = Some(iced::widget::image::Handle::from_rgba(
                                d.width, d.height, d.rgba,
                            ));
                        }
                        Err(e) => f.error = Some(e),
                    }
                }
            }
        }
        Task::none()
    }

    /// Another device was first: the profile is loaded again.
    fn reload_if_overtaken(&self, BackendError(e): &BackendError) -> Task<Msg> {
        if e == CHANGED_NOTE {
            self.load_own()
        } else {
            Task::none()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::app::Form;
    use crate::backend::{Backend, Event};
    use crate::mock::MockBackend;
    use crate::state::Chat;

    fn values(name: &str, bio: &str, avatar: &str, banner: &str) -> ProfileValues {
        ProfileValues {
            name: Some(name.into()),
            bio: Some(bio.into()),
            avatar: Some(avatar.into()),
            banner: Some(banner.into()),
        }
    }

    fn own(fields: ProfileValues) -> OwnProfile {
        OwnProfile {
            display_name: "Me".into(),
            fields,
            ..Default::default()
        }
    }

    fn asked() -> OwnProfile {
        OwnProfile {
            to_confirm: Some(ProfileValues {
                name: Some("Other".into()),
                avatar: Some("asked-pic".into()),
                ..Default::default()
            }),
            ..own(values("Other", "", "asked-pic", ""))
        }
    }

    fn app() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoggedIn(Ok(crate::mock::seed_user())));
        app.chat = Some(Chat::new(crate::mock::seed_user()));
        app
    }

    fn loaded(app: &mut App, p: OwnProfile) {
        let _ = app.update(OwnMsg::Loaded(Ok(p)).into());
    }

    fn picture_arrives(app: &mut App, id: &str) {
        app.images.request(id);
        let decoded = crate::images::decode_picture(&crate::mock::demo_picture(id));
        let _ = app.update(Msg::ImageLoaded(id.to_owned(), decoded));
    }

    #[test]
    fn a_change_names_all_four_values_so_that_the_profile_is_signed() {
        let change = ProfileValues {
            bio: Some("new".into()),
            ..Default::default()
        };
        assert_eq!(
            edit_values(&own(values("N", "old", "a", "")), change.clone()),
            values("N", "new", "a", "")
        );
        // Of an invalid profile an empty value may be one that cannot be seen: it is left alone,
        // unless it is asked about.
        let broken = OwnProfile {
            invalid: true,
            to_confirm: Some(ProfileValues {
                banner: Some(String::new()),
                ..Default::default()
            }),
            ..own(values("", "", "a", ""))
        };
        assert_eq!(
            edit_values(&broken, change),
            ProfileValues {
                name: None,
                bio: Some("new".into()),
                avatar: Some("a".into()),
                banner: Some(String::new()),
            }
        );
    }

    #[test]
    fn a_cut_bio_and_a_picture_that_did_not_load_were_not_seen() {
        let mine = values("", "long", "a", "");
        let seen = card_seen(&mine, true, |_| false);
        assert_eq!(seen.name.as_deref(), Some(""));
        assert_eq!(seen.banner.as_deref(), Some(""));
        assert_eq!((seen.bio, seen.avatar), (None, None));
        assert_eq!(card_seen(&mine, false, |_| true), mine);
        // Where a nickname stands the name is not on screen.
        let nick = ProfileValues { name: None, ..mine };
        assert_eq!(card_seen(&nick, false, |_| true).name, None);
    }

    #[test]
    fn the_name_field_shows_the_chosen_name_else_the_accounts() {
        let chosen = own(values("Chosen", "", "", ""));
        let none = own(values("", "", "", ""));
        assert_eq!(name_shown(None, Some(&chosen), "acct"), "Chosen");
        assert_eq!(name_shown(None, Some(&none), "acct"), "acct");
        assert_eq!(name_shown(Some("typed"), Some(&chosen), "acct"), "typed");
    }

    #[test]
    fn a_loaded_profile_renames_me_and_one_with_a_question_can_be_checked() {
        let mut app = app();
        loaded(&mut app, asked());
        let chat = app.chat.as_ref().unwrap();
        assert_eq!(chat.me.name, "Me");
        assert_eq!(chat.me.avatar.as_deref(), Some("asked-pic"));
        let _ = app.update(Msg::OpenDialog(Dialog::ConfirmProfile));
        assert!(matches!(app.dialog, Some(Dialog::ConfirmProfile)));
        assert_eq!(app.own_images(), ["asked-pic"]);
    }

    #[test]
    fn yes_waits_for_the_asked_picture_and_enter_does_not_say_it() {
        let mut app = app();
        loaded(&mut app, asked());
        let _ = app.update(Msg::OpenDialog(Dialog::ConfirmProfile));
        app.images = crate::images::ImageCache::default();
        assert!(app.own_unseen());
        let _ = app.update(OwnMsg::Confirm.into());
        assert!(!app.own.busy);
        picture_arrives(&mut app, "asked-pic");
        assert!(!app.own_unseen());
        let _ = app.update(Msg::DialogSubmit);
        assert!(!app.own.busy);
        let _ = app.update(OwnMsg::Confirm.into());
        assert!(app.own.busy);
        // Still something to ask: the question stays.
        let mut more = asked();
        more.display_name = "Still".into();
        let _ = app.update(OwnMsg::Confirmed(Ok(more)).into());
        assert!(!app.own.busy);
        assert!(matches!(app.dialog, Some(Dialog::ConfirmProfile)));
        let _ = app.update(OwnMsg::Confirmed(Ok(own(values("Other", "", "", "")))).into());
        assert!(app.dialog.is_none());
    }

    #[test]
    fn a_save_that_was_overtaken_keeps_what_was_typed() {
        let mut app = app();
        let _ = app.update(Msg::BioLoaded(Ok(own(values("", "old", "", "")))));
        app.bio_editor = iced::widget::text_editor::Content::with_text("typed");
        let _ = app.update(Msg::DialogSubmit);
        let err = BackendError(CHANGED_NOTE.into());
        let _ = app.update(OwnMsg::Saved("Bio saved.", Err(err)).into());
        let Some(Dialog::Bio(f)) = &app.dialog else {
            panic!("the editor closed");
        };
        assert_eq!(f.error.as_deref(), Some(CHANGED_NOTE));
        assert!(!f.busy);
        assert_eq!(app.bio_editor.text().trim_end(), "typed");
    }

    #[test]
    fn a_new_picture_is_shown_as_served_before_it_is_used() {
        let mut app = app();
        app.dialog = Some(Dialog::Avatar(Form::default()));
        let chosen = crate::picker::ChosenImage {
            path: "/tmp/me.png".into(),
            bytes: vec![],
            preview: crate::images::decode_picture(&crate::mock::demo_picture("x"))
                .unwrap()
                .remove(0),
        };
        let _ = app.update(Msg::ImagePicked(Ok(Some(chosen))));
        assert!(matches!(&app.dialog, Some(Dialog::Avatar(f)) if f.busy));
        let up = UploadedPicture {
            id: "served".into(),
            bytes: crate::mock::demo_picture("served"),
        };
        let _ = app.update(OwnMsg::Uploaded("/tmp/me.png".into(), Ok(up)).into());
        assert!(matches!(&app.dialog, Some(Dialog::Avatar(f)) if !f.busy && f.b == "served"));
        // Now the button uses it.
        let _ = app.update(Msg::DialogSubmit);
        assert!(matches!(&app.dialog, Some(Dialog::Avatar(f)) if f.busy));
        let _ = app
            .update(OwnMsg::Saved("Avatar changed.", Ok(own(values("", "", "served", "")))).into());
        assert!(app.dialog.is_none());
    }

    #[test]
    fn the_own_card_and_the_settings_tell_what_they_show() {
        let mut app = app();
        loaded(&mut app, own(values("", "Short.", "", "")));
        app.settings = Some(crate::app::Settings {
            tab: SettingsTab::Account,
            sessions: None,
            security: None,
        });
        let _ = app.update(Msg::CloseDialog);
        // The account is not loaded: the name field is not on screen.
        assert_eq!(app.own.told.bio.as_deref(), Some("Short."));
        assert_eq!(app.own.told.name, None);
        app.settings = None;
        let _ = app.update(Msg::CloseDialog);
        assert_eq!(app.own.told, ProfileValues::default());
    }

    #[tokio::test]
    async fn the_mock_asks_until_told_yes() {
        let mock = MockBackend::new();
        mock.ask_about_profile();
        let own = mock.own_profile().await.unwrap();
        let asked = own.to_confirm.expect("a question");
        let after = mock.confirm_profile(asked).await.unwrap();
        assert_eq!(after.to_confirm, None);
        mock.profile_changed_elsewhere();
        let err = mock.save_profile(after.fields).await.unwrap_err();
        assert_eq!(err.0, CHANGED_NOTE);
    }

    #[test]
    fn an_event_brings_the_question() {
        let mut app = app();
        let _ = app.update(Msg::Event(Event::OwnProfile(Box::new(asked()))));
        assert!(app.own.profile.as_ref().unwrap().to_confirm.is_some());
        let _ = app.update(Msg::Event(Event::NameChanged {
            user: UserId::new("ada@x.org"),
            name: "Ada".into(),
        }));
    }
}
