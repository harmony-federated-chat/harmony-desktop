// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! "Write to somebody" (UX 2a): the dialog's messages. The rules are in `crate::write`.

use std::sync::Arc;
use std::time::Duration;

use iced::Task;
use iced::widget::operation;

use crate::backend::{Backend, NewGroup};
use crate::write::{Step, WriteForm};

use super::*;

#[derive(Debug, Clone)]
pub enum WriteMsg {
    Query(String),
    Name(String),
    /// A suggestion was taken.
    Choose(UserId),
    /// "Add another": the typed address joins the chosen.
    AddTyped,
    Remove(UserId),
    Submit,
    /// The answer of an attempt's lookup: why these cannot be written to.
    Checked(u64, Vec<UserId>, Option<String>),
    /// The conversation of an attempt was started, or was not.
    Started(u64, Res<NewGroup>),
    /// Sends those who were not asked the request again.
    AskAgain(ChannelId),
    /// Who of them could still not be asked.
    Asked(ChannelId, Vec<UserId>),
}

impl From<WriteMsg> for Msg {
    fn from(msg: WriteMsg) -> Self {
        Msg::Write(msg)
    }
}

/// How long a lookup may take, as in the web app.
const LOOKUP_WAIT: Duration = Duration::from_secs(10);

/// Why the first of these that has no account cannot be written to.
async fn check(backend: Arc<dyn Backend>, unknown: Vec<UserId>, wait: Duration) -> Option<String> {
    let mut lookups = tokio::task::JoinSet::new();
    for (i, id) in unknown.iter().cloned().enumerate() {
        let backend = Arc::clone(&backend);
        lookups.spawn(async move {
            let found = tokio::time::timeout(wait, backend.lookup_account(id)).await;
            (i, found.ok().and_then(Result::ok))
        });
    }
    let mut found = vec![crate::write::Lookup::Unreachable; unknown.len()];
    while let Some(done) = lookups.join_next().await {
        if let Ok((i, Some(answer))) = done {
            found[i] = answer;
        }
    }
    unknown
        .iter()
        .zip(found)
        .find_map(|(id, f)| crate::write::lookup_problem(f, &id.0))
}

