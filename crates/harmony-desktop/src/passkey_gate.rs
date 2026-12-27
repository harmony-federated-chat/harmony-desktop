// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Nobody is without a passkey: an account that has none cannot sign in again, so where its
//! server requires one it is asked to add one before anything else (the web's
//! `passkey-gate.ts`). The dialog is in here too.

use std::time::Duration;

use iced::widget::{button, column, text};
use iced::{Length, Subscription, Task, window};

use crate::app::{App, Dialog, Msg, Res, Screen};
use crate::backend::Approval;
use crate::devices::DevicesMsg;
use crate::theme;
use crate::view::{El, modal, muted};

/// How often it is asked again while the browser page is open.
const AGAIN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub enum PasskeyMsg {
    /// Whether one is needed, for the sign-in with this number.
    Answered(u64, Res<bool>),
    /// The button: opens the passkeys page in the browser.
    Add,
    /// The window got the focus, or it is time again.
    Look,
}

#[derive(Debug, Default)]
pub struct PasskeyGate {
    /// The account has no passkey and the server requires one.
    pub missing: bool,
    /// The browser page was opened: it is asked again until there is one.
    pub waiting: bool,
    asking: bool,
}

impl PasskeyGate {
    /// A failed lookup shows nothing, and closes nothing.
    pub fn answered(&mut self, needs: &Res<bool>) {
        self.asking = false;
        match needs {
            Ok(true) => self.missing = true,
            Ok(false) => *self = Self::default(),
            Err(_) => {}
        }
    }

    pub fn add(&mut self) {
        self.waiting = true;
    }

    /// Whether to look again now; the look counts as started then.
    pub fn ask_again(&mut self) -> bool {
        let ask = self.missing && self.waiting && !self.asking;
        self.asking |= ask;
        ask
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

    pub(crate) fn check_passkey(&self) -> Task<Msg> {
        let n = self.sign_ins;
        self.call(
            |b| Box::pin(async move { b.needs_passkey().await }),
            move |r| Msg::Passkey(PasskeyMsg::Answered(n, r)),
        )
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
            PasskeyMsg::Answered(..) => {}
            PasskeyMsg::Add => {
                self.passkey.add();
                return self.call(
                    |b| Box::pin(async move { b.manage_passkeys().await }),
                    Msg::Ignored,
                );
            }
            PasskeyMsg::Look => {
                if self.passkey.ask_again() {
                    return self.check_passkey();
                }
            }
        }
        Task::none()
    }

    /// Keys and shortcuts that would act on what is under the dialog. Escape still closes the
    /// sign-out question, which is over it.
    pub(crate) fn under_passkey_gate(&self, msg: &Msg) -> bool {
        self.passkey_gate_open()
            && match msg {
                Msg::Escape => self.dialog.is_none(),
                Msg::OpenDialog(Dialog::Switcher { .. }) | Msg::NavBack | Msg::NavForward => true,
                _ => false,
            }
    }

    /// Looks again at a focus and every few seconds, only while the browser page is waited for.
    pub(crate) fn passkey_subscription(&self) -> Subscription<Msg> {
        if !(self.passkey.missing && self.passkey.waiting) {
            return Subscription::none();
        }
        Subscription::batch([
            iced::time::every(AGAIN).map(|_| Msg::Passkey(PasskeyMsg::Look)),
            iced::event::listen_with(|event, _, _| {
                matches!(event, iced::Event::Window(window::Event::Focused))
                    .then_some(Msg::Passkey(PasskeyMsg::Look))
            }),
        ])
    }
}

/// The dialog: no way to close it, one button, and the way out.
pub(crate) fn view(app: &App) -> El<'_> {
    let wide = |label| {
        button(text(label).width(Length::Fill).center())
            .width(Length::Fill)
            .padding([8, 14])
    };
    let mut col = column![
        text("Add a passkey").size(20).font(crate::fonts::SERIF),
        muted("Without one you can't sign in again."),
    ]
    .spacing(12);
    if app.passkey.waiting {
        col = col.push(muted("Waiting for your passkey..."));
    }
    let out = if app.devices.checking {
        wide("Checking...")
    } else {
        wide("Sign out").on_press(Msg::Devices(DevicesMsg::SignOutHere))
    };
    modal(
        col.push(
            wide("Add a passkey")
                .on_press(Msg::Passkey(PasskeyMsg::Add))
                .style(theme::primary(theme::accent(app.accent))),
        )
        .push(out.style(theme::secondary))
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

    #[test]
    fn a_failed_lookup_or_no_need_shows_nothing() {
        for answer in [Ok(false), failed()] {
            let mut gate = PasskeyGate::default();
            gate.answered(&answer);
            assert!(!gate.missing);
        }
    }

    #[test]
    fn it_asks_again_only_after_the_button_and_closes_once_there_is_one() {
        let mut gate = PasskeyGate::default();
        gate.answered(&Ok(true));
        assert!(gate.missing);
        assert!(!gate.ask_again(), "no polling before the button");
        gate.add();
        assert!(gate.ask_again());
        assert!(!gate.ask_again(), "one look at a time");
        gate.answered(&failed());
        assert!(gate.missing && gate.waiting);
        assert!(gate.ask_again());
        gate.answered(&Ok(false));
        assert!(!gate.missing && !gate.waiting);
        assert!(!gate.ask_again(), "no polling once it is done");
    }
}
