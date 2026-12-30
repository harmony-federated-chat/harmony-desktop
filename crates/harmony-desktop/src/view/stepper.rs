// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! One step of a stepper (web `Steps.svelte`): where it is, a short heading and what the step
//! needs, centred.

use iced::widget::{Column, button, container, row, stack, text};
use iced::{Alignment, Length};

use crate::app::Msg;
use crate::icons;
use crate::theme;
use crate::view::{El, SEMI};

pub(crate) fn step<'a>(
    number: u8,
    of: u8,
    heading: impl text::IntoFragment<'a>,
    back: Option<Msg>,
    body: Vec<El<'a>>,
) -> El<'a> {
    let t = theme::t();
    let count = container(
        text(format!("Step {number} of {of}"))
            .size(12)
            .color(t.text_muted),
    )
    .center_x(Length::Fill)
    .center_y(26);
    let top: El<'a> = match back {
        Some(back) => stack![
            count,
            button(
                row![
                    icons::icon(icons::LEFT, 14.0, t.text_muted),
                    text("Back").size(13)
                ]
                .spacing(2)
                .align_y(Alignment::Center)
            )
            .padding([4, 6])
            .on_press(back)
            .style(theme::flat(false, 6.0)),
        ]
        .into(),
        None => count.into(),
    };
    Column::with_children(
        [
            top,
            text(heading)
                .size(16)
                .font(SEMI)
                .width(Length::Fill)
                .center()
                .into(),
        ]
        .into_iter()
        .chain(body),
    )
    .spacing(12)
    .width(Length::Fill)
    .align_x(Alignment::Center)
    .into()
}
