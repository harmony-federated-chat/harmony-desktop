// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Dialogs of the account: moving it, the passkey offer and the recovery code.

use iced::widget::{Column, button, column, container, row, space, text, text_input, tooltip};
use iced::{Alignment, Element, Length};

use crate::account::AccountMsg;
use crate::app::{App, Dialog, Msg};
use crate::icons::{self, Look, Size};
use crate::state::Chat;
use crate::theme::{self};

use super::*;

pub(super) fn dialog<'a>(app: &'a App, _chat: &'a Chat, d: &'a Dialog) -> El<'a> {
    let accent = theme::accent(app.accent);
    let _input = dialog_input(accent);
    let err = dialog_err;
    match d {
        Dialog::MoveAccount(finish) => move_dialog(app, *finish),
        Dialog::PasskeyOffer => modal(
            column![
                text("Add a passkey on this device").size(20).font(SERIF),
                muted(
                    "You signed in with a code. Add a passkey, and next time you can sign in without one.",
                ),
                row![
                    space::horizontal(),
                    button(text("Not now"))
                        .padding([8, 14])
                        .on_press(Msg::CloseDialog)
                        .style(theme::flat(false, 8.0)),
                    button(text("Add a passkey").font(SEMI))
                        .padding([8, 18])
                        .on_press(Msg::PasskeyOfferAccept)
                        .style(theme::primary(accent)),
                ]
                .spacing(8),
            ]
            .spacing(14)
            .into(),
        ),
        Dialog::Recovery(code, f) => modal(
            column![
                text("Your recovery code").size(20).font(SERIF),
                muted("Keep it somewhere safe, like a password manager. It is shown only now. With it you can get your messages back on a new device if you lose all others."),
                container(
                    text(code.as_deref().unwrap_or("Making it..."))
                        .size(22)
                        .font(BOLD)
                )
                .padding(14)
                .width(Length::Fill)
                .style(theme::chip),
                row![
                    space::horizontal(),
                    button(text(code.as_deref().map_or("Copy", |c| app.copy_label(c))))
                        .padding([8, 18])
                        .on_press_maybe(code.clone().map(Msg::CopyText))
                        .style(theme::secondary),
                    button(text("I saved it"))
                        .padding([8, 18])
                        .on_press_maybe(
                            code.is_some()
                                .then_some(Msg::Devices(crate::devices::DevicesMsg::CodeSaved))
                        )
                        .style(theme::primary(accent))
                ]
                .spacing(8),
            ]
            .extend(err(f).map(Element::from))
            .spacing(14)
            .into(),
        ),
        _ => unreachable!("routed by view::dialog::dialog"),
    }
}

