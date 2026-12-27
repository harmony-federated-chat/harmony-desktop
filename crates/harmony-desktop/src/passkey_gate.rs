// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Nobody is without a passkey: an account that has none cannot sign in again, so where its
//! server requires one it is asked to add one before anything else (the web's
//! `passkey-gate.ts`). The dialog is in here too.

use std::time::Duration;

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
    /// Whether the browser opened, for the sign-in with this number.
    Opened(u64, Res<()>),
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
        }
    }

    pub fn add(&mut self) {
        self.waiting = true;
        self.no_browser = false;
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

/// The one-time link to open, out of the server's answer.
pub(crate) fn one_time_page<E>(answer: Result<String, E>) -> Option<String> {
    answer
        .ok()
        .filter(|link| link.starts_with("https://") || link.starts_with("http://"))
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
    if app.passkey.no_browser {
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

    #[test]
    fn only_a_web_address_from_the_server_is_opened() {
        let link = "https://id.example/lc/once".to_owned();
        assert_eq!(one_time_page::<()>(Ok(link.clone())), Some(link));
        for other in ["file:///etc/passwd", "javascript:alert(1)", ""] {
            assert_eq!(one_time_page::<()>(Ok(other.to_owned())), None, "{other}");
        }
        assert_eq!(one_time_page(Err(())), None);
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