impl App {
    pub(super) fn update_write(&mut self, msg: WriteMsg) -> Task<Msg> {
        match msg {
            WriteMsg::Started(attempt, result) => return self.write_started(attempt, result),
            WriteMsg::AskAgain(channel) => return self.ask_again(channel),
            WriteMsg::Asked(channel, failed) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let names = chat.names_in(&channel, &failed);
                chat.not_asked.insert(channel, failed);
                if !names.is_empty() {
                    self.toast(crate::write::not_asked_note(&names));
                }
                return Task::none();
            }
            _ => {}
        }
        let (Some(chat), Some(Dialog::Write(form))) = (&self.chat, &mut self.dialog) else {
            return Task::none();
        };
        match msg {
            WriteMsg::Query(q) => {
                form.query = q;
                form.error = None;
                form.checking = None;
            }
            WriteMsg::Name(name) => form.name = name,
            WriteMsg::Remove(user) => {
                form.chosen.retain(|u| *u != user);
                form.error = None;
                form.checking = None;
                return operation::focus("dialog-input");
            }
            WriteMsg::Choose(user) => return choose(form, user),
            WriteMsg::AddTyped => {
                if let Some(user) = chat.typed_target(&form.query) {
                    return choose(form, user);
                }
            }
            WriteMsg::Submit => {
                if form.checking.is_some() || form.starting.is_some() {
                    return Task::none();
                }
                form.error = None;
                let typed = chat.typed_target(&form.query);
                let found = chat.write_suggestions(&form.chosen, &form.query);
                let step = crate::write::submit(
                    form,
                    typed.as_ref(),
                    &found,
                    &chat.me.id,
                    chat.blocked(),
                    |u| chat.account_name(u),
                );
                match step {
                    Step::Nothing => {}
                    Step::Choose(user) => return choose(form, user),
                    Step::Error(e) => form.error = Some(e),
                    Step::Start(ids) => {
                        self.write_attempt += 1;
                        let attempt = self.write_attempt;
                        // Somebody not known yet is named by the address.
                        let names: Vec<String> = ids
                            .iter()
                            .map(|u| {
                                if chat.knows(u) {
                                    chat.account_name(u)
                                } else {
                                    u.0.clone()
                                }
                            })
                            .collect();
                        form.looking = names.join(", ");
                        let unknown: Vec<UserId> =
                            ids.iter().filter(|u| !chat.knows(u)).cloned().collect();
                        form.checking = Some(attempt);
                        if unknown.is_empty() {
                            return self.write_to(attempt, ids);
                        }
                        return self.call(
                            move |b| {
                                Box::pin(async move { Ok(check(b, unknown, LOOKUP_WAIT).await) })
                            },
                            move |r| {
                                let problem = r.unwrap_or_else(|e| Some(e.0));
                                Msg::Write(WriteMsg::Checked(attempt, ids.clone(), problem))
                            },
                        );
                    }
                }
            }
            WriteMsg::Checked(attempt, ids, problem) => {
                if form.checking != Some(attempt) {
                    return Task::none();
                }
                match problem {
                    Some(p) => {
                        form.checking = None;
                        form.error = Some(p);
                    }
                    None => return self.write_to(attempt, ids),
                }
            }
            WriteMsg::Started(..) | WriteMsg::AskAgain(_) | WriteMsg::Asked(..) => {}
        }
        Task::none()
    }

    fn ask_again(&mut self, channel: ChannelId) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        let users = chat.still_not_asked(&channel);
        let back = channel.clone();
        self.call(
            move |b| {
                Box::pin(async move {
                    let mut failed = Vec::new();
                    for user in users {
                        if b.ask_again(channel.clone(), user.clone()).await.is_err() {
                            failed.push(user);
                        }
                    }
                    Ok(failed)
                })
            },
            move |r| Msg::Write(WriteMsg::Asked(back.clone(), r.unwrap_or_default())),
        )
    }

    /// Asks as whom, then opens the conversation with one person or starts a group with several.
    /// The dialog stays until that is answered.
    fn write_to(&mut self, attempt: u64, ids: Vec<UserId>) -> Task<Msg> {
        let Some(Dialog::Write(form)) = &mut self.dialog else {
            return Task::none();
        };
        form.checking = None;
        form.starting = Some(attempt);
        let held = Box::new(form.clone());
        self.update(Msg::AskPersona(PersonaFor::Write(ids, held)))
    }

    fn write_started(&mut self, attempt: u64, result: Res<NewGroup>) -> Task<Msg> {
        let current = matches!(&self.dialog, Some(Dialog::Write(f)) if f.starting == Some(attempt));
        match result {
            Ok(NewGroup { dm, not_asked }) => {
                if !not_asked.is_empty()
                    && let Some(chat) = &mut self.chat
                {
                    let left = not_asked.iter().map(UserId::new).collect();
                    chat.not_asked.insert(dm.id.clone(), left);
                }
                // A closed dialog shows nothing more.
                if current && !not_asked.is_empty() {
                    // Named as the group names them, else by the address.
                    let names: Vec<String> = not_asked
                        .iter()
                        .map(|f| {
                            dm.participants
                                .iter()
                                .find(|u| u.id.0 == *f)
                                .map_or_else(|| f.clone(), |u| u.name.clone())
                        })
                        .collect();
                    self.toast(crate::write::not_asked_note(&names));
                }
                if current {
                    self.dialog = None;
                    return self.update(Msg::DmOpened(Ok(dm)));
                }
                // Closed meanwhile: it is listed, and nothing opens.
                if let Some(chat) = &mut self.chat
                    && dm.status != crate::backend::DmStatus::Draft
                {
                    chat.add_dm(dm);
                }
            }
            Err(e) if current && e.0 == crate::backend::THEY_ASKED => return self.show_requests(),
            Err(e) => {
                if let Some(Dialog::Write(form)) = &mut self.dialog
                    && current
                {
                    form.starting = None;
                    form.error = Some(crate::write::start_problem(&e.0));
                }
            }
        }
        Task::none()
    }

    /// The message requests, read again.
    pub(super) fn show_requests(&mut self) -> Task<Msg> {
        self.dialog = Some(Dialog::DmRequests);
        self.call(
            |b| Box::pin(async move { b.list_dm_requests().await }),
            Msg::RequestsLoaded,
        )
    }
}

