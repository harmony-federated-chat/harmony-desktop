// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! "Write to somebody" (UX 2a): the dialog's messages. The rules are in `crate::write`.

use iced::Task;
use iced::widget::operation;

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
    /// The answer of the lookup for these people: why they cannot be written to.
    Checked(Vec<UserId>, Option<String>),
}

impl From<WriteMsg> for Msg {
    fn from(msg: WriteMsg) -> Self {
        Msg::Write(msg)
    }
}

/// Why the first of these that has no account cannot be written to.
async fn check(backend: &dyn crate::backend::Backend, unknown: Vec<UserId>) -> Option<String> {
    for id in unknown {
        let found = backend
            .lookup_account(id.clone())
            .await
            .unwrap_or(crate::write::Lookup::Unreachable);
        if let Some(problem) = crate::write::lookup_problem(found, &id.0) {
            return Some(problem);
        }
    }
    None
}

impl App {
    pub(super) fn update_write(&mut self, msg: WriteMsg) -> Task<Msg> {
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
                form.error = None;
                let typed = chat.typed_target(&form.query);
                let found = chat.write_suggestions(&form.chosen, &form.query);
                match crate::write::submit(form, typed.as_ref(), &found, &chat.me.id) {
                    Step::Nothing => {}
                    Step::Choose(user) => return choose(form, user),
                    Step::Error(e) => form.error = Some(e.to_owned()),
                    Step::Start(ids) => {
                        let unknown: Vec<UserId> =
                            ids.iter().filter(|u| !chat.knows(u)).cloned().collect();
                        if unknown.is_empty() {
                            return self.write_to(ids);
                        }
                        form.checking = Some(ids.clone());
                        return self.call(
                            move |b| Box::pin(async move { Ok(check(&*b, unknown).await) }),
                            move |r| {
                                let problem = r.unwrap_or_else(|e| Some(e.0));
                                Msg::Write(WriteMsg::Checked(ids.clone(), problem))
                            },
                        );
                    }
                }
            }
            WriteMsg::Checked(ids, problem) => {
                if form.checking.as_ref() != Some(&ids) {
                    return Task::none();
                }
                form.checking = None;
                match problem {
                    Some(p) => form.error = Some(p),
                    None => return self.write_to(ids),
                }
            }
        }
        Task::none()
    }

    /// Opens the conversation with one person, or starts a group with several.
    fn write_to(&mut self, ids: Vec<UserId>) -> Task<Msg> {
        let name = match &self.dialog {
            Some(Dialog::Write(f)) => Some(f.name.trim().to_owned()).filter(|n| !n.is_empty()),
            _ => None,
        };
        let purpose = if ids.len() > 1 {
            PersonaFor::Group(ids, name)
        } else {
            PersonaFor::OpenDm(ids)
        };
        self.update(Msg::AskPersona(purpose))
    }
}

/// Puts a person on the list, and the keyboard back into the address field.
fn choose(form: &mut WriteForm, user: UserId) -> Task<Msg> {
    if !form.chosen.contains(&user) {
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
    use std::sync::Arc;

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

    #[test]
    fn an_unknown_address_is_looked_up_and_the_problem_is_shown() {
        let mut app = app("zed@x.org");
        send(&mut app, WriteMsg::Submit);
        let ids = form(&app).checking.clone().unwrap();
        send(
            &mut app,
            WriteMsg::Checked(ids, Some("There is no account zed@x.org.".into())),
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
        let ids = form(&app).checking.clone().unwrap();
        send(&mut app, WriteMsg::Query("zed@y.org".into()));
        send(&mut app, WriteMsg::Checked(ids, Some("late".into())));
        assert_eq!(form(&app).error, None);
        assert_eq!(form(&app).checking, None);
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
        assert_eq!(dm.name.as_deref(), Some("Trip"));
        assert!(dm.group);
        assert_eq!(dm.pending, ids);
    }
}
