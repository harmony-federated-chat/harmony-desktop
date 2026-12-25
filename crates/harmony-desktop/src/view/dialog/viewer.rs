// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The image viewer and the search.

use iced::widget::{
    Column, button, center, column, container, image, mouse_area, opaque, rich_text, row,
    scrollable, space, span, text, text_input,
};
use iced::{Alignment, Color, ContentFit, Length, Padding};

use crate::app::{App, Dialog, Msg};
use crate::files::{Preview, Save};
use crate::search::MessageHit;
use crate::state::Chat;
use crate::theme::{self};

use super::*;

pub(super) fn dialog<'a>(app: &'a App, chat: &'a Chat, d: &'a Dialog) -> El<'a> {
    let accent = theme::accent(app.accent);
    let _input = dialog_input(accent);
    match d {
        Dialog::Image(a) => {
            let picture: El<'a> = match app.files.preview(&a.id) {
                Some(Preview::Failed(e)) => text(format!("Could not load the picture: {e}"))
                    .color(theme::t().danger)
                    .into(),
                p => match p.and_then(Preview::full) {
                    Some(h) => image(h.clone())
                        .content_fit(ContentFit::ScaleDown)
                        .width(Length::Shrink)
                        .height(Length::Shrink)
                        .into(),
                    None => muted("Loading...").into(),
                },
            };
            let save: El<'a> = match app.files.save(&a.id) {
                Some(Save::Saved(p)) => row![
                    button(text(crate::view::attachments::open_label(p)))
                        .padding([6, 14])
                        .on_press(Msg::OpenFile(p.clone()))
                        .style(theme::primary(accent)),
                    muted(format!("Saved to {}", p.display())).size(12),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .into(),
                Some(Save::Saving) => muted("Downloading...").into(),
                other => {
                    let mut r = row![
                        button(text("Save"))
                            .padding([6, 14])
                            .on_press(Msg::SaveFile(a.clone()))
                            .style(theme::secondary)
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center);
                    if let Some(Save::Failed(e)) = other {
                        r = r.push(text(e.as_str()).size(12).color(theme::t().danger));
                    }
                    r.into()
                }
            };
            opaque(
                mouse_area(
                    container(center(opaque(
                        container(
                            column![
                                container(picture).center_x(Length::Fill).max_height(520),
                                row![
                                    text(a.name.as_str()).font(BOLD),
                                    muted(human_size(a.size)).size(12),
                                    space::horizontal(),
                                    save,
                                    button(text("Close"))
                                        .padding([6, 14])
                                        .on_press(Msg::CloseDialog)
                                        .style(theme::flat(false, 8.0)),
                                ]
                                .spacing(12)
                                .align_y(Alignment::Center),
                            ]
                            .spacing(12),
                        )
                        .padding(16)
                        .max_width(900)
                        .max_height(640)
                        .style(theme::card),
                    )))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(theme::scrim),
                )
                .on_press(Msg::CloseDialog),
            )
        }
        Dialog::Switcher { query, selected } => search(app, chat, query, *selected, accent),
        _ => unreachable!("routed by view::dialog::dialog"),
    }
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