/// A line of the confirmation, with its icon.
fn point<'a>(icon: &'static [u8], line: &'a str) -> El<'a> {
    row![
        icons::icon(icon, 18.0, theme::t().text),
        text(line).size(14).width(Length::Fill),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}

fn centred<'a>(line: String) -> El<'a> {
    text(line).size(14).width(Length::Fill).center().into()
}

/// Moving the account in short steps (web `MoveDialog.svelte`).
fn move_dialog(app: &App, finish: bool) -> El<'_> {
    let accent = theme::accent(app.accent);
    let mv = &app.account.mv;
    let other = mv.input.as_str();
    let me = app.chat.as_ref().map_or("", |c| c.me.handle.as_str());
    let of = if finish { 2 } else { 3 };
    let asks = mv.step == 1;
    let heading = match (finish, mv.step, mv.active) {
        (false, 1, _) => "What is your new account?".to_owned(),
        (true, 1, _) => "Which account are you moving from?".to_owned(),
        (true, _, true) => format!("You have moved: {other} now points here"),
        (true, _, false) => format!("Almost there: start the move from {other} too"),
        (false, 2, _) => format!("Move to {other}?"),
        (false, _, true) => "You have moved".to_owned(),
        (false, _, false) => "Now confirm from your new account".to_owned(),
    };
    let mut body: Vec<El<'_>> = Vec::new();
    match mv.step {
        1 => {
            let hint = if finish {
                "you@old.example"
            } else {
                "you@new.example"
            };
            body.push(
                text_input(hint, other)
                    .on_input(|s| Msg::Account(AccountMsg::MoveInput(s)))
                    .on_submit(Msg::Account(AccountMsg::MoveSubmit))
                    .padding(10)
                    .style(theme::input(accent))
                    .id("dialog-input")
                    .into(),
            );
            if !finish {
                body.push(muted("Make it on the other server first.").into());
            }
        }
        _ if finish => {
            if !mv.active {
                body.push(centred(format!(
                    "Sign in as {other}, open Settings, Account, Move my account."
                )));
            }
            if let Some(brought) = &mv.brought {
                body.extend(
                    crate::account::brought_lines(brought)
                        .into_iter()
                        .map(centred),
                );
                if mv.still_failed {
                    body.push(centred(crate::account::STILL_NO_ANSWER.to_owned()));
                }
                if !brought.failed.is_empty() {
                    let label = if mv.busy { "Working..." } else { "Try again" };
                    body.push(
                        button(text(label).font(SEMI).width(Length::Fill).center())
                            .width(Length::Fill)
                            .padding([9, 14])
                            .on_press_maybe(
                                (!mv.busy).then_some(Msg::Account(AccountMsg::MoveRetry)),
                            )
                            .style(theme::secondary)
                            .into(),
                    );
                }
            }
        }
        2 => body.extend([
            point(
                icons::PEOPLE,
                "People who look you up find your new account",
            ),
            point(icons::THREAD, "Your communities and roles move to it"),
            point(icons::CLIP, "You get a file with a copy of your data"),
            point(
                icons::LOCK,
                "Older messages can't be read from the new account yet",
            ),
        ]),
        _ if mv.active => {
            body.push(centred(format!("People who look you up now find {other}.")));
        }
        _ if !finish && mv.link.is_some() => {
            body.push(centred(
                "Nothing changes until you confirm there.".to_owned(),
            ));
        }
        _ => body.push(
            column![
                text(format!("1. Sign in as {other}")).size(14),
                text("2. Open Settings, Account, Finish a move").size(14),
                text(format!("3. Enter {me}")).size(14),
                button(text(app.copy_label(me)).size(13))
                    .padding([4, 12])
                    .on_press(Msg::CopyText(me.to_owned()))
                    .style(theme::secondary),
            ]
            .spacing(8)
            .width(Length::Fill)
            .into(),
        ),
    }
    if mv.busy && !finish {
        body.push(muted("Confirm it is you in the browser…").into());
    }
    if let Some(e) = &mv.error {
        body.push(
            text(e.as_str())
                .size(13)
                .color(theme::t().danger)
                .width(Length::Fill)
                .center()
                .into(),
        );
    }
    // A wrong address is put right in the field; only a refusal is tried again.
    let refused = mv.error.is_some() && (!asks || other.parse::<harmony_core::fid::Fid>().is_ok());
    let label = match mv.step {
        step if step == of => "Done",
        _ if mv.busy && finish => "Working...",
        _ if refused => "Try again",
        _ if finish => "Confirm the move",
        1 => "Continue",
        _ => "Continue in browser",
    };
    let ready = !mv.busy && (!asks || !other.trim().is_empty());
    // The link to the new server comes first; "Done" is then the quiet one.
    let link = mv
        .link
        .as_deref()
        .filter(|_| !finish && mv.step == of && !mv.active);
    if let Some(link) = link {
        body.push(
            button(
                text(format!("Open {}", crate::account::link_host(link)))
                    .font(SEMI)
                    .width(Length::Fill)
                    .center(),
            )
            .width(Length::Fill)
            .padding([9, 14])
            .on_press(Msg::Account(AccountMsg::MoveOpenLink))
            .style(theme::primary(accent))
            .into(),
        );
    }
    let next = button(text(label).font(SEMI).width(Length::Fill).center())
        .width(Length::Fill)
        .padding([9, 14])
        .on_press_maybe(ready.then_some(Msg::Account(AccountMsg::MoveSubmit)));
    body.push(match link {
        Some(_) => next.style(theme::flat(false, 6.0)).into(),
        None => next.style(theme::primary(accent)).into(),
    });
    let back = (!finish && mv.step == 2 && !mv.busy).then_some(Msg::Account(AccountMsg::MoveBack));
    let title = row![
        text(if finish {
            "Finish a move"
        } else {
            "Move my account"
        })
        .size(20)
        .font(SERIF),
        space::horizontal(),
        icons::icon_button(
            icons::CLOSE,
            "Close",
            Some(Msg::CloseDialog),
            Look::Plain,
            Size::Normal,
            tooltip::Position::Bottom,
        ),
    ]
    .align_y(Alignment::Center);
    modal(
        Column::new()
            .push(title)
            .push(crate::view::stepper::step(mv.step, of, heading, back, body))
            .spacing(10)
            .into(),
    )
}
