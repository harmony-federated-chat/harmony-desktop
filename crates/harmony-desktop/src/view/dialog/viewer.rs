// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The image viewer and the search.

use iced::widget::{
    Column, button, center, column, container, opaque, rich_text, row, scrollable, span, text,
    text_input,
};
use iced::{Alignment, Color, Length, Padding, Point};

use crate::app::{App, Dialog, Msg};
use crate::backend::Attachment;
use crate::files::{Preview, Save};
use crate::search::MessageHit;
use crate::state::Chat;
use crate::theme::{self};
use crate::view::timeline::tip;
use crate::zoom::{Full, Look, MAX_SCALE, STEP, ViewerMsg};

use super::stage::Stage;

use super::*;

pub(super) fn dialog<'a>(app: &'a App, chat: &'a Chat, d: &'a Dialog) -> El<'a> {
    let accent = theme::accent(app.accent);
    let _input = dialog_input(accent);
    match d {
        Dialog::Image(a, look) => picture(app, a, look, accent),
        Dialog::Switcher { query, selected } => search(app, chat, query, *selected, accent),
        _ => unreachable!("routed by view::dialog::dialog"),
    }
}

/// The picture as large as fits on the dimmed window, under a slim bar (web `ImageViewer`).
fn picture<'a>(app: &'a App, a: &'a Attachment, look: &'a Look, accent: Color) -> El<'a> {
    let failed = match (app.files.preview(&a.id), &look.full) {
        (Some(Preview::Failed(e)), _) | (_, Full::Failed(e)) => Some(e),
        _ => None,
    };
    let stage: El<'a> = match (failed, &look.full) {
        (Some(e), _) => {
            center(text(format!("Could not load the picture: {e}")).color(theme::t().danger)).into()
        }
        (None, full) => {
            let stage = Stage::new(look);
            if matches!(full, Full::Ready(..)) {
                stage.into()
            } else {
                iced::widget::stack![center(muted("Loading...")), stage].into()
            }
        }
    };

    let mut bar = row![
        container(
            text(a.name.as_str())
                .font(BOLD)
                .wrapping(text::Wrapping::None)
        )
        .width(Length::Fill)
        .clip(true),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    match app.files.save(&a.id) {
        Some(Save::Saved(p)) => {
            bar = bar.push(muted("Saved").size(12)).push(
                button(text(crate::view::attachments::open_label(p)))
                    .padding([6, 14])
                    .on_press(Msg::OpenFile(p.clone()))
                    .style(theme::primary(accent)),
            );
        }
        Some(Save::Saving) => bar = bar.push(muted("Downloading...")),
        other => {
            if let Some(Save::Failed(e)) = other {
                bar = bar.push(text(e.as_str()).size(12).color(theme::t().danger));
            }
            bar = bar.push(
                button(text("Save"))
                    .padding([6, 14])
                    .on_press(Msg::SaveFile(a.clone()))
                    .style(theme::secondary),
            );
        }
    }
    let view = look.view();
    let step = |label: &'a str, factor: f32, can: bool| {
        button(text(label).size(18).center().width(20))
            .padding([2, 8])
            .on_press_maybe(can.then_some(Msg::Viewer(ViewerMsg::Zoom(factor, Point::ORIGIN))))
            .style(theme::flat(false, 8.0))
    };
    let percent = view.map_or(100.0, |v| v.scale * 100.0).round();
    bar = bar
        .push(tip(
            step("\u{2212}", 1.0 / STEP, look.zoom.is_some()),
            "Zoom out",
        ))
        .push(tip(
            button(text(format!("{percent}%")).center().width(48))
                .padding([6, 4])
                .on_press_maybe(view.map(|_| Msg::Viewer(ViewerMsg::Fit)))
                .style(theme::flat(false, 8.0)),
            "Fit to window",
        ))
        .push(tip(
            step("+", STEP, view.is_some_and(|v| v.scale < MAX_SCALE)),
            "Zoom in",
        ))
        .push(
            button(text("Close"))
                .padding([6, 14])
                .on_press(Msg::CloseDialog)
                .style(theme::flat(false, 8.0)),
        );

    opaque(
        container(column![
            container(bar)
                .padding([6, 12])
                .width(Length::Fill)
                .style(theme::card),
            stage,
        ])
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::scrim),
    )
}

