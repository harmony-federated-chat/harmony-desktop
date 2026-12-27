// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Settings → Bots, Settings → Approve a sign-in, and the sign-in screen's "Show a code
//! to approve on my other device": the state, its messages and what they do. The widgets are in
//! [`crate::view_automation`].
//!
//! A bot's key is shown once, right after it is made, and is dropped from the state as soon as
//! the person hides it. Making and deleting bots and approving a sign-in are sensitive
//! actions: the server asks for the sign-in confirmation of core §6.6 in the browser.

use iced::{Task, widget::image::Handle};

use crate::app::{App, Msg, Screen};
use crate::backend::{
    BackendError, BotCreated, BotInfo, KeyCreated, SignInCode, SignInRequest, User,
};

type Res<T> = Result<T, BackendError>;

/// Said next to every approval: the code is what stands between a stranger and the account.
pub const APPROVE_WARNING: &str = "Only approve a code you see on a device you are holding. \
    Approving gives that device full access to your account: your messages, your communities \
    and your contacts.";

/// A secret shown once.
#[derive(Clone)]
pub struct ShownSecret {
    /// What it is, for example "Key of Robot".
    pub title: String,
    pub secret: String,
}

impl std::fmt::Debug for ShownSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShownSecret")
            .field("title", &self.title)
            .finish_non_exhaustive()
    }
}

/// Settings → Bots.
#[derive(Default)]
pub struct BotsState {
    pub bots: Option<Vec<BotInfo>>,
    /// The fields of the new bot: username, display name.
    pub new_bot: (String, String),
    pub shown: Option<ShownSecret>,
    /// A destructive button that was clicked once.
    pub armed: Option<String>,
    pub busy: bool,
    pub notice: Option<String>,
}

/// Settings → Approve a sign-in.
#[derive(Default)]
pub struct ApproveState {
    /// The code as typed.
    pub code: String,
    /// What the code is for, once looked up.
    pub request: Option<SignInRequest>,
    pub busy: bool,
    pub notice: Option<String>,
    /// The device was given its session.
    pub done: bool,
}

/// The sign-in screen's other-device sign-in in progress.
pub struct DeviceSignIn {
    pub number: u64,
    pub code: Option<SignInCode>,
    pub qr: Option<Handle>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct AutomationState {
    pub bots: BotsState,
    pub approve: ApproveState,
    pub device: Option<DeviceSignIn>,
    /// How many of them there were.
    pub device_count: u64,
}

#[derive(Debug, Clone)]
pub enum AutomationMsg {
    // bots
    BotsLoaded(Res<Vec<BotInfo>>),
    NewBotInput(usize, String),
    CreateBot,
    BotCreated(Res<BotCreated>),
    HideSecret,
    Arm(String),
    DeleteBot(String),
    AddKey(String),
    KeyAdded(String, Res<KeyCreated>),
    DeleteKey(String, String),
    /// A change is done: show the list again.
    Changed(Res<()>),
    // approve a sign-in
    CodeInput(String),
    Lookup,
    Looked(Res<SignInRequest>),
    Approve,
    Deny,
    Answered(bool, Res<()>),
    // show a code to approve on the other device
    DeviceStart,
    /// The answers to the sign-in with this number: one that was cancelled is over.
    DeviceCode(u64, Res<SignInCode>),
    /// Boxed: a user with its status is large.
    DeviceDone(u64, Res<Box<User>>),
    DeviceCancel,
}

impl From<AutomationMsg> for Msg {
    fn from(m: AutomationMsg) -> Self {
        Self::Automation(m)
    }
}

/// The username rules of the server, checked early to save a round trip: letters, digits and
/// `. _ % + -`.
pub fn valid_username(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 160
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-'))
}

impl App {
    /// Loads the bots when their tab opens.
    pub(crate) fn load_bots(&self) -> Task<Msg> {
        self.call(
            |b| Box::pin(async move { b.bots().await }),
            |r| AutomationMsg::BotsLoaded(r).into(),
        )
    }