/// Puts a person on the list, and the keyboard back into the address field.
fn choose(form: &mut WriteForm, user: UserId) -> Task<Msg> {
    if !form.chosen.contains(&user) {
        if form.chosen.len() >= crate::write::MAX_OTHERS {
            form.error = Some(crate::write::GROUP_FULL.to_owned());
            return operation::focus("dialog-input");
        }
        form.chosen.push(user);
    }
    form.query.clear();
    form.error = None;
    form.checking = None;
    operation::focus("dialog-input")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockBackend;
    use crate::write::Lookup;

    fn block<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn app(query: &str) -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let mut chat = Chat::new(crate::mock::seed_user());
        chat.set_dms(block(app.backend.list_dms()).unwrap());
        app.chat = Some(chat);
        app.screen = Screen::Main;
        let _ = app.update(Msg::OpenDialog(Dialog::Write(WriteForm::new(query))));
        app
    }

    fn form(app: &App) -> &WriteForm {
        match &app.dialog {
            Some(Dialog::Write(f)) => f,
            other => panic!("{other:?}"),
        }
    }

    fn send(app: &mut App, msg: WriteMsg) {
        let _ = app.update(Msg::Write(msg));
    }

    fn new_group(not_asked: &[&str]) -> NewGroup {
        let mut dm = crate::app::test_dm("new-group", &["ada", "bo"]);
        dm.pending = vec![UserId::new("ada"), UserId::new("bo")];
        NewGroup {
            dm,
            not_asked: not_asked.iter().map(ToString::to_string).collect(),
        }
    }

    /// Chooses Farid and submits: the start runs under the number returned.
    fn starting(app: &mut App) -> u64 {
        send(app, WriteMsg::Choose(UserId::new("u-farid")));
        send(app, WriteMsg::Submit);
        form(app).starting.expect("starting")
    }

    #[test]
    fn an_unknown_address_is_looked_up_and_the_problem_is_shown() {
        let mut app = app("zed@x.org");
        send(&mut app, WriteMsg::Submit);
        let n = form(&app).checking.unwrap();
        assert_eq!(form(&app).looking, "zed@x.org");
        let ids = vec![UserId::new("zed@x.org")];
        send(
            &mut app,
            WriteMsg::Checked(n, ids, Some("There is no account zed@x.org.".into())),
        );
        assert_eq!(form(&app).checking, None);
        assert_eq!(
            form(&app).error.as_deref(),
            Some("There is no account zed@x.org.")
        );
    }

    #[test]
    fn an_answer_for_an_edited_field_changes_nothing() {
        let mut app = app("zed@x.org");
        send(&mut app, WriteMsg::Submit);
        let n = form(&app).checking.unwrap();
        send(&mut app, WriteMsg::Query("zed@y.org".into()));
        let ids = vec![UserId::new("zed@x.org")];
        send(&mut app, WriteMsg::Checked(n, ids, Some("late".into())));
        assert_eq!(form(&app).error, None);
        assert_eq!(form(&app).checking, None);
    }

    #[test]
    fn closing_drops_the_lookup_and_a_new_attempt_is_not_blocked() {
        let mut app = app("zed@x.org");
        send(&mut app, WriteMsg::Submit);
        let old = form(&app).checking.unwrap();
        let _ = app.update(Msg::Escape);
        let _ = app.update(Msg::OpenDialog(Dialog::Write(WriteForm::new("zed@x.org"))));
        send(&mut app, WriteMsg::Submit);
        let new = form(&app).checking.unwrap();
        assert_ne!(old, new);
        let ids = vec![UserId::new("zed@x.org")];
        send(&mut app, WriteMsg::Checked(old, ids, Some("late".into())));
        assert_eq!(form(&app).error, None);
        assert_eq!(form(&app).checking, Some(new));
    }

    #[test]
    fn a_start_that_was_closed_opens_nothing() {
        let mut app = app("");
        let n = starting(&mut app);
        let _ = app.update(Msg::Escape);
        let before = app.chat.as_ref().unwrap().nav.clone();
        send(&mut app, WriteMsg::Started(n, Ok(new_group(&[]))));
        assert_eq!(app.chat.as_ref().unwrap().nav, before);
        assert!(app.dialog.is_none());
    }

    #[test]
    fn a_persona_answer_after_closing_starts_nothing() {
        let mut app = app("");
        let n = starting(&mut app);
        let held = form(&app).clone();
        let _ = app.update(Msg::Escape);
        let purpose = PersonaFor::Write(vec![UserId::new("u-farid")], Box::new(held));
        let task = app.update(Msg::PersonasFor(purpose, Ok(vec![])));
        assert_eq!((task.units(), n > 0), (0, true));
        assert!(app.dialog.is_none());
    }

    #[test]
    fn a_failed_start_is_told_in_the_dialog() {
        let mut app = app("");
        let n = starting(&mut app);
        let why = crate::write::peer_problem("ada@x.org", false);
        send(
            &mut app,
            WriteMsg::Started(n, Err(crate::backend::BackendError(why.clone()))),
        );
        assert_eq!(form(&app).error, Some(why));
        assert_eq!(form(&app).starting, None);
    }

    #[test]
    fn a_group_opens_and_says_who_could_not_be_asked() {
        let mut app = app("");
        let n = starting(&mut app);
        send(&mut app, WriteMsg::Started(n, Ok(new_group(&["ada"]))));
        assert!(app.dialog.is_none());
        let chat = app.chat.as_ref().unwrap();
        assert_eq!(chat.nav, Nav::Dm(ChannelId::new("new-group")));
        assert_eq!(
            app.toast.as_ref().map(|t| t.0.as_str()),
            Some("Could not send a message request to ada.")
        );
    }

    #[test]
    fn who_was_not_asked_stays_said_until_asked_again() {
        let mut app = app("");
        let n = starting(&mut app);
        send(&mut app, WriteMsg::Started(n, Ok(new_group(&["ada"]))));
        let channel = ChannelId::new("new-group");
        let line = |app: &App| app.chat.as_ref().unwrap().not_asked_line(&channel);
        assert_eq!(line(&app).as_deref(), Some("ada has not been asked yet"));
        let task = app.update(Msg::Write(WriteMsg::AskAgain(channel.clone())));
        assert_eq!(task.units(), 1);
        app.toast = None;
        send(
            &mut app,
            WriteMsg::Asked(channel.clone(), vec![UserId::new("ada")]),
        );
        assert!(line(&app).is_some());
        assert_eq!(
            app.toast.as_ref().map(|t| t.0.as_str()),
            Some("Could not send a message request to ada.")
        );
        send(&mut app, WriteMsg::Asked(channel.clone(), vec![]));
        assert_eq!(line(&app), None);
    }

    #[test]
    fn a_group_made_after_closing_is_listed_and_says_nothing() {
        let mut app = app("");
        let n = starting(&mut app);
        let _ = app.update(Msg::Escape);
        app.toast = None;
        send(&mut app, WriteMsg::Started(n, Ok(new_group(&["ada"]))));
        assert!(app.toast.is_none());
        let channel = ChannelId::new("new-group");
        let chat = app.chat.as_ref().unwrap();
        assert!(chat.dm(&channel).is_some());
        assert!(chat.not_asked_line(&channel).is_some());
    }

    #[test]
    fn writing_to_somebody_who_asked_shows_the_requests() {
        let mut app = app("");
        let n = starting(&mut app);
        let asked = || crate::backend::BackendError(crate::backend::THEY_ASKED.into());
        send(&mut app, WriteMsg::Started(n, Err(asked())));
        assert!(matches!(app.dialog, Some(Dialog::DmRequests)));
        app.dialog = None;
        let _ = app.update(Msg::DmOpened(Err(asked())));
        assert!(matches!(app.dialog, Some(Dialog::DmRequests)));
    }

    #[test]
    fn a_blocked_person_is_not_written_to() {
        let mut app = app("");
        let farid = UserId::new("u-farid");
        let chat = app.chat.as_mut().unwrap();
        chat.set_block(&farid, true);
        let name = chat.account_name(&farid);
        send(&mut app, WriteMsg::Choose(farid));
        send(&mut app, WriteMsg::Submit);
        assert_eq!(
            form(&app).error,
            Some(format!("You have blocked {name}. Unblock them first."))
        );
        assert_eq!(form(&app).starting, None);
    }

    #[test]
    fn a_tenth_person_is_not_added() {
        let mut app = app("");
        for i in 0..10 {
            send(
                &mut app,
                WriteMsg::Choose(UserId::new(format!("p{i}@x.org"))),
            );
        }
        assert_eq!(form(&app).chosen.len(), 9);
        assert_eq!(form(&app).error.as_deref(), Some(crate::write::GROUP_FULL));
    }

    #[test]
    fn a_lookup_that_does_not_answer_ends() {
        let got = block(check(
            Arc::new(MockBackend::new()),
            vec![UserId::new("zed@slow.example")],
            std::time::Duration::from_millis(20),
        ));
        assert_eq!(
            got.as_deref(),
            Some("Could not reach slow.example. Check the address and try again.")
        );
    }

    #[test]
    fn suggestions_are_chosen_and_taken_back() {
        let mut app = app("fa");
        let farid = UserId::new("u-farid");
        send(&mut app, WriteMsg::Choose(farid.clone()));
        assert_eq!(
            (form(&app).query.as_str(), &form(&app).chosen[..]),
            ("", &[farid.clone()][..])
        );
        send(&mut app, WriteMsg::Remove(farid));
        assert!(form(&app).chosen.is_empty());
    }

    #[test]
    fn the_quick_search_hit_opens_the_dialog_with_the_address() {
        let mut app = app("");
        let _ = app.update(Msg::OpenDialog(Dialog::Switcher {
            query: "zed@x.org".into(),
            selected: 0,
        }));
        let _ = app.update(Msg::DialogSubmit);
        assert_eq!(form(&app).query, "zed@x.org");
    }

    #[test]
    fn esc_closes_the_dialog() {
        let mut app = app("");
        let _ = app.update(Msg::Escape);
        assert!(app.dialog.is_none());
    }

    #[test]
    fn the_lookup_tells_missing_and_unreachable_apart() {
        let backend = MockBackend::new();
        let look = |a: &str| block(backend.lookup_account(UserId::new(a))).unwrap();
        assert_eq!(look("farid@harmony.example"), Lookup::Found);
        assert_eq!(look("zed@harmony.example"), Lookup::Missing);
        assert_eq!(look("zed@down.example"), Lookup::Unreachable);
    }

    #[test]
    fn a_new_group_keeps_its_name_and_waits_for_the_others() {
        let backend = MockBackend::new();
        let ids = vec![UserId::new("u-farid"), UserId::new("u-ada")];
        let dm = block(backend.open_group_dm(ids.clone(), Some("Trip".into()), None)).unwrap();
        assert_eq!(dm.dm.name.as_deref(), Some("Trip"));
        assert!(dm.dm.group);
        assert_eq!(dm.dm.pending, ids);
    }
}
