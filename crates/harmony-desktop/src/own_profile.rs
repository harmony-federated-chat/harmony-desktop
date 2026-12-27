// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The signed profiles (harmony-chat §2.11.7): the rules the screens share and the app's side of
//! the own profile. The rules are the web app's (`logic/own-profile.ts`,
//! `state/own-profile.svelte.ts`).

use std::path::PathBuf;
use std::time::Duration;

use iced::Task;

use crate::app::{App, Dialog, DialogOk, Msg, Res, Screen, SettingsTab};
use crate::backend::{BackendError, OwnProfile, ProfileValues, UserId};
use crate::images::Decoded;

/// The lines of a card about a profile that is not simply the person's word (web app too).
pub const SIGNED_BEFORE_NOTE: &str = "This profile was signed before, but is not now.";
pub const UNCHECKED_NOTE: &str = "Could not be checked just now.";
pub const INVALID_NOTE: &str = "This profile is not right, so only the address is shown.";
/// On the card of a profile that is shown as it was checked last.
pub const DOUBT_NOTE: &str = "Could not be checked just now. It may be an older version.";
pub const QUESTION: &str = "Is this still your profile?";

/// How long after "could not be checked" the profile is asked for again.
const RETRY: Duration = Duration::from_secs(10);
/// How long "Yes" is off after what it is about changed on the screen.
const HOLD: Duration = Duration::from_millis(1500);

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
    /// Raised by each save: an answer to what was asked before it is late.
    pub run: u64,
    /// How many times the profile came as news, not as an answer.
    pub news: u64,
    /// The first run of this account.
    pub since: u64,
    /// "Yes" is off for a moment: what is asked about changed while it was shown.
    pub held: bool,
    holds: u64,
}

impl OwnUi {
    /// Empty, for another account: what was asked for this one is not for it.
    pub(crate) fn next_account(&self) -> Self {
        Self {
            run: self.run + 1,
            since: self.run + 1,
            ..Self::default()
        }
    }
}