    pub(crate) fn update_automation(&mut self, msg: AutomationMsg) -> Task<Msg> {
        use AutomationMsg as M;
        match msg {
            M::BotsLoaded(Ok(bots)) => self.automation.bots.bots = Some(bots),
            M::BotsLoaded(Err(e)) => {
                self.automation.bots.notice = Some(format!("Could not load your bots: {e}"));
            }
            M::NewBotInput(field, text) => {
                let new = &mut self.automation.bots.new_bot;
                if field == 0 {
                    new.0 = text;
                } else {
                    new.1 = text;
                }
            }
            M::CreateBot => {
                let b = &mut self.automation.bots;
                let username = b.new_bot.0.trim().to_lowercase();
                if !valid_username(&username) {
                    b.notice =
                        Some("Pick a username with letters, digits and . _ % + - only.".to_owned());
                    return Task::none();
                }
                let name = b.new_bot.1.trim().to_owned();
                b.busy = true;
                b.notice = None;
                return self.call(
                    move |bk| Box::pin(async move { bk.create_bot(username, name).await }),
                    |r| M::BotCreated(r).into(),
                );
            }
            M::BotCreated(Ok(created)) => {
                let b = &mut self.automation.bots;
                b.busy = false;
                b.new_bot = (String::new(), String::new());
                b.shown = Some(ShownSecret {
                    title: format!("Key of {}", created.bot.name),
                    secret: created.secret,
                });
                return self.load_bots();
            }
            M::KeyAdded(name, Ok(created)) => {
                let b = &mut self.automation.bots;
                b.busy = false;
                b.shown = Some(ShownSecret {
                    title: format!("New key of {name}"),
                    secret: created.secret,
                });
                return self.load_bots();
            }
            M::BotCreated(Err(e)) | M::KeyAdded(_, Err(e)) | M::Changed(Err(e)) => {
                let b = &mut self.automation.bots;
                b.busy = false;
                b.notice = Some(e.0);
            }
            M::HideSecret => self.automation.bots.shown = None,
            M::Arm(key) => self.automation.bots.armed = Some(key),
            M::DeleteBot(id) => {
                let b = &mut self.automation.bots;
                b.armed = None;
                b.busy = true;
                b.notice = None;
                return self.call(
                    move |bk| Box::pin(async move { bk.delete_bot(id).await }),
                    |r| M::Changed(r).into(),
                );
            }
            M::AddKey(id) => {
                let b = &mut self.automation.bots;
                b.busy = true;
                b.notice = None;
                let name = b
                    .bots
                    .as_ref()
                    .and_then(|l| l.iter().find(|x| x.id == id))
                    .map_or_else(String::new, |x| x.name.clone());
                let label = format!("Key {}", chrono_free_counter(b.bots.as_deref(), &id));
                return self.call(
                    move |bk| Box::pin(async move { bk.add_bot_key(id, label).await }),
                    move |r| M::KeyAdded(name.clone(), r).into(),
                );
            }
            M::DeleteKey(id, key) => {
                let b = &mut self.automation.bots;
                b.armed = None;
                b.busy = true;
                b.notice = None;
                return self.call(
                    move |bk| Box::pin(async move { bk.delete_bot_key(id, key).await }),
                    |r| M::Changed(r).into(),
                );
            }
            M::Changed(Ok(())) => {
                self.automation.bots.busy = false;
                return self.load_bots();
            }
            // approve a sign-in
            M::CodeInput(text) => {
                let a = &mut self.automation.approve;
                a.code = text;
                a.request = None;
                a.notice = None;
                a.done = false;
            }
            M::Lookup => {
                let a = &mut self.automation.approve;
                let Some(code) = harmony_core::device_auth::normalize_user_code(&a.code) else {
                    a.notice = Some(
                        "That is not a sign-in code. It has eight letters and digits, like BCDF-GHJK."
                            .to_owned(),
                    );
                    return Task::none();
                };
                a.code.clone_from(&code);
                a.busy = true;
                a.notice = None;
                return self.call(
                    move |b| Box::pin(async move { b.preview_sign_in(code).await }),
                    |r| M::Looked(r).into(),
                );
            }
            M::Looked(Ok(request)) => {
                let a = &mut self.automation.approve;
                a.busy = false;
                a.request = Some(request);
            }
            M::Approve | M::Deny => {
                let approve = matches!(msg, M::Approve);
                let a = &mut self.automation.approve;
                // Only a code that was looked up can be approved: the person has seen what it is.
                if a.request.is_none() {
                    return Task::none();
                }
                let code = a.code.clone();
                a.busy = true;
                a.notice = None;
                return self.call(
                    move |b| {
                        Box::pin(async move {
                            if approve {
                                b.approve_sign_in(code).await
                            } else {
                                b.deny_sign_in(code).await
                            }
                        })
                    },
                    move |r| M::Answered(approve, r).into(),
                );
            }
            M::Answered(approved, Ok(())) => {
                let a = &mut self.automation.approve;
                a.busy = false;
                a.request = None;
                a.code.clear();
                a.done = approved;
                a.notice = Some(if approved {
                    "Approved. The other device is signing in.".to_owned()
                } else {
                    "Refused. The other device will not be signed in.".to_owned()
                });
            }
            M::Looked(Err(e)) | M::Answered(_, Err(e)) => {
                let a = &mut self.automation.approve;
                a.busy = false;
                a.notice = Some(e.0);
            }
            // show a code to approve on the other device
            M::DeviceStart => {
                let server = match &mut self.screen {
                    Screen::Login(l) => {
                        if l.server.trim().is_empty() {
                            l.error = Some(crate::real::NO_SERVER.to_owned());
                            return Task::none();
                        }
                        l.error = None;
                        l.resume.retry = None;
                        Some(l.server.trim().to_owned()).filter(|s| !s.is_empty())
                    }
                    _ => None,
                };
                self.automation.device_count += 1;
                let number = self.automation.device_count;
                self.automation.device = Some(DeviceSignIn {
                    number,
                    code: None,
                    qr: None,
                    error: None,
                });
                return self.call(
                    move |b| Box::pin(async move { b.start_device_sign_in(server).await }),
                    move |r| M::DeviceCode(number, r).into(),
                );
            }
            M::DeviceCode(n, _) | M::DeviceDone(n, _)
                if self
                    .automation
                    .device
                    .as_ref()
                    .is_none_or(|d| d.number != n) => {}
            M::DeviceCode(number, Ok(code)) => {
                let Some(d) = &mut self.automation.device else {
                    return Task::none();
                };
                d.qr = crate::qr::image(&code.url);
                d.code = Some(code);
                return self.call(
                    |b| Box::pin(async move { b.finish_device_sign_in().await }),
                    move |r: Res<User>| M::DeviceDone(number, r.map(Box::new)).into(),
                );
            }
            M::DeviceCode(_, Err(e)) => {
                if let Some(d) = &mut self.automation.device {
                    d.error = Some(e.0);
                }
            }
            M::DeviceDone(_, Err(e)) => {
                self.backend.sign_in_done();
                if let Some(d) = &mut self.automation.device {
                    d.error = Some(e.0);
                }
            }
            M::DeviceDone(_, Ok(me)) => {
                self.backend.sign_in_done();
                self.automation.device = None;
                return self.update(Msg::LoggedIn(Ok(*me)));
            }
            M::DeviceCancel => {
                self.automation.device = None;
                self.backend.cancel_device_sign_in();
                // Also after the approval, while the account is loaded.
                self.backend.cancel_sign_in();
            }
        }
        Task::none()
    }
}

/// A label for the next key of bot `id`: "2" for a bot with one key.
fn chrono_free_counter(bots: Option<&[BotInfo]>, id: &str) -> usize {
    bots.and_then(|l| l.iter().find(|b| b.id == id))
        .map_or(1, |b| b.keys.len() + 1)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::app::SettingsTab;
    use crate::backend::{BotKeyInfo, LoginStatus};
    use crate::mock::MockBackend;

    fn app() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedOut)));
        let _ = app.update(Msg::ServerInput("chat.example.org".into()));
        app
    }

    fn bot(id: &str, keys: usize) -> BotInfo {
        BotInfo {
            id: id.into(),
            username: "robot".into(),
            fid: "robot@chat.example.org".into(),
            name: "Robot".into(),
            keys: (0..keys)
                .map(|i| BotKeyInfo {
                    id: format!("k{i}"),
                    name: "default".into(),
                    hint: "wxyz".into(),
                })
                .collect(),
        }
    }

    fn send(app: &mut App, msg: AutomationMsg) {
        let _ = app.update(Msg::Automation(msg));
    }

    #[test]
    fn usernames_follow_the_servers_rules() {
        assert!(valid_username("robot.1"));
        assert!(valid_username("a-b_c+d%e"));
        assert!(!valid_username(""));
        assert!(!valid_username("two words"));
        assert!(!valid_username("ümlaut"));
        assert!(!valid_username(&"a".repeat(161)));
    }

    #[test]
    fn a_bad_username_is_refused_before_asking_the_server() {
        let mut app = app();
        send(&mut app, AutomationMsg::NewBotInput(0, "Not valid!".into()));
        send(&mut app, AutomationMsg::CreateBot);
        let b = &app.automation.bots;
        assert!(!b.busy);
        assert!(b.notice.as_deref().unwrap().contains("username"));
    }

    #[test]
    fn a_new_key_is_shown_once_and_forgotten_when_hidden() {
        let mut app = app();
        send(&mut app, AutomationMsg::NewBotInput(0, "Robot".into()));
        send(&mut app, AutomationMsg::CreateBot);
        assert!(app.automation.bots.busy);
        send(
            &mut app,
            AutomationMsg::BotCreated(Ok(BotCreated {
                bot: bot("b1", 1),
                secret: "bsat_secret".into(),
            })),
        );
        let b = &app.automation.bots;
        assert!(!b.busy);
        assert_eq!(b.shown.as_ref().unwrap().secret, "bsat_secret");
        assert_eq!(b.new_bot, (String::new(), String::new()));
        send(&mut app, AutomationMsg::BotsLoaded(Ok(vec![bot("b1", 1)])));
        send(&mut app, AutomationMsg::HideSecret);
        assert!(app.automation.bots.shown.is_none());
        // Nothing in the list holds the secret.
        assert!(!format!("{:?}", app.automation.bots.bots).contains("bsat_secret"));
    }

    #[test]
    fn deleting_a_bot_asks_twice() {
        let mut app = app();
        send(&mut app, AutomationMsg::BotsLoaded(Ok(vec![bot("b1", 1)])));
        send(&mut app, AutomationMsg::Arm("bot:b1".into()));
        assert_eq!(app.automation.bots.armed.as_deref(), Some("bot:b1"));
        send(&mut app, AutomationMsg::DeleteBot("b1".into()));
        let b = &app.automation.bots;
        assert!(b.busy);
        assert!(b.armed.is_none());
        send(
            &mut app,
            AutomationMsg::Changed(Err(BackendError("no".into()))),
        );
        assert_eq!(app.automation.bots.notice.as_deref(), Some("no"));
        assert!(!app.automation.bots.busy);
    }

    #[test]
    fn a_code_is_looked_up_before_it_can_be_approved() {
        let mut app = app();
        // Approving without having seen what it is does nothing.
        send(&mut app, AutomationMsg::Approve);
        assert!(!app.automation.approve.busy);
        send(&mut app, AutomationMsg::CodeInput("not a code".into()));
        send(&mut app, AutomationMsg::Lookup);
        assert!(!app.automation.approve.busy);
        assert!(app.automation.approve.notice.is_some());
        send(&mut app, AutomationMsg::CodeInput("bcdf ghjk".into()));
        send(&mut app, AutomationMsg::Lookup);
        assert!(app.automation.approve.busy);
        assert_eq!(
            app.automation.approve.code, "BCDF-GHJK",
            "the code is normalised"
        );
        send(
            &mut app,
            AutomationMsg::Looked(Ok(SignInRequest {
                device: "Living room TV".into(),
                expires_in: 500,
            })),
        );
        assert_eq!(
            app.automation.approve.request.as_ref().unwrap().device,
            "Living room TV"
        );
        send(&mut app, AutomationMsg::Approve);
        assert!(app.automation.approve.busy);
        send(&mut app, AutomationMsg::Answered(true, Ok(())));
        let a = &app.automation.approve;
        assert!(a.done && a.request.is_none() && a.code.is_empty() && !a.busy);
        // Typing again starts over.
        send(&mut app, AutomationMsg::CodeInput("B".into()));
        assert!(!app.automation.approve.done);
    }

    #[test]
    fn the_approval_warning_says_what_approving_gives() {
        assert!(APPROVE_WARNING.contains("full access to your account"));
    }

    #[test]
    fn signing_in_with_another_device_shows_a_code_and_can_be_cancelled() {
        let mut app = app();
        send(&mut app, AutomationMsg::DeviceStart);
        assert!(app.automation.device.is_some());
        send(
            &mut app,
            AutomationMsg::DeviceCode(
                1,
                Ok(SignInCode {
                    code: "BCDF-GHJK".into(),
                    url: "https://chat.example.org/device?user_code=BCDF-GHJK".into(),
                    expires_in: 600,
                }),
            ),
        );
        let d = app.automation.device.as_ref().unwrap();
        assert_eq!(d.code.as_ref().unwrap().code, "BCDF-GHJK");
        assert!(d.qr.is_some(), "the link is shown as a QR code");
        send(&mut app, AutomationMsg::DeviceCancel);
        assert!(app.automation.device.is_none());
        // An approval that arrives after cancelling does not sign in.
        send(
            &mut app,
            AutomationMsg::DeviceDone(1, Ok(Box::new(crate::mock::seed_user()))),
        );
        assert!(matches!(app.screen, Screen::Login(_)));
    }

    #[test]
    fn a_cancelled_code_says_nothing_to_the_next_one() {
        let backend = std::sync::Arc::new(crate::mock::MockBackend::new());
        let mut app = app();
        app.backend = backend.clone();
        send(&mut app, AutomationMsg::DeviceStart);
        send(&mut app, AutomationMsg::DeviceCancel);
        assert_eq!(backend.sign_in_ends(), ["cancelled"]);
        send(&mut app, AutomationMsg::DeviceStart);
        let late = BackendError("The sign-in was cancelled.".into());
        send(&mut app, AutomationMsg::DeviceDone(1, Err(late)));
        send(
            &mut app,
            AutomationMsg::DeviceDone(1, Ok(Box::new(crate::mock::seed_user()))),
        );
        assert!(app.automation.device.as_ref().unwrap().error.is_none());
        assert!(matches!(app.screen, Screen::Login(_)));
        assert_eq!(backend.sign_in_ends(), ["cancelled"]);
        send(
            &mut app,
            AutomationMsg::DeviceDone(2, Ok(Box::new(crate::mock::seed_user()))),
        );
        assert!(matches!(app.screen, Screen::Main));
        assert_eq!(backend.sign_in_ends(), ["cancelled", "done"]);
    }

    #[test]
    fn an_approved_device_signs_in() {
        let mut app = app();
        send(&mut app, AutomationMsg::DeviceStart);
        send(
            &mut app,
            AutomationMsg::DeviceDone(1, Ok(Box::new(crate::mock::seed_user()))),
        );
        assert!(matches!(app.screen, Screen::Main));
        assert!(app.automation.device.is_none());
    }

    #[test]
    fn a_failed_device_sign_in_shows_the_reason_and_keeps_the_screen() {
        let mut app = app();
        send(&mut app, AutomationMsg::DeviceStart);
        send(
            &mut app,
            AutomationMsg::DeviceDone(1, Err(BackendError("The sign-in was denied.".into()))),
        );
        let d = app.automation.device.as_ref().unwrap();
        assert_eq!(d.error.as_deref(), Some("The sign-in was denied."));
    }

    #[test]
    fn the_new_tabs_load_their_data() {
        let mut app = app();
        let _ = app.update(Msg::OpenSettings);
        // Settings only exist for a signed-in app; the tab messages must not panic without one.
        let _ = app.update(Msg::SettingsTab(SettingsTab::Bots));
        let _ = app.update(Msg::SettingsTab(SettingsTab::Approve));
    }
}
