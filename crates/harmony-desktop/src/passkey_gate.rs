// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Nobody is without a passkey: an account that has none cannot sign in again, so where its
//! server requires one it is asked to add one before anything else (the web's
//! `passkey-gate.ts`). The dialog is in here too.

use std::time::Duration;

use harmony_client::login::LoginError;
use iced::widget::{button, column, operation, text};
use iced::{Length, Subscription, Task, window};

use crate::add_device::AddMsg;
use crate::app::{App, Dialog, DropMsg, Msg, Res, Screen};
use crate::backend::Approval;
use crate::theme;
use crate::view::{El, modal, muted};

/// How often it is asked again once the browser page was opened.
const AGAIN: Duration = Duration::from_secs(5);
/// How often otherwise: one may be added elsewhere, or the first lookup may have failed.
const AGAIN_SLOWLY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub enum PasskeyMsg {
    /// Whether one is needed, for the sign-in with this number.
    Answered(u64, Res<bool>),
    /// The button: opens the identity provider in the browser, to add a passkey.
    Add,
    /// Whether the browser opened, or what to do instead, for the sign-in with this number.
    Opened(u64, Res<Option<&'static str>>),
    /// The window got the focus, or it is time again.
    Look,
}

#[derive(Debug, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct PasskeyGate {
    /// The account has no passkey and the server requires one.
    pub missing: bool,
    /// The browser page was opened.
    pub waiting: bool,
    /// The browser did not open.
    pub no_browser: bool,
    /// What to do instead, when the server refused a link and no page would help.
    pub refused: Option<&'static str>,
    /// Whether this device is approved is known: nothing is asked before.
    pub approval_known: bool,
    /// The first lookup was started.
    pub asked: bool,
    /// A lookup answered or failed: the backup reminder waits for that.
    pub looked: bool,
    /// The server has said whether one is needed.
    told: bool,
    asking: bool,
}

impl PasskeyGate {
    /// A failed lookup shows nothing, and closes nothing.
    pub fn answered(&mut self, needs: &Res<bool>) {
        self.asking = false;
        self.looked = true;
        if let Ok(needs) = *needs {
            self.told = true;
            self.missing = needs;
            self.waiting &= needs;
            self.no_browser &= needs;
            self.refused = self.refused.filter(|_| needs);
        }
    }

    pub fn add(&mut self) {
        self.waiting = true;
        self.no_browser = false;
        self.refused = None;
    }

    /// Whether it is worth looking again: the dialog shows, or nothing was heard yet.
    fn unsettled(&self) -> bool {
        self.approval_known && (self.missing || !self.told)
    }

    /// Whether to look again now; the look counts as started then.
    pub fn ask_again(&mut self) -> bool {
        let ask = self.unsettled() && !self.asking;
        self.asking |= ask;
        ask
    }
}

/// An administrator gets no link, only the ordinary page: enough while they are signed in there.
const FOR_ADMIN: &str = "If the page asks you to sign in, get a sign-in link from another \
    administrator, or on the server (see the README).";
const TOO_MANY: &str = "Wait a minute and try again.";