/// The search: places, and under them the messages found by their text.
fn search<'a>(
    app: &'a App,
    chat: &'a Chat,
    query: &'a str,
    selected: usize,
    accent: Color,
) -> El<'a> {
    let places = chat.switcher_results(query);
    let mut list = Column::new().spacing(2);
    if query.trim().is_empty() && !chat.recent_places().is_empty() {
        list = list.push(muted("Recent"));
    }
    for (i, h) in places.iter().enumerate() {
        let entry = button(
            row![
                text(if h.write.is_some() {
                    "@"
                } else {
                    chat.nav_glyph(&h.target)
                })
                .color(theme::t().text_faint),
                text(h.label.clone()).width(Length::Fill),
                text(h.context.clone())
                    .size(12)
                    .color(theme::t().text_faint),
            ]
            .spacing(8),
        )
        .width(Length::Fill)
        .padding([7, 10])
        .on_press(match &h.write {
            Some(a) => Msg::OpenDialog(Dialog::Write(crate::write::WriteForm::new(a.clone()))),
            None => Msg::Jump(h.target.clone()),
        })
        .style(theme::flat(i == selected, 6.0));
        list = list.push(chosen(entry.into(), i == selected));
    }
    if !app.search_hits.is_empty() {
        list = list.push(muted("Messages"));
    }
    for (i, h) in app.search_hits.iter().enumerate() {
        let here = places.len() + i == selected;
        list = list.push(chosen(message_hit(h, i, here), here));
    }
    if places.is_empty() && app.search_hits.is_empty() {
        list = list.push(muted("Nothing matches."));
    }
    modal(
        column![
            text("Search").size(18).font(BOLD),
            text_input("Search messages and channels", query)
                .id("dialog-input")
                .on_input(Msg::SwitcherQuery)
                .on_submit(Msg::DialogSubmit)
                .padding(10)
                .style(theme::input(accent)),
            container(
                scrollable(container(list).padding(Padding {
                    right: 12.0,
                    ..Padding::ZERO
                }))
                .id(crate::search::LIST)
            )
            .max_height(420),
            text("Searches the messages loaded on this device.")
                .size(12)
                .color(theme::t().text_faint),
        ]
        .spacing(12)
        .into(),
    )
}

/// Names the chosen row, so that it can be kept in view.
fn chosen(entry: El<'_>, here: bool) -> El<'_> {
    if here {
        container(entry).id(crate::search::CHOSEN).into()
    } else {
        entry
    }
}

/// A message found: who, where and when, and the piece of it with the query marked.
fn message_hit(hit: &MessageHit, index: usize, here: bool) -> El<'_> {
    let mut parts: Vec<iced::widget::text::Span<'_, ()>> = vec![];
    let mut at = 0;
    for m in &hit.marks {
        parts.push(span(&hit.piece[at..m.start]));
        parts.push(
            span(&hit.piece[m.clone()])
                .font(BOLD)
                .background(theme::t().warning.scale_alpha(0.3)),
        );
        at = m.end;
    }
    parts.push(span(&hit.piece[at..]));
    let mut body = column![
        text(format!("{} · {} · {}", hit.author, hit.place, hit.when))
            .size(12)
            .color(theme::t().text_faint),
        rich_text::<(), Msg, _, _>(parts)
            .size(13)
            .wrapping(text::Wrapping::WordOrGlyph),
    ]
    .spacing(2);
    body = body.push(hit.device.map(crate::view::timeline::device_note));
    button(body)
        .width(Length::Fill)
        .padding([7, 10])
        .on_press(Msg::PickHit(index))
        .style(theme::flat(here, 6.0))
        .into()
}
