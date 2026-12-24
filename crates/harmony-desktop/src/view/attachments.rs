// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Images and files attached to a message.

use iced::widget::{button, column, container, image, row, svg, text};
use iced::{Alignment, Color, ContentFit, Length};

use crate::app::{App, Msg};
use crate::backend::Attachment;
use crate::files::{Preview, Save};
use crate::theme::{self};

use super::*;

/// The pictures and file chips under a message, in channels and threads alike.
pub(crate) fn message_files<'a>(
    app: &'a App,
    list: &'a [Attachment],
    accent: Color,
) -> Option<El<'a>> {
    if list.is_empty() {
        return None;
    }
    let mut items = iced::widget::Column::new().spacing(6);
    let mut chips = iced::widget::Row::new().spacing(6);
    for a in list {
        if crate::files::is_image(&a.mime) && a.is_stored() {
            items = items.push(image_attachment(app, a));
        } else {
            chips = chips.push(file_chip(app, a, accent));
        }
    }
    Some(column![items, chips.wrap()].into())
}

/// A picture in the timeline: a thumbnail that opens full size.
pub(super) fn image_attachment<'a>(app: &'a App, a: &'a Attachment) -> El<'a> {
    // Says when the picture is in view, so that its preview is decoded and kept.
    let id = a.id.clone();
    iced::widget::sensor(image_preview(app, a))
        .key(a.id.clone())
        .on_show(move |_| Msg::PreviewShown(id.clone()))
        .on_hide(Msg::PreviewHidden(a.id.clone()))
        .anticipate(600)
        .into()
}

fn image_preview<'a>(app: &'a App, a: &'a Attachment) -> El<'a> {
    match app.files.preview(&a.id) {
        Some(Preview::Ready { thumb: handle, .. }) => button(
            image(handle.clone())
                .width(Length::Shrink)
                .height(Length::Shrink)
                .content_fit(ContentFit::ScaleDown)
                .border_radius(8.0),
        )
        .padding(0)
        .on_press(Msg::ViewImage(a.clone()))
        .style(theme::flat(false, 8.0))
        .into(),
        // Given up for memory: its room stays, so that the messages do not jump.
        Some(Preview::Dropped { width, height, .. }) => button(
            svg(svg::Handle::from_memory(
                format!(
                    "<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='{height}'/>"
                )
                .into_bytes(),
            ))
            .width(Length::Shrink)
            .height(Length::Shrink)
            .content_fit(ContentFit::ScaleDown),
        )
        .padding(0)
        .on_press(Msg::ViewImage(a.clone()))
        .style(theme::flat(false, 8.0))
        .into(),
        Some(Preview::Failed(e)) => container(
            column![
                text(a.name.as_str()).size(13),
                text(format!("Could not load the picture: {e}"))
                    .size(12)
                    .color(theme::t().danger),
                button(text("Try again").size(12))
                    .padding([2, 8])
                    .on_press(Msg::ViewImage(a.clone()))
                    .style(theme::secondary),
            ]
            .spacing(4),
        )
        .padding([6, 10])
        .style(theme::chip)
        .into(),
        // Not asked for (too large, or not yet) or on its way.
        other => {
            let loading =
                matches!(other, Some(Preview::Loading)) || app.files.is_decoding(&a.id);
            container(
                row![
                    text(a.name.as_str()).size(13),
                    text(human_size(a.size))
                        .size(11)
                        .color(theme::t().text_faint),
                    if loading {
                        muted("Loading...").size(12).into()
                    } else {
                        El::from(
                            button(text("Show").size(12))
                                .padding([2, 8])
                                .on_press(Msg::ViewImage(a.clone()))
                                .style(theme::secondary),
                        )
                    },
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .style(theme::chip)
            .into()
        }
    }
}

/// What the button for a saved file does.
pub(super) fn open_label(path: &std::path::Path) -> &'static str {
    if crate::files::may_open(path) {
        "Open"
    } else {
        "Show in folder"
    }
}

/// A file with Save (to the Downloads folder) and, once saved, Open.
pub(super) fn file_chip<'a>(app: &'a App, a: &'a Attachment, accent: Color) -> El<'a> {
    let mut r = row![
        text(a.name.as_str()).size(13),
        text(human_size(a.size))
            .size(11)
            .color(theme::t().text_faint)
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let state = app.files.save(&a.id);
    if a.is_stored() {
        let save = |label: &'static str| {
            button(text(label).size(12))
                .padding([2, 8])
                .on_press(Msg::SaveFile(a.clone()))
                .style(theme::secondary)
        };
        match state {
            None => r = r.push(save("Save")),
            Some(Save::Saving) => r = r.push(muted("Downloading...").size(12)),
            Some(Save::Saved(path)) => {
                r = r
                    .push(
                        button(text(open_label(path)).size(12))
                            .padding([2, 8])
                            .on_press(Msg::OpenFile(path.clone()))
                            .style(theme::primary(accent)),
                    )
                    .push(
                        text(format!("Saved to {}", path.display()))
                            .size(11)
                            .color(theme::t().text_faint),
                    );
            }
            Some(Save::Failed(e)) => {
                r = r
                    .push(
                        text(format!("Failed: {e}"))
                            .size(11)
                            .color(theme::t().danger),
                    )
                    .push(save("Try again"));
            }
        }
    }
    container(r).padding([6, 10]).style(theme::chip).into()
}
