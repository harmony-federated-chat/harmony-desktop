// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Dialogs of the account: moving it, the passkey offer and the recovery code.

use iced::widget::{Column, button, column, container, row, space, text, text_input, toggler};
use iced::{Element, Length};

use crate::app::{App, Dialog, Msg};
use crate::state::Chat;
use crate::theme::{self};

use super::*;

pub(super) fn dialog<'a>(app: &'a App, _chat: &'a Chat, d: &'a Dialog) -> El<'a> {
    let accent = theme::accent(app.accent);
    let _input = dialog_input(accent);
    let err = dialog_err;
    match d {
        Dialog::MoveAccount(finish) => {
            let mv = &app.account.mv;
            let finish = *finish;
            let mut col = Column::new().spacing(12);
            if finish {
                col = col
                    .push(text("Finish a move to this account").size(20).font(SERIF))
                    .push(muted(
                        "Use this when you started moving another of your accounts here. Enter that old account. Your old server then points people to this account.",
                    ));
            } else {
                col = col
                    .push(text("Move my account").size(20).font(SERIF))
                    .push(muted(
                        "Moving means starting over on another server with a new account, and telling this server about it. Create the new account first, then enter its address.",
                    ))
                    .push(muted(
                        "What happens: your browser opens to confirm it is you; a copy of your data is saved in your Downloads folder; this server is asked to send people who look you up to the new account. Then you sign in as the new account and choose Finish a move.",
                    ))
                    .push(muted(
                        "What does not happen: your old account is not deleted, and your messages stay where they are, still encrypted (they can't be moved). You can delete the old account yourself afterwards.",
                    ));
            }
            col = col.push(
                text_input(
                    if finish {
                        "Old account, like you@old.example"
                    } else {
                        "New account, like you@new.example"
                    },
                    &mv.input,
                )
                .on_input(|s| Msg::Account(crate::account::AccountMsg::MoveInput(s)))
                .on_submit(Msg::Account(crate::account::AccountMsg::MoveSubmit))
                .padding(10)
                .style(theme::input(accent))
                .id("dialog-input"),
            );
            if !finish {
                col = col.push(
                    toggler(mv.confirmed)
                        .label("I understand and want to start the move")
                        .on_toggle(|on| Msg::Account(crate::account::AccountMsg::MoveConfirm(on))),
                );
            }
            if mv.busy {
                col = col.push(muted("Waiting for you in the browser..."));
            }
            if let Some(e) = &mv.error {
                col = col.push(text(e.as_str()).size(13).color(theme::t().danger));
            }
            let ready = !mv.busy && !mv.input.trim().is_empty() && (finish || mv.confirmed);
            let label = match (mv.busy, finish) {
                (true, _) => "Working...",
                (false, true) => "Confirm the move",
                (false, false) => "Continue in browser",
            };
            col = col.push(
                row![
                    space::horizontal(),
                    button(text("Cancel"))
                        .padding([8, 14])
                        .on_press(Msg::CloseDialog)
                        .style(theme::flat(false, 8.0)),
                    button(text(label).font(SEMI))
                        .padding([8, 18])
                        .on_press_maybe(
                            ready.then_some(Msg::Account(crate::account::AccountMsg::MoveSubmit))
                        )
                        .style(theme::primary(accent)),
                ]
                .spacing(8),
            );
            modal(col.into())
        }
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
