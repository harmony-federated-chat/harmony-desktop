// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Dialogs. One match over [`Dialog`], split by kind into the files of this folder.

use iced::widget::{Row, button, container, image, row, space, text, text_input};
use iced::{Color, ContentFit, Length};

use crate::app::{App, Dialog, Form, Msg};
use crate::state::Chat;
use crate::theme::{self};

mod account;
mod community;
mod dm;
mod persona;
mod stage;
mod thread;
mod viewer;
mod write;

use super::*;

pub(super) fn dialog<'a>(app: &'a App, chat: &'a Chat, d: &'a Dialog) -> El<'a> {
    match d {
        Dialog::Add
        | Dialog::Create(..)
        | Dialog::FolderName(..)
        | Dialog::Join(..)
        | Dialog::NewChannel(..)
        | Dialog::NewCategory(..)
        | Dialog::RenameChannel(..)
        | Dialog::DeleteChannel { .. }
        | Dialog::DeleteCommunity(..)
        | Dialog::Leave(..)
        | Dialog::Block(..)
        | Dialog::Invite(..)
        | Dialog::CommunityBanner(..)
        | Dialog::Report { .. }
        | Dialog::Confirm(..) => community::dialog(app, chat, d),
        Dialog::Write(f) => write::dialog(app, chat, f),
        Dialog::DmRequests | Dialog::DmPrivacy(..) | Dialog::DmInvites(..) => {
            dm::dialog(app, chat, d)
        }
        Dialog::ChoosePersona { .. }
        | Dialog::Bio(..)
        | Dialog::EditPersona(..)
        | Dialog::Banner(..)
        | Dialog::PersonaPicture(..)
        | Dialog::Avatar(..)
        | Dialog::NewPersona(..)
        | Dialog::DeletePersona(..) => persona::dialog(app, chat, d),
        Dialog::MoveAccount(..) | Dialog::PasskeyOffer | Dialog::Recovery(..) => {
            account::dialog(app, chat, d)
        }
        Dialog::AddDevice => crate::view_add_device::dialog(app),
        Dialog::BlockServer(f) => crate::view_servers::block_dialog(app, f),
        Dialog::CloseCommunity(f) => crate::view_operator::close_dialog(app, f),
        Dialog::DeleteForGood(f) => crate::view_operator::delete_dialog(app, f),
        Dialog::ReportServer(f) => crate::view_operator::report_server_dialog(app, f),
        Dialog::SignOutDevice => crate::view_devices::sign_out(app),
        Dialog::SignOutRisk(risk) => crate::view_devices::sign_out_risk(app, *risk),
        Dialog::NewWay => crate::view_devices::new_way(app),
        Dialog::Image(..) | Dialog::Switcher { .. } => viewer::dialog(app, chat, d),
        Dialog::Readers(channel, id) => {
            crate::view_receipts::readers_dialog(app, chat, channel, id)
        }
        Dialog::StartThread(..) | Dialog::NewPost(..) => thread::dialog(app, chat, d),
        Dialog::ChannelPerms(e) => crate::view_chanperms::dialog(app, e),
        Dialog::UserMenu(user, at, nav) => crate::view_usermenu::menu(chat, nav, user, *at),
        Dialog::ModConfirm(what, f) => crate::view_usermenu::confirm(app, what, f),
        Dialog::Status(f) => crate::view_status::dialog(app, chat, f),
        Dialog::Notifications(scope, id) => crate::view_notif::dialog(app, chat, *scope, id),
        Dialog::Profile(page) => crate::view_profile::profile(app, chat, page),
        Dialog::ConfirmProfile => crate::view_own::dialog(app, chat),
        Dialog::BioFailed => crate::view_own::bio_failed(app),
    }
}

/// The text field of a dialog; the main one gets the focus.
pub(crate) fn dialog_input<'a>(
    accent: Color,
) -> impl Fn(&'a str, &'a str, usize, bool) -> iced::widget::TextInput<'a, Msg> {
    move |placeholder: &'a str, value: &'a str, field: usize, main: bool| {
        let mut i = text_input(placeholder, value)
            .on_input(move |s| Msg::DialogInput(field, s))
            .on_submit(Msg::DialogSubmit)
            .padding(10)
            .style(theme::input(accent));
        if main {
            i = i.id("dialog-input");
        }
        i
    }
}

/// The Cancel and OK buttons of a dialog.
pub(crate) fn dialog_buttons<'a>(accent: Color) -> impl Fn(&'a str, bool) -> Row<'a, Msg> {
    named_buttons(accent, "Cancel")
}

/// The same with another word for the way out.
pub(crate) fn named_buttons<'a>(
    accent: Color,
    cancel: &'a str,
) -> impl Fn(&'a str, bool) -> Row<'a, Msg> {
    move |label: &'a str, busy: bool| {
        let mut ok = button(text(if busy { "Working..." } else { label }).font(SEMI))
            .padding([8, 18])
            .style(theme::primary(accent));
        if !busy {
            ok = ok.on_press(Msg::DialogSubmit);
        }
        row![
            space::horizontal(),
            button(text(cancel))
                .padding([8, 14])
                .on_press(Msg::CloseDialog)
                .style(theme::flat(false, 8.0)),
            ok
        ]
        .spacing(8)
    }
}

/// The error of a form, if any.
pub(crate) fn dialog_err(f: &Form) -> Option<iced::widget::Text<'_>> {
    f.error
        .as_deref()
        .map(|e| text(e).size(13).color(theme::t().danger))
}

/// The picture part of the avatar and icon dialogs: the preview of what was chosen, the button
/// that opens the system file dialog and, only when no dialog can be shown, a field for a path.
pub(crate) fn picture_chooser<'a>(f: &'a Form, placeholder: &'a str, accent: Color) -> Vec<El<'a>> {
    let mut out: Vec<El<'a>> = vec![];
    if let Some(handle) = &f.preview {
        out.push(
            container(
                image(handle.clone())
                    .width(96)
                    .height(96)
                    .content_fit(ContentFit::Cover)
                    .border_radius(12),
            )
            .center_x(Length::Fill)
            .into(),
        );
    }
    let label = if f.drop {
        "Drop to use this picture"
    } else if f.preview.is_some() {
        "Choose another picture"
    } else {
        "Choose a picture..."
    };
    out.push(
        button(text(label).size(13))
            .padding([6, 12])
            .on_press_maybe((!f.busy).then_some(Msg::PickImage))
            .style(theme::secondary)
            .into(),
    );
    if f.typed_path {
        out.push(
            text_input(placeholder, &f.a)
                .on_input(|s| Msg::DialogInput(0, s))
                .on_submit(Msg::DialogSubmit)
                .padding(10)
                .style(theme::input(accent))
                .id("dialog-input")
                .into(),
        );
    }
    out
}
