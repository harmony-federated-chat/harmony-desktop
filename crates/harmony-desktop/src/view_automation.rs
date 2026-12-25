// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widgets of Settings → Bots, Settings → Approve a sign-in and the sign-in screen's
//! "Show a code to approve on my other device". State and messages are in [`crate::automation`].

use iced::widget::{Column, button, center, column, container, image, row, text, text_input};
use iced::{Alignment, Color, ContentFit, Length};

use crate::app::{App, Msg};
use crate::automation::{APPROVE_WARNING, AutomationMsg as M, DeviceSignIn};
use crate::theme;
use crate::view::{BOLD, El, SEMI, SERIF, muted};

fn card<'a>(content: impl Into<El<'a>>) -> El<'a> {
    container(content)
        .padding(14)
        .width(Length::Fill)
        .style(theme::chip)
        .into()
}

fn small<'a>(label: &'a str, msg: M) -> iced::widget::Button<'a, Msg> {
    button(text(label).size(13))
        .padding([6, 12])
        .on_press(msg.into())
        .style(theme::secondary)
}

/// A destructive button that must be clicked twice.
fn danger<'a>(
    label: &'a str,
    key: String,
    armed: Option<&String>,
    then: M,
) -> iced::widget::Button<'a, Msg> {
    if armed == Some(&key) {
        button(text(format!("Really? {label}")).size(13))
            .padding([6, 12])
            .on_press(then.into())
            .style(theme::danger)
    } else {
        button(text(label).size(13))
            .padding([6, 12])
            .on_press(M::Arm(key).into())
            .style(theme::secondary)
    }
}

/// The notice line under a form, in the danger colour unless it says something good.
fn notice(text_: Option<&String>, good: bool) -> Option<El<'_>> {
    text_.map(|n| {
        text(n.as_str())
            .size(13)
            .color(if good {
                theme::t().text_muted
            } else {
                theme::t().danger
            })
            .into()
    })
}

// ---- Settings → Bots ----

pub fn bots_page(app: &App) -> El<'_> {
    let accent = theme::accent(app.accent);
    let b = &app.automation.bots;
    let mut col = column![
        text("Bots").size(22).font(SERIF),
        muted(
            "A bot is an account that a program signs in to with a key. It can join communities with an invite and send messages, like any member. Whoever holds its key can act as the bot, so keep keys secret."
        ),
    ]
    .spacing(12);

    if let Some(shown) = &b.shown {
        col = col.push(card(
            column![
                text(shown.title.as_str()).font(SEMI),
                text("Copy this key now. It is shown only once and cannot be looked up again.")
                    .size(13)
                    .color(theme::t().danger),
                text(shown.secret.as_str()).size(13),
                row![
                    small("Copy key", M::HideSecret).on_press(Msg::CopyText(shown.secret.clone())),
                    small("I have saved it", M::HideSecret),
                ]
                .spacing(8),
            ]
            .spacing(8),
        ));
    }

    // New bot
    col = col.push(card(
        column![
            text("Make a bot").font(SEMI),
            muted("Username (letters, digits and . _ % + -)"),
            text_input("robot", &b.new_bot.0)
                .on_input(|s| M::NewBotInput(0, s).into())
                .padding(8)
                .style(theme::input(accent)),
            muted("Display name (optional)"),
            text_input("Robot", &b.new_bot.1)
                .on_input(|s| M::NewBotInput(1, s).into())
                .on_submit(M::CreateBot.into())
                .padding(8)
                .style(theme::input(accent)),
            button(text(if b.busy { "Working..." } else { "Make bot" }).size(13))
                .padding([6, 14])
                .on_press_maybe((!b.busy).then_some(M::CreateBot.into()))
                .style(theme::primary(accent)),
            muted("You confirm with your passkey in the browser."),
        ]
        .spacing(6),
    ));
    if let Some(n) = notice(b.notice.as_ref(), false) {
        col = col.push(n);
    }

    match &b.bots {
        None => col = col.push(muted("Loading...")),
        Some(bots) if bots.is_empty() => col = col.push(muted("You have no bots yet.")),
        Some(bots) => {
            for bot in bots {
                let mut keys = Column::new().spacing(6);
                for key in &bot.keys {
                    keys = keys.push(
                        row![
                            text(format!("{}  ...{}", key.name, key.hint)).size(13),
                            iced::widget::space::horizontal(),
                            danger(
                                "Revoke",
                                format!("key:{}", key.id),
                                b.armed.as_ref(),
                                M::DeleteKey(bot.id.clone(), key.id.clone()),
                            ),
                        ]
                        .align_y(Alignment::Center),
                    );
                }
                col = col.push(card(
                    column![
                        text(bot.name.as_str()).font(SEMI),
                        muted(bot.fid.as_str()),
                        keys,
                        row![
                            small("Add a key", M::AddKey(bot.id.clone())),
                            danger(
                                "Delete bot",
                                format!("bot:{}", bot.id),
                                b.armed.as_ref(),
                                M::DeleteBot(bot.id.clone()),
                            ),
                        ]
                        .spacing(8),
                    ]
                    .spacing(8),
                ));
            }
        }
    }
    col.into()
}

