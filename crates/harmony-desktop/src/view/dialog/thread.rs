// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Dialogs of threads: name a thread, write a forum post.

use iced::Element;
use iced::widget::{column, text};

use crate::app::{App, Dialog};
use crate::state::Chat;
use crate::theme::{self};

use super::*;

pub(super) fn dialog<'a>(app: &'a App, _chat: &'a Chat, d: &'a Dialog) -> El<'a> {
    let accent = theme::accent(app.accent);
    let input = dialog_input(accent);
    let buttons = dialog_buttons(accent);
    match d {
        Dialog::StartThread(_, _, f) => modal(
            column![
                text("Start a thread").size(20).font(SERIF),
                muted("Replies go to the thread, not to the channel."),
                input("Thread name", &f.a, 0, true),
            ]
            .extend(dialog_err(f).map(Element::from))
            .push(buttons("Start", f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::NewPost(_, f) => modal(
            column![
                text("New post").size(20).font(SERIF),
                input("Title", &f.a, 0, true),
                input("First message", &f.b, 1, false),
            ]
            .extend(dialog_err(f).map(Element::from))
            .push(buttons("Post", f.busy))
            .spacing(14)
            .into(),
        ),
        _ => unreachable!("not a thread dialog"),
    }
}
