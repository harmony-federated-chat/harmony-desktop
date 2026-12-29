// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The menu on a user, drawn at the pointer, and the confirmation of its mod actions.

use iced::widget::{button, column, container, mouse_area, opaque, text};
use iced::{Element, Length, Padding, Point};

use crate::app::{App, Form, Msg};
use crate::backend::UserId;
use crate::state::{Chat, Nav};
use crate::theme::{self};
use crate::usermenu::{Item, Target, UserMenuMsg, items};

use crate::view::dialog::{dialog_buttons, dialog_err, dialog_input};
use crate::view::{BOLD, El, SERIF, modal, muted};

const WIDTH: f32 = 190.0;
const ROW: f32 = 30.0;

fn label(item: Item) -> String {
    match item {
        Item::Profile => "Profile".into(),
        Item::Message => "Message".into(),
        Item::Mention => "Mention".into(),
        Item::Block => "Block".into(),
        Item::Unblock => "Unblock".into(),
        Item::ReportServer => "Report this server".into(),
        Item::Roles => "Roles...".into(),
        Item::Timeout(secs) => format!(
            "Time out {}",
            crate::usermenu::TIMEOUTS
                .iter()
                .find(|(s, _)| *s == secs)
                .map_or("", |(_, l)| l)
        ),
        Item::Kick => "Kick".into(),
        Item::Ban => "Ban".into(),
    }
}

/// The menu on `user`, with its top left corner near `at` (moved so it stays in the window).
pub fn menu<'a>(chat: &'a Chat, nav: &Nav, user: &UserId, at: Point) -> El<'a> {
    let lines = items(&chat.menu_subject_in(nav, user));
    let mut col = column![
        text(chat.user_name_in(nav, user))
            .size(12)
            .font(BOLD)
            .color(theme::t().text_faint)
    ]
    .spacing(2)
    .padding(6);
    for item in &lines {
        let danger = matches!(item, Item::Kick | Item::Ban);
        let t = text(label(*item)).size(13);
        let t = if danger {
            t.color(theme::t().danger)
        } else {
            t
        };
        col = col.push(
            button(t)
                .width(Length::Fill)
                .padding([5, 10])
                .on_press(Msg::UserMenu(UserMenuMsg::Pick(user.clone(), *item)))
                .style(theme::flat(false, 6.0)),
        );
    }
    let window = crate::pointer::window();
    #[allow(clippy::cast_precision_loss)]
    let height = (lines.len() + 1) as f32 * ROW + 16.0;
    let left = at.x.min(window.width - WIDTH - 8.0).max(8.0);
    let top = at.y.min(window.height - height - 8.0).max(8.0);
    let card = container(col).width(WIDTH).style(theme::card);
    opaque(
        mouse_area(
            container(opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    left,
                    top,
                    ..Padding::ZERO
                }),
        )
        .on_press(Msg::CloseDialog)
        .on_right_press(Msg::CloseDialog),
    )
}

/// "Kick Ada?" with an optional reason.
pub fn confirm<'a>(app: &'a App, what: &'a Target, f: &'a Form) -> El<'a> {
    let accent = theme::accent(app.accent);
    let (title, button_label) = what.words();
    let mut col = column![text(title).size(20).font(SERIF), muted(what.body())].spacing(14);
    if matches!(what, Target::Member { .. }) {
        col = col.push(dialog_input(accent)("Reason (optional)", &f.a, 0, true));
    }
    if let Some(e) = dialog_err(f) {
        col = col.push(Element::from(e));
    }
    modal(
        col.push(dialog_buttons(accent)(button_label, f.busy))
            .into(),
    )
}