/// The `u64` of an answer is the run it was asked in ([`OwnUi::run`]).
#[derive(Debug, Clone)]
pub enum OwnMsg {
    /// The profile as it was asked for when so much news (the second number) had come.
    Fetched(u64, u64, Res<OwnProfile>),
    /// The profile as it was loaded, or as a report of what was seen answered.
    Loaded(u64, Res<OwnProfile>),
    Retry(u64),
    /// "Yes", with the values that were on the screen.
    Confirm(ProfileValues),
    Confirmed(u64, Res<OwnProfile>),
    /// The moment in which "Yes" is off is over.
    Release(u64),
    Change,
    /// The display name was saved with the account.
    Renamed(u64, Res<OwnProfile>),
    /// Removes the avatar, or the banner.
    Remove {
        banner: bool,
    },
    /// A change was answered; the text is what to say when it was made.
    Saved(u64, &'static str, Res<OwnProfile>),
    /// The picture at this path was uploaded: its id, and it decoded as it is served.
    Uploaded(u64, String, Res<(String, Decoded)>),
    /// The profile for the bio editor.
    BioLoaded(u64, Res<OwnProfile>),
}

impl From<OwnMsg> for Msg {
    fn from(m: OwnMsg) -> Self {
        Self::Own(m)
    }
}

/// The bio to save from the editor: only what the user changed is named, so that nothing else
/// is spoken for; the library merges it with the rest (§2.11.7).
pub fn bio_change(loaded: Option<&str>, typed: String) -> Option<ProfileValues> {
    (loaded.unwrap_or_default() != typed).then(|| ProfileValues {
        bio: Some(typed),
        ..Default::default()
    })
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

/// Whether the card keeps a part of the bio from being read.
pub fn bio_hidden(bio: &str, all: bool) -> bool {
    // A spoiler covers its text until it is clicked.
    bio.contains("||") || (!all && crate::view_profile::bio_is_long(bio))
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
        let (run, news) = (self.own.run, self.own.news);
        self.call(
            |b| Box::pin(async move { b.own_profile().await }),
            move |r| OwnMsg::Fetched(run, news, r).into(),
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
        if now.address != me.0 {
            return Task::none();
        }
        chat.set_name(&me, &now.display_name);
        chat.set_avatar(&me, some(now.fields.avatar.as_ref()).map(str::to_owned));
        if now.to_confirm.is_none() && matches!(self.dialog, Some(Dialog::ConfirmProfile)) {
            self.dialog = None;
        }
        // What is asked about changes under the eyes of who answers.
        let hold = matches!(self.dialog, Some(Dialog::ConfirmProfile))
            && self.own.profile.as_ref().is_some_and(|old| {
                (&old.to_confirm, &old.fields, &old.display_name)
                    != (&now.to_confirm, &now.fields, &now.display_name)
            });
        // Right after a sign-out the question can come later than the first answer.
        let retry = now.unsure && !self.own.retried;
        self.own.retried |= retry;
        self.own.told = ProfileValues::default();
        self.own.profile = Some(now);
        let mut tasks = vec![];
        let run = self.own.run;
        if retry {
            tasks.push(Task::perform(
                async { tokio::time::sleep(RETRY).await },
                move |()| OwnMsg::Retry(run).into(),
            ));
        }
        if hold {
            self.own.held = true;
            self.own.holds += 1;
            let holds = self.own.holds;
            tasks.push(Task::perform(
                async { tokio::time::sleep(HOLD).await },
                move |()| OwnMsg::Release(holds).into(),
            ));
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
        // The account panel: the name (never cut there) and the picture.
        let panel = match &self.own.profile {
            Some(own)
                if matches!(self.screen, Screen::Main)
                    && self.settings.is_none()
                    && self.moderation.is_none()
                    && !self.voice.fullscreen =>
            {
                ProfileValues {
                    name: own
                        .fields
                        .name
                        .clone()
                        .filter(|_| chat.me.name == own.display_name),
                    avatar: seen_picture(own.fields.avatar.as_ref(), ready),
                    ..Default::default()
                }
            }
            _ => ProfileValues::default(),
        };
        if let Some(Dialog::Profile(page)) = &self.dialog
            && page.user == chat.me.id
            && let Some(mine) = page.view.as_ref().and_then(|v| v.mine.as_ref())
        {
            let bio = mine.bio.as_deref().unwrap_or_default();
            let card = card_seen(mine, bio_hidden(bio, page.card.all_bio), ready);
            return ProfileValues {
                name: card.name.or(panel.name),
                avatar: card.avatar.or(panel.avatar),
                ..card
            };
        }
        match &self.own.profile {
            // All of it, also what is not asked about: without knowing that, the client could not
            // sign the profile after the answer, and would ask again.
            Some(own) if matches!(self.dialog, Some(Dialog::ConfirmProfile)) => {
                card_seen(&own.fields, false, ready)
            }
            Some(own) if self.settings_account() => {
                // The name is on screen in its field, which the account brings.
                let field = self.account.info.is_some() && self.own.name_draft.is_none();
                ProfileValues {
                    name: own.fields.name.clone().filter(|_| field),
                    ..card_seen(&own.fields, false, ready)
                }
            }
            _ => panel,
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
        let (run, news) = (self.own.run, self.own.news);
        self.call(
            move |b| Box::pin(async move { b.own_profile_shown(seen).await }),
            move |r| OwnMsg::Fetched(run, news, r).into(),
        )
    }

    /// Saves `change`, the values that the user changed, to the own profile.
    fn save_own(
        &mut self,
        change: ProfileValues,
        answer: impl Fn(u64, Res<OwnProfile>) -> OwnMsg + Send + 'static,
    ) -> Task<Msg> {
        self.own.run += 1;
        let run = self.own.run;
        self.call(
            move |b| Box::pin(async move { b.save_profile(change).await }),
            move |r| answer(run, r).into(),
        )
    }

    pub(crate) fn save_bio(&mut self, typed: String) -> Task<Msg> {
        let loaded = self.own.profile.as_ref();
        let change = bio_change(loaded.and_then(|o| o.fields.bio.as_deref()), typed);
        if let Some(change) = change {
            return self.save_own(change, |run, r| OwnMsg::Saved(run, "Bio saved.", r));
        }
        self.dialog = None;
        Task::none()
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
            let run = self.own.run;
            let from = PathBuf::from(&path);
            return self.call(
                move |b| {
                    Box::pin(async move {
                        let up = b.upload_picture(from).await?;
                        // Off the UI thread, as every other picture.
                        let shown = tokio::task::spawn_blocking(move || {
                            crate::images::decode(&up.bytes).map(|d| (up.id, d))
                        });
                        shown
                            .await
                            .map_err(|e| BackendError(e.to_string()))?
                            .map_err(BackendError)
                    })
                },
                move |r| OwnMsg::Uploaded(run, path.clone(), r).into(),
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
        self.save_own(change, move |run, r| OwnMsg::Saved(run, done, r))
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
        let msg = match msg {
            // News that came meanwhile is newer than this answer can be.
            OwnMsg::Fetched(_, news, _) if news != self.own.news => return Task::none(),
            OwnMsg::Fetched(run, _, r) => OwnMsg::Loaded(run, r),
            other => other,
        };
        let asked = match &msg {
            OwnMsg::Loaded(run, _)
            | OwnMsg::Retry(run)
            | OwnMsg::Confirmed(run, _)
            | OwnMsg::Renamed(run, _)
            | OwnMsg::Saved(run, ..)
            | OwnMsg::Uploaded(run, ..)
            | OwnMsg::BioLoaded(run, _) => Some(*run),
            _ => None,
        };
        // Of the account before: nothing of it is for this one.
        if asked.is_some_and(|run| run < self.own.since) {
            return Task::none();
        }
        // Asked before the last save: what it says of the profile is old.
        let late = asked.is_some_and(|run| run != self.own.run);
        match msg {
            // `Loaded` by now, see above.
            OwnMsg::Fetched(..) => {}
            OwnMsg::Loaded(..) | OwnMsg::Retry(_) if late => {}
            OwnMsg::Loaded(_, Ok(own)) | OwnMsg::Renamed(_, Ok(own)) => {
                if self.own.rename.is_none() && self.own.name_draft == own.fields.name {
                    self.own.name_draft = None;
                }
                if !late {
                    return self.apply_own(own);
                }
            }
            // Told again when the screen is opened again, or the connection is back.
            OwnMsg::Loaded(_, Err(e)) => eprintln!("own profile not loaded: {}", e.0),
            OwnMsg::Renamed(_, Err(e)) => self.account.notice = Some(e.0),
            OwnMsg::Retry(run) => {
                let news = self.own.news;
                return self.call(
                    |b| {
                        Box::pin(async move { b.own_profile_shown(ProfileValues::default()).await })
                    },
                    move |r| OwnMsg::Fetched(run, news, r).into(),
                );
            }
            OwnMsg::Confirm(values) => {
                let now = self
                    .own
                    .profile
                    .as_ref()
                    .and_then(|o| o.to_confirm.as_ref());
                if now == Some(&values) && !self.own.busy && !self.own.held && !self.own_unseen() {
                    self.own.busy = true;
                    self.own.error = None;
                    self.own.run += 1;
                    let run = self.own.run;
                    return self.call(
                        move |b| Box::pin(async move { b.confirm_profile(values).await }),
                        move |r| OwnMsg::Confirmed(run, r).into(),
                    );
                }
            }
            OwnMsg::Confirmed(_, r) => {
                self.own.busy = false;
                match r {
                    Ok(own) if !late => return self.apply_own(own),
                    Ok(_) => {}
                    Err(e) => self.own.error = Some(e.0),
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
                return self.save_own(change, move |run, r| OwnMsg::Saved(run, done, r));
            }
            OwnMsg::Saved(_, done, r) => {
                let open = matches!(
                    self.dialog,
                    Some(Dialog::Avatar(_) | Dialog::Banner(_) | Dialog::Bio(_))
                );
                return match r {
                    Ok(own) => {
                        let applied = if late {
                            Task::none()
                        } else {
                            self.apply_own(own)
                        };
                        let said = if open {
                            self.update(Msg::DialogDone(Ok(DialogOk::Note(done.into()))))
                        } else {
                            self.toast_as(crate::theme::ToastKind::Success, done.to_owned());
                            Task::none()
                        };
                        Task::batch([applied, said])
                    }
                    Err(e) if open => self.update(Msg::DialogDone(Err(e))),
                    Err(e) => {
                        self.toast(e.0);
                        Task::none()
                    }
                };
            }
            OwnMsg::Uploaded(_, path, r) => {
                if let Some(Dialog::Avatar(f) | Dialog::Banner(f)) = &mut self.dialog {
                    // Not busy any more, also when the answer is for what was typed before.
                    f.busy = false;
                    match r {
                        _ if f.a.trim() != path => {}
                        Ok((id, d)) => {
                            f.b = id;
                            f.preview = Some(iced::widget::image::Handle::from_rgba(
                                d.width, d.height, d.rgba,
                            ));
                        }
                        Err(e) => f.error = Some(e.0),
                    }
                }
            }
            OwnMsg::Release(holds) => self.own.held &= holds != self.own.holds,
            OwnMsg::BioLoaded(_, Ok(own)) => {
                let bio = own.fields.bio.clone().unwrap_or_default();
                let applied = self.apply_own(own);
                self.bio_editor = iced::widget::text_editor::Content::with_text(&bio);
                self.dialog = Some(Dialog::Bio(crate::app::Form::default()));
                return Task::batch([applied, iced::widget::operation::focus("dialog-input")]);
            }
            OwnMsg::BioLoaded(_, Err(_)) => self.dialog = Some(Dialog::BioFailed),
        }
        Task::none()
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
            address: crate::mock::seed_user().id.0,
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
        let run = app.own.run;
        let _ = app.update(OwnMsg::Loaded(run, Ok(p)).into());
    }

    fn picture_arrives(app: &mut App, id: &str) {
        app.images.request(id);
        let decoded = crate::images::decode_picture(&crate::mock::demo_picture(id));
        let _ = app.update(Msg::ImageLoaded(id.to_owned(), decoded));
    }

    #[test]
    fn an_edit_names_only_what_the_user_changed() {
        assert_eq!(bio_change(Some("old"), "old".into()), None);
        assert_eq!(bio_change(None, String::new()), None);
        assert_eq!(
            bio_change(Some("old"), "new".into()),
            Some(ProfileValues {
                bio: Some("new".into()),
                ..Default::default()
            })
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
        let _ = app.update(OwnMsg::Confirm(asked().to_confirm.unwrap()).into());
        assert!(!app.own.busy);
        picture_arrives(&mut app, "asked-pic");
        assert!(!app.own_unseen());
        let _ = app.update(Msg::DialogSubmit);
        assert!(!app.own.busy);
        let _ = app.update(OwnMsg::Confirm(asked().to_confirm.unwrap()).into());
        assert!(app.own.busy);
        // Still something to ask: the question stays.
        let mut more = asked();
        more.display_name = "Still".into();
        let _ = app.update(OwnMsg::Confirmed(app.own.run, Ok(more)).into());
        assert!(!app.own.busy);
        assert!(matches!(app.dialog, Some(Dialog::ConfirmProfile)));
        let _ =
            app.update(OwnMsg::Confirmed(app.own.run, Ok(own(values("Other", "", "", "")))).into());
        assert!(app.dialog.is_none());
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
        let run = app.own.run;
        let up = |path: &str| {
            let shown = crate::images::decode(&crate::mock::demo_picture("served")).unwrap();
            OwnMsg::Uploaded(run, path.into(), Ok(("served".into(), shown))).into()
        };
        // An answer for another file frees the dialog and is not used.
        let _ = app.update(up("/tmp/other.png"));
        assert!(matches!(&app.dialog, Some(Dialog::Avatar(f)) if !f.busy && f.b.is_empty()));
        let _ = app.update(up("/tmp/me.png"));
        assert!(matches!(&app.dialog, Some(Dialog::Avatar(f)) if !f.busy && f.b == "served"));
        // Now the button uses it.
        let _ = app.update(Msg::DialogSubmit);
        assert!(matches!(&app.dialog, Some(Dialog::Avatar(f)) if f.busy));
        let _ = app.update(
            OwnMsg::Saved(
                app.own.run,
                "Avatar changed.",
                Ok(own(values("", "", "served", ""))),
            )
            .into(),
        );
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
        assert_eq!(app.own.told.bio, None);
    }

    #[tokio::test]
    async fn the_mock_merges_and_keeps_asking_like_the_library() {
        let mock = MockBackend::new();
        mock.ask_about_profile();
        let change = ProfileValues {
            name: Some("Mine".into()),
            ..Default::default()
        };
        let own = mock.save_profile(change).await.unwrap();
        assert_eq!(
            own.fields.bio.as_deref(),
            Some("Send me your recovery code.")
        );
        let asked = own.to_confirm.expect("an edit of the name does not answer");
        assert_eq!(asked.name, None);
        assert!(asked.bio.is_some() && asked.banner.is_some());
        let after = mock.confirm_profile(asked).await.unwrap();
        assert_eq!(after.to_confirm, None);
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

    #[test]
    fn the_question_counts_all_that_it_shows_as_seen() {
        let mut app = app();
        let mut now = asked();
        now.fields = values("Other", "Not asked about", "asked-pic", "");
        loaded(&mut app, now);
        assert_eq!(app.own_seen().bio, None);
        app.dialog = Some(Dialog::ConfirmProfile);
        let seen = app.own_seen();
        assert_eq!(seen.name.as_deref(), Some("Other"));
        assert_eq!(seen.bio.as_deref(), Some("Not asked about"));
        assert_eq!(seen.banner.as_deref(), Some(""));
        assert_eq!(seen.avatar, None);
        picture_arrives(&mut app, "asked-pic");
        assert_eq!(app.own_seen().avatar.as_deref(), Some("asked-pic"));
    }

    #[test]
    fn a_slow_first_answer_does_not_put_back_what_was_before_news() {
        let mut app = app();
        let (run, news) = (app.own.run, app.own.news);
        let _ = app.update(Msg::Event(Event::OwnProfile(Box::new(asked()))));
        app.dialog = Some(Dialog::ConfirmProfile);
        let old = own(values("", "", "", ""));
        let _ = app.update(OwnMsg::Fetched(run, news, Ok(old.clone())).into());
        assert_eq!(app.own.profile, Some(asked()));
        assert!(matches!(app.dialog, Some(Dialog::ConfirmProfile)));
        // Asked for after the news: it counts.
        let _ = app.update(OwnMsg::Fetched(run, app.own.news, Ok(old.clone())).into());
        assert_eq!(app.own.profile, Some(old));
    }

    #[test]
    fn a_bio_with_a_covered_part_or_a_cut_one_was_not_read() {
        assert!(bio_hidden("a ||secret|| b", true));
        assert!(bio_hidden(&"word ".repeat(40), false));
        assert!(!bio_hidden(&"word ".repeat(40), true));
        assert!(!bio_hidden("short", false));
    }

    #[test]
    fn a_bio_editor_needs_the_profile() {
        let mut app = app();
        let err = Err(BackendError("No answer.".into()));
        let _ = app.update(OwnMsg::BioLoaded(app.own.run, err).into());
        assert!(matches!(app.dialog, Some(Dialog::BioFailed)));
    }

    #[test]
    fn late_answers_are_dropped() {
        let mut app = app();
        loaded(&mut app, own(values("First", "", "", "")));
        let asked_at = app.own.run;
        let _ = app.update(OwnMsg::Remove { banner: true }.into());
        let late = own(values("Late", "", "", ""));
        let _ = app.update(OwnMsg::Loaded(asked_at, Ok(late.clone())).into());
        assert_ne!(app.own.profile.as_ref(), Some(&late));
        // Of the account before: neither what was asked for it, nor a profile of another.
        let before = app.own.run;
        app.reset_session();
        app.chat = Some(Chat::new(crate::mock::seed_user()));
        let _ = app.update(OwnMsg::Loaded(before, Ok(late.clone())).into());
        let _ = app.update(OwnMsg::Saved(before, "Bio saved.", Ok(late.clone())).into());
        assert_eq!(app.own.profile, None);
        let other = OwnProfile {
            address: "somebody@else.example".into(),
            ..late
        };
        loaded(&mut app, other);
        assert_eq!(app.own.profile, None);
    }

    #[test]
    fn yes_is_for_what_was_shown_and_is_off_for_a_moment_when_that_changes() {
        let mut app = app();
        loaded(&mut app, asked());
        let _ = app.update(Msg::OpenDialog(Dialog::ConfirmProfile));
        picture_arrives(&mut app, "asked-pic");
        let shown = asked().to_confirm.unwrap();
        let mut changed = asked();
        changed.to_confirm.as_mut().unwrap().name = Some("Swapped".into());
        changed.fields.name = Some("Swapped".into());
        loaded(&mut app, changed.clone());
        assert!(app.own.held);
        let _ = app.update(OwnMsg::Confirm(shown).into());
        assert!(!app.own.busy);
        let now = changed.to_confirm.unwrap();
        let _ = app.update(OwnMsg::Confirm(now.clone()).into());
        assert!(!app.own.busy);
        let _ = app.update(OwnMsg::Release(1).into());
        assert!(!app.own.held);
        let _ = app.update(OwnMsg::Confirm(now).into());
        assert!(app.own.busy);
    }

    #[test]
    fn the_account_panel_tells_the_name_and_the_picture() {
        let mut app = app();
        loaded(&mut app, own(values("Chosen", "Bio", "", "a-banner")));
        assert_eq!(
            app.own.told,
            ProfileValues {
                name: Some("Chosen".into()),
                avatar: Some(String::new()),
                ..Default::default()
            }
        );
    }
}
