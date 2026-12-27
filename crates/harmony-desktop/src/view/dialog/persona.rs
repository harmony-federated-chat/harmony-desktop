// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Dialogs of identities and pictures: personas, avatar, banners and the bio.

use iced::widget::{button, column, container, row, space, text};
use iced::{Element, Length};

use crate::app::{App, Dialog, Msg};
use crate::state::Chat;
use crate::theme::{self};

use super::*;

pub(super) fn dialog<'a>(app: &'a App, _chat: &'a Chat, d: &'a Dialog) -> El<'a> {
    let accent = theme::accent(app.accent);
    let input = dialog_input(accent);
    let buttons = dialog_buttons(accent);
    let err = dialog_err;
    match d {
        Dialog::ChoosePersona {
            purpose,
            personas,
            selected,
            form,
        } => crate::view_profile::choose(app, purpose, personas, selected.as_deref(), form),
        Dialog::Bio(_) | Dialog::EditPersona(..) => {
            crate::view_profile::edit(app, d).unwrap_or_else(|| space::horizontal().into())
        }
        Dialog::Banner(f) => modal(
            column![
                text("Change your banner").size(20).font(SERIF),
                muted("A wide PNG, JPEG or WebP picture, up to 2 MB."),
            ]
            .extend(picture_chooser(f, "/path/to/banner.png", accent))
            .extend(err(f).map(Element::from))
            .push(buttons(if f.b.is_empty() { "Show it" } else { "Use it" }, f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::PersonaPicture(pid, banner, f) => modal(
            column![
                text(if *banner {
                    format!("Banner of persona {pid}")
                } else {
                    format!("Picture of persona {pid}")
                })
                .size(20)
                .font(BOLD),
                muted("PNG, JPEG or WebP, up to 2 MB. Only places that show this persona see it."),
            ]
            .extend(picture_chooser(f, "/path/to/picture.png", accent))
            .extend(err(f).map(Element::from))
            .push(buttons("Use this picture", f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::Avatar(f) => modal(
            column![
                text("Change your avatar").size(20).font(SERIF),
                muted("PNG, JPEG or WebP, up to 2 MB. You can also drop a picture on the window."),
            ]
            .extend(picture_chooser(f, "/path/to/picture.png", accent))
            .extend(err(f).map(Element::from))
            .push(buttons(if f.b.is_empty() { "Show it" } else { "Use it" }, f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::NewPersona(None, f) => modal(
            column![
                text("New persona").size(20).font(SERIF),
                muted("A persona is another side of you with its own name. Others only see it where you choose to show it."),
                input("ID, like work", &f.a, 0, true),
                input("Display name (optional)", &f.b, 1, false),
            ]
            .extend(err(f).map(Element::from))
            .push(buttons("Create", f.busy))
            .spacing(14)
            .into(),
        ),
        Dialog::NewPersona(Some(secret), f) => modal(
            column![
                text("Persona created").size(20).font(SERIF),
                muted("This is the persona's secret. Give it to the people who may look the persona up. It is shown only now."),
                container(text(secret.as_str()).size(15).font(BOLD))
                    .padding(14)
                    .width(Length::Fill)
                    .style(theme::chip),
                row![
                    space::horizontal(),
                    button(text("Copy"))
                        .padding([8, 18])
                        .on_press(Msg::CopyText(secret.clone()))
                        .style(theme::secondary),
                    button(text("I saved it"))
                        .padding([8, 18])
                        .on_press(Msg::CloseDialog)
                        .style(theme::primary(accent))
                ]
                .spacing(8),
            ]
            .extend(err(f).map(Element::from))
            .spacing(14)
            .into(),
        ),
        Dialog::DeletePersona(pid, f) => modal(
            column![
                text("Delete this persona?").size(20).font(SERIF),
                muted(format!("{pid} goes away. Its ID can be used again later.")),
            ]
            .extend(err(f).map(Element::from))
            .push(buttons("Delete", f.busy))
            .spacing(14)
            .into(),
        ),
        _ => unreachable!("routed by view::dialog::dialog"),
    }
}