// ---- Settings → Approve a sign-in ----

pub fn approve_page(app: &App) -> El<'_> {
    let accent = theme::accent(app.accent);
    let a = &app.automation.approve;
    let mut col = column![
        text("Approve a sign-in").size(22).font(SERIF),
        muted(
            r#"On a device that is not signed in, choose "Show a code to approve on my other device". Enter the code it shows here to sign that device in to your account."#
        ),
        text(APPROVE_WARNING).size(13).color(theme::t().danger),
        text_input("BCDF-GHJK", &a.code)
            .on_input(|s| M::CodeInput(s).into())
            .on_submit(M::Lookup.into())
            .padding(10)
            .style(theme::input(accent)),
    ]
    .spacing(12);
    match &a.request {
        None => {
            col = col.push(
                button(
                    text(if a.busy {
                        "Looking..."
                    } else {
                        "Look at the code"
                    })
                    .font(SEMI),
                )
                .padding([8, 16])
                .on_press_maybe((!a.busy && !a.code.trim().is_empty()).then_some(M::Lookup.into()))
                .style(theme::primary(accent)),
            );
        }
        Some(request) => {
            col = col.push(card(
                column![
                    muted("A device asks to sign in to your account"),
                    text(request.device.as_str()).size(18).font(BOLD),
                    muted(format!(
                        "The code works for {} more minutes.",
                        request.expires_in.div_ceil(60)
                    )),
                    row![
                        button(text(if a.busy { "Working..." } else { "Approve" }).font(SEMI))
                            .padding([8, 18])
                            .on_press_maybe((!a.busy).then_some(M::Approve.into()))
                            .style(theme::primary(accent)),
                        button(text("Refuse"))
                            .padding([8, 14])
                            .on_press_maybe((!a.busy).then_some(M::Deny.into()))
                            .style(theme::secondary),
                    ]
                    .spacing(8),
                    muted("You confirm with your passkey in the browser."),
                ]
                .spacing(8),
            ));
        }
    }
    if let Some(n) = notice(a.notice.as_ref(), a.done) {
        col = col.push(n);
    }
    col.into()
}

// ---- the sign-in screen ----

/// "Show a code to approve on my other device", under the sign-in button.
pub fn other_device_button<'a>(busy: bool) -> El<'a> {
    button(text("Show a code to approve on my other device").size(13))
        .on_press_maybe((!busy).then_some(M::DeviceStart.into()))
        .style(theme::flat(false, 6.0))
        .into()
}

/// The code and QR code the new device shows while it waits for an approval.
pub fn device_sign_in<'a>(d: &'a DeviceSignIn, accent: Color) -> El<'a> {
    let mut col = column![
        text("Show a code to approve on my other device").size(22).font(SERIF),
        muted(
            "On a device where you are already signed in, open Settings, then Approve a sign-in, and enter this code."
        ),
    ]
    .spacing(10)
    .align_x(Alignment::Center);
    match (&d.code, &d.error) {
        (_, Some(e)) => {
            col = col.push(text(e.as_str()).size(13).color(theme::t().danger));
            col = col.push(
                button(center(text("Try again").font(SEMI)))
                    .width(Length::Fill)
                    .height(38)
                    .on_press(M::DeviceStart.into())
                    .style(theme::primary(accent)),
            );
        }
        (Some(code), None) => {
            col = col.push(text(code.code.as_str()).size(40).font(BOLD));
            if let Some(qr) = &d.qr {
                col = col.push(
                    container(
                        image(qr.clone())
                            .content_fit(ContentFit::Contain)
                            .width(200)
                            .height(200),
                    )
                    .padding(4),
                );
            }
            col = col.push(muted(format!(
                "Waiting for approval. The code works for {} minutes.",
                code.expires_in / 60
            )));
        }
        (None, None) => col = col.push(muted("Asking the server for a code...")),
    }
    col = col.push(
        button(center(text("Back")))
            .width(Length::Fill)
            .height(36)
            .on_press(M::DeviceCancel.into())
            .style(theme::secondary),
    );
    center(
        container(col.spacing(12).width(380))
            .padding(32)
            .style(theme::inline_card),
    )
    .into()
}
