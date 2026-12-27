// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The own profile (harmony-chat §2.11.7): whether it is still right, and what the settings show
//! of it. The words and the parts are the web app's (`ConfirmProfile.svelte`).

use iced::widget::{button, column, container, image, row, scrollable, text};
use iced::{Alignment, ContentFit, Length};

use crate::app::{App, Msg};
use crate::own_profile::{OwnMsg, QUESTION, some};
use crate::state::Chat;
use crate::theme;
use crate::view::{El, SEMI, SERIF, avatar, modal, muted};

/// The picture at the top of the preview, or that there is none.
const BANNER_HEIGHT: f32 = 96.0;
const FACE: f32 = 64.0;

/// Above the main view and in the settings until answered.
pub fn notice(app: &App) -> Option<El<'_>> {
    app.own.profile.as_ref()?.to_confirm.as_ref()?;
    let line = row![
        text(QUESTION).size(14).width(Length::Fill),
        button(text("Check").size(13))
            .padding([6, 14])
            .on_press(Msg::OpenDialog(crate::app::Dialog::ConfirmProfile))
            .style(theme::primary(theme::accent(app.accent))),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    Some(
        container(container(line).padding([8, 14]).style(theme::chip))
            .padding([8, 12])
            .into(),
    )
}

/// The banner of the own profile, or that there is none; nothing is said while it loads.
fn banner<'a>(app: &'a App, id: Option<&str>) -> El<'a> {
    let picture = id.and_then(|id| app.images.at(id, 360.0, BANNER_HEIGHT));
    if let Some(h) = picture {
        return image(h.clone())
            .width(Length::Fill)
            .height(BANNER_HEIGHT)
            .content_fit(ContentFit::Cover)
            .into();
    }
    let words = if id.is_some() { "" } else { "No banner" };
    container(muted(words).size(13))
        .center_x(Length::Fill)
        .center_y(48)
        .into()
}

fn bio<'a>(bio: Option<&str>) -> El<'a> {
    match bio {
        Some(b) => text(b.to_owned())
            .size(14)
            .wrapping(text::Wrapping::WordOrGlyph)
            .into(),
        None => muted("No bio").into(),
    }
}

/// In the settings: the banner and the bio as they are.
pub fn settings_card(app: &App) -> Option<El<'_>> {
    let fields = &app.own.profile.as_ref()?.fields;
    Some(
        container(
            column![
                banner(app, some(fields.banner.as_ref())),
                container(bio(some(fields.bio.as_ref()))).padding([0, 8]),
            ]
            .spacing(8),
        )
        .padding(8)
        .width(Length::Fill)
        .style(theme::chip)
        .into(),
    )
}

/// The question, with the profile as others see it. Nothing is confirmed without the press.
pub fn dialog<'a>(app: &'a App, chat: &'a Chat) -> El<'a> {
    let Some(own) = &app.own.profile else {
        return modal(muted("Loading...").into());
    };
    let fields = &own.fields;
    let face_id = some(fields.avatar.as_ref());
    let banner_id = some(fields.banner.as_ref());
    let mut who = column![
        text(own.display_name.clone())
            .size(17)
            .font(SEMI)
            .wrapping(text::Wrapping::WordOrGlyph),
        muted(chat.me.handle.clone()).size(13),
    ]
    .spacing(1);
    // Without a chosen name the account's shows, which is no sign that one was removed.
    if some(fields.name.as_ref()).is_none() {
        who = who.push(muted("No name chosen").size(13));
    }
    if face_id.is_none() {
        who = who.push(muted("No picture").size(13));
    }
    let face = avatar(
        face_id.and_then(|id| app.images.at(id, FACE, FACE)),
        &own.display_name,
        &chat.me.id.0,
        FACE,
        None,
    );
    let preview = column![
        banner(app, banner_id),
        row![face, who].spacing(12).align_y(Alignment::Center),
        // In full: "Yes" is below it, so all of it was in view.
        bio(some(fields.bio.as_ref())),
    ]
    .spacing(10);
    let mut col = column![
        text(QUESTION).size(20).font(SERIF),
        container(preview).padding(10).style(theme::chip),
    ]
    .spacing(12);
    let failed = [face_id, banner_id]
        .into_iter()
        .flatten()
        .any(|id| app.images.failed(id));
    let error = app.own.error.as_deref();
    for e in failed
        .then_some("A picture could not be loaded.")
        .into_iter()
        .chain(error)
    {
        col = col.push(text(e.to_owned()).size(13).color(theme::t().danger));
    }
    let ready = !app.own.busy && !app.own.held && !app.own_unseen();
    col = col.push(
        row![
            button(text("Change it").center().width(Length::Fill))
                .padding([8, 14])
                .width(Length::Fill)
                .on_press(OwnMsg::Change.into())
                .style(theme::secondary),
            button(text("Yes, keep it").font(SEMI).center().width(Length::Fill))
                .padding([8, 14])
                .width(Length::Fill)
                .on_press_maybe(
                    own.to_confirm
                        .clone()
                        .filter(|_| ready)
                        .map(|v| OwnMsg::Confirm(v).into()),
                )
                .style(theme::primary(theme::accent(app.accent))),
        ]
        .spacing(8),
    );
    // It scrolls when the window is lower than the whole profile.
    modal(scrollable(col).height(Length::Shrink).into())
}

/// The bio cannot be edited without what it is now: no empty box.
pub fn bio_failed(app: &App) -> El<'_> {
    let col = column![
        text("Your bio").size(20).font(SERIF),
        muted("Your profile could not be loaded. Try again."),
        row![
            iced::widget::space::horizontal(),
            button(text("Cancel"))
                .padding([8, 14])
                .on_press(Msg::CloseDialog)
                .style(theme::flat(false, 8.0)),
            button(text("Try again").font(SEMI))
                .padding([8, 18])
                .on_press(Msg::EditBio)
                .style(theme::primary(theme::accent(app.accent))),
        ]
        .spacing(8),
    ]
    .spacing(12);
    modal(col.into())
}