/// What the button does, out of the server's answer to the request for a one-time link.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PasskeyPage {
    /// The one-time link.
    Once(String),
    /// No page would help: what to do instead.
    Refused(&'static str),
    /// The identity provider's ordinary page, and what to do if that is not enough.
    Ordinary(Option<&'static str>),
}

pub(crate) fn passkey_page(answer: Result<String, LoginError>) -> PasskeyPage {
    match answer {
        Ok(link) if link.starts_with("https://") || link.starts_with("http://") => {
            PasskeyPage::Once(link)
        }
        Err(LoginError::Server {
            status: 403, code, ..
        }) if code == "forbidden" => PasskeyPage::Ordinary(Some(FOR_ADMIN)),
        Err(LoginError::Server { status: 429, .. }) => PasskeyPage::Refused(TOO_MANY),
        _ => PasskeyPage::Ordinary(None),
    }
}

impl App {
    /// Whether the dialog is over the app. It steps aside for a call, which must stay
    /// answerable (and then usable).
    pub(crate) fn passkey_gate_open(&self) -> bool {
        self.passkey.missing
            && matches!(self.screen, Screen::Main)
            && self.approval.state != Approval::Waiting
            && self.voice.snap.rings.is_empty()
            && self.voice.snap.channel.is_none()
    }

    fn check_passkey(&self) -> Task<Msg> {
        let n = self.sign_ins;
        self.call(
            |b| Box::pin(async move { b.needs_passkey().await }),
            move |r| Msg::Passkey(PasskeyMsg::Answered(n, r)),
        )
    }

    /// After every message: the first lookup once the device is known to be approved, and while
    /// the dialog shows nothing else keeps the keyboard.
    pub(crate) fn passkey_step(&mut self) -> Task<Msg> {
        let first = if !self.passkey.asked
            && matches!(self.screen, Screen::Main)
            && self.approval.state != Approval::Waiting
            && self.passkey.ask_again()
        {
            self.passkey.asked = true;
            self.check_passkey()
        } else {
            Task::none()
        };
        if self.passkey_gate_open() {
            Task::batch([first, operation::focus("no-field")])
        } else {
            first
        }
    }

    pub(crate) fn update_passkey(&mut self, msg: PasskeyMsg) -> Task<Msg> {
        match msg {
            PasskeyMsg::Answered(n, needs) if n == self.sign_ins => {
                self.passkey.answered(&needs);
                // The offer after signing in with a code says the same.
                if self.passkey.missing && matches!(self.dialog, Some(Dialog::PasskeyOffer)) {
                    self.dialog = None;
                }
            }
            PasskeyMsg::Add => {
                self.passkey.add();
                let n = self.sign_ins;
                return self.call(
                    |b| Box::pin(async move { b.add_passkey().await }),
                    move |r| Msg::Passkey(PasskeyMsg::Opened(n, r)),
                );
            }
            PasskeyMsg::Opened(n, Err(_)) if n == self.sign_ins => {
                self.passkey.no_browser = true;
                if let Some(link) = self.backend.passkeys_link() {
                    return iced::clipboard::write(link);
                }
            }
            PasskeyMsg::Opened(n, Ok(Some(refused))) if n == self.sign_ins => {
                self.passkey.waiting = false;
                self.passkey.refused = Some(refused);
            }
            PasskeyMsg::Answered(..) | PasskeyMsg::Opened(..) => {}
            PasskeyMsg::Look => {
                let backup = if self.devices.backup.is_none() {
                    self.load_backup_info()
                } else {
                    Task::none()
                };
                if self.passkey.ask_again() {
                    return Task::batch([backup, self.check_passkey()]);
                }
                return backup;
            }
        }
        Task::none()
    }

    /// Input that would reach what is under the dialog: keys, shortcuts, and files dropped on
    /// the window or pasted. A dialog under it stays as it is.
    pub(crate) fn under_passkey_gate(&self, msg: &Msg) -> bool {
        self.passkey_gate_open()
            && matches!(
                msg,
                Msg::Escape
                    | Msg::CloseDialog
                    | Msg::DialogPressedOutside
                    | Msg::OpenDialog(..)
                    | Msg::NavBack
                    | Msg::NavForward
                    | Msg::SwitcherMove(..)
                    | Msg::AddDevice(AddMsg::Move)
                    | Msg::Composer(..)
                    | Msg::TypedOutside(..)
                    | Msg::Submit
                    | Msg::EditLast
                    | Msg::FileDropped(..)
                    | Msg::Paste(..)
                    | Msg::Drop(DropMsg::Over(..) | DropMsg::At(..) | DropMsg::Let(..))
            )
    }

    /// Looks again at a focus and now and then, while there is something to find out.
    pub(crate) fn passkey_subscription(&self) -> Subscription<Msg> {
        let main = matches!(self.screen, Screen::Main);
        let backup = self.passkey.approval_known && self.devices.backup.is_none();
        if !main || !(self.passkey.unsettled() || backup) {
            return Subscription::none();
        }
        let every = if self.passkey.missing && self.passkey.waiting {
            AGAIN
        } else {
            AGAIN_SLOWLY
        };
        Subscription::batch([
            iced::time::every(every).map(|_| Msg::Passkey(PasskeyMsg::Look)),
            iced::event::listen_with(|event, _, _| {
                matches!(event, iced::Event::Window(window::Event::Focused))
                    .then_some(Msg::Passkey(PasskeyMsg::Look))
            }),
        ])
    }
}

/// The dialog: no way to close it, and one button (Enter presses it).
pub(crate) fn view(app: &App) -> El<'_> {
    let name = app.chat.as_ref().map_or("", |c| {
        let handle = c.me.handle.trim_start_matches('@');
        handle.split('@').next().unwrap_or(handle)
    });
    let mut col = column![
        text(format!("Add a passkey for @{name}"))
            .size(20)
            .font(crate::fonts::SERIF),
        muted("Without one you can't sign in again."),
    ]
    .spacing(12);
    if let Some(refused) = app.passkey.refused {
        col = col.push(muted(refused));
    } else if app.passkey.no_browser {
        col = col.push(muted(match app.backend.passkeys_link() {
            Some(link) => {
                format!("Your browser did not open. The address is copied:\n{link}")
            }
            None => "Your browser did not open.".to_owned(),
        }));
    } else if app.passkey.waiting {
        col = col.push(muted("Waiting for your passkey..."));
    }
    modal(
        col.push(
            button(text("Add a passkey").width(Length::Fill).center())
                .width(Length::Fill)
                .padding([8, 14])
                .on_press(Msg::Passkey(PasskeyMsg::Add))
                .style(theme::primary(theme::accent(app.accent))),
        )
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::BackendError;

    fn failed() -> Result<bool, BackendError> {
        Err(BackendError("offline".into()))
    }

    fn gate() -> PasskeyGate {
        PasskeyGate {
            approval_known: true,
            ..PasskeyGate::default()
        }
    }

    fn refused(status: u16, code: &str) -> Result<String, LoginError> {
        Err(LoginError::Server {
            status,
            code: code.to_owned(),
            detail: String::new(),
        })
    }

    #[test]
    fn only_a_web_address_from_the_server_is_opened() {
        let link = "https://id.example/lc/once".to_owned();
        assert_eq!(passkey_page(Ok(link.clone())), PasskeyPage::Once(link));
        for other in ["file:///etc/passwd", "javascript:alert(1)", ""] {
            let page = passkey_page(Ok(other.to_owned()));
            assert_eq!(page, PasskeyPage::Ordinary(None), "{other}");
        }
    }

    #[test]
    fn an_administrator_and_too_many_presses_are_told_what_to_do() {
        assert_eq!(
            passkey_page(refused(403, "forbidden")),
            PasskeyPage::Ordinary(Some(FOR_ADMIN))
        );
        assert_eq!(
            passkey_page(refused(429, "rate_limited")),
            PasskeyPage::Refused(TOO_MANY)
        );
        // An old server, one that gives no links, something else in front of it, no network.
        for answer in [
            refused(404, "not_found"),
            refused(500, "not_configured"),
            refused(403, ""),
            Err(LoginError::Http("offline".into())),
        ] {
            assert_eq!(passkey_page(answer), PasskeyPage::Ordinary(None));
        }
    }

    #[test]
    fn a_failed_lookup_or_no_need_shows_nothing() {
        for answer in [Ok(false), failed()] {
            let mut gate = gate();
            gate.answered(&answer);
            assert!(!gate.missing);
        }
    }

    #[test]
    fn it_closes_once_there_is_one_also_added_elsewhere() {
        let mut gate = gate();
        gate.answered(&Ok(true));
        assert!(gate.missing);
        assert!(gate.ask_again(), "without the button too");
        assert!(!gate.ask_again(), "one look at a time");
        gate.answered(&failed());
        assert!(gate.missing);
        assert!(gate.ask_again());
        gate.answered(&Ok(false));
        assert!(!gate.missing && !gate.waiting);
        assert!(!gate.ask_again(), "no more once it is done");
    }

    #[test]
    fn a_failed_first_lookup_is_tried_again() {
        let mut gate = gate();
        gate.answered(&failed());
        assert!(gate.looked, "the backup bar need not wait any longer");
        assert!(gate.ask_again());
        gate.answered(&Ok(false));
        assert!(!gate.ask_again());
    }

    #[test]
    fn nothing_is_asked_before_the_device_is_known_to_be_approved() {
        assert!(!PasskeyGate::default().ask_again());
    }
}
