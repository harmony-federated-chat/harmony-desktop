// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widgets of device approval: the new-sign-in banner, the waiting screen and the
//! administrators' login links in Settings, Sessions. State and messages: [`crate::approval`].

use iced::widget::{Column, button, center, column, container, row, text, text_input};
use iced::{Alignment, Length};

use crate::app::{App, Msg};
use crate::approval::{ApprovalMsg as M, CONTINUE_POINTS, Confirming};
use crate::backend::SignInNotice;
use crate::state::format_ago;
use crate::theme;
use crate::view::{BOLD, El, SEMI, SERIF, muted};

/// `471902` as `471 902`, easier to compare.
pub(crate) fn spaced(code: &str) -> String {
    if code.len() == 6 && code.is_ascii() {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_owned()
    }
}

/// Said while the browser asks for the confirmation, with the way out.
fn confirm_line<'a>() -> El<'a> {
    row![
        muted("Confirm in the browser window that just opened."),
        button(text("Cancel").size(13))
            .padding([6, 12])
            .on_press(Msg::Approval(M::CancelConfirmation))
            .style(theme::secondary),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}

/// New sign-ins shown at once; older ones wait until these are dismissed.
const SHOWN: usize = 2;

fn when(app: &App, n: &SignInNotice) -> String {
    if n.at <= 0 {
        "earlier".to_owned()
    } else {
        format_ago(app.now, n.at)
    }
}

fn notice<'a>(app: &'a App, n: &'a SignInNotice) -> El<'a> {
    let accent = theme::accent(app.accent);
    let suspicious = n.method == "admin_link";
    let title = if n.approved {
        format!("New sign-in on {}", n.device)
    } else {
        format!("New sign-in on {} - approve?", n.device)
    };
    let mut info = column![
        text(title).font(BOLD),
        muted(format!("{}, signed in {}.", when(app, n), n.method_label())),
    ]
    .spacing(2)
    .width(Length::Fill);
    if !n.approved {
        info = info.push(
            text(
                "It cannot read your messages until you approve it. \
                 Only approve a sign-in you made yourself.",
            )
            .size(12)
            .color(if suspicious {
                theme::t().warning
            } else {
                theme::t().text_muted
            }),
        );
    }
    let busy = app.approval.busy;
    let code = app.approval.codes.get(&n.session).filter(|_| !n.approved);
    if let Some(code) = code {
        info = info.push(
            row![
                text("Check that your new device shows").color(theme::t().text),
                text(spaced(code))
                    .size(20)
                    .font(BOLD)
                    .color(theme::t().text),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    }
    if app.approval.waiting && app.approval.comparing.as_deref() == Some(n.session.as_str()) {
        info = info.push(muted("Waiting for the new device..."));
    }
    if app.approval.confirming == Some(Confirming::Approve(n.session.clone())) {
        info = info.push(confirm_line());
    }
    let mut actions = row![].spacing(8).align_y(Alignment::Center);
    if !n.approved {
        // First the code to compare, then the approval (harmony-chat §4.2.7).
        let (label, msg) = match code {
            Some(_) => ("It matches, approve", M::Approve(n.session.clone())),
            None => ("Approve", M::Compare(n.session.clone())),
        };
        actions = actions.push(
            button(text(label).size(13))
                .padding([6, 12])
                .on_press_maybe(
                    (!busy && app.approval.comparing.is_none()).then(|| Msg::Approval(msg)),
                )
                .style(theme::primary(accent)),
        );
    }
    actions = actions.push(
        button(text("This wasn't me").size(13))
            .padding([6, 12])
            .on_press_maybe((!busy).then(|| Msg::Approval(M::NotMe(n.session.clone()))))
            .style(theme::danger),
    );
    actions = actions.push(
        button(text(if n.approved { "OK" } else { "Later" }).size(13))
            .padding([6, 12])
            .on_press(Msg::Approval(M::Dismiss(n.session.clone())))
            .style(theme::secondary),
    );
    container(row![info, actions].spacing(16).align_y(Alignment::Center))
        .padding([10, 14])
        .width(Length::Fill)
        .style(theme::round(
            if n.approved || !suspicious {
                theme::t().bg_raised
            } else {
                theme::with_alpha(theme::t().warning, 0.18)
            },
            8.0,
        ))
        .into()
}

/// The new-sign-in notices above the main view, if there are any.
pub fn banner(app: &App) -> Option<El<'_>> {
    if app.approval.notices.is_empty() {
        return None;
    }
    let mut col = Column::new().spacing(6);
    for n in app.approval.notices.iter().take(SHOWN) {
        col = col.push(notice(app, n));
    }
    let more = app.approval.notices.len().saturating_sub(SHOWN);
    if more > 0 {
        col = col.push(muted(format!("{more} more after these")));
    }
    Some(container(col).padding([8, 12]).width(Length::Fill).into())
}

/// The screen of a device nobody approved yet (harmony-chat §4.2.7).
pub fn waiting(app: &App) -> El<'_> {
    let accent = theme::accent(app.accent);
    let ui = &app.approval;
    let mut col = column![
        text("Waiting for approval").size(26).font(SERIF),
        text(
            "To keep your messages private, a device you are already signed in on must approve \
             this one. Open Harmony there: it shows \"New sign-in\" with an Approve button."
        )
        .color(theme::t().text_muted),
        match &ui.own_code {
            Some(code) => column![
                muted("Your other device asks you to compare this code. Approve there only if it shows the same."),
                text(spaced(code)).size(34).font(BOLD),
            ]
            .spacing(4),
            None => column![muted(
                "When you press Approve there, a code appears here to compare."
            )],
        },
        text("No other device?").font(SEMI),
        muted("Enter the recovery code you saved when you turned on the key backup."),
        row![
            text_input("XXXXX-XXXXX-XXXXX-XXXXX-XXXXX", &ui.recovery)
                .on_input(|t| Msg::Approval(M::RecoveryInput(t)))
                .on_submit(Msg::Approval(M::UseRecovery))
                .padding(8)
                .style(theme::input(accent)),
            button(text("Use recovery code").size(13))
                .padding([8, 14])
                .on_press_maybe(
                    (!ui.busy && !ui.recovery.trim().is_empty())
                        .then_some(Msg::Approval(M::UseRecovery))
                )
                .style(theme::primary(accent)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(12)
    .max_width(560);
    if let Some(e) = &ui.error {
        col = col.push(text(e.as_str()).size(13).color(theme::t().danger));
    }
    col = col.push(muted("No device and no recovery code?"));
    if ui.fresh_armed {
        col = col.push(text(CONTINUE_POINTS).size(13).color(theme::t().warning));
        if let Some(line) = app.at_risk_line() {
            col = col.push(text(line).size(13).color(theme::t().warning));
        }
    }
    col = col.push(
        button(
            text(if ui.fresh_armed {
                "Yes, continue without them"
            } else {
                "Continue without old messages"
            })
            .size(13),
        )
        .padding([6, 12])
        .on_press_maybe((!ui.busy).then_some(Msg::Approval(M::StartFresh)))
        .style(theme::danger),
    );
    if ui.confirming == Some(Confirming::Fresh) {
        col = col.push(confirm_line());
    }
    container(center(
        container(col)
            .padding(28)
            .max_width(620)
            .style(theme::inline_card),
    ))
    .width(Length::Fill)
    .height(Length::Fill)
    .style(theme::bg(theme::t().bg_main))
    .into()
}

/// Settings, Sessions: the login links server administrators made for this account.
pub fn admin_links(app: &App) -> El<'_> {
    let mut col = column![
        text("Login links from administrators").font(BOLD),
        muted(
            "A server administrator can make a link that signs in as you. A device that signs \
             in that way still needs your approval before it can read your messages."
        ),
    ]
    .spacing(8);
    match &app.approval.admin_links {
        None => col = col.push(muted("Loading...")),
        Some(list) if list.is_empty() => col = col.push(muted("None in the last 30 days.")),
        Some(list) => {
            for l in list {
                col = col.push(
                    container(column![
                        text(format!("Made by {}", l.created_by)).font(SEMI),
                        muted(format!(
                            "{} - {}",
                            format_ago(app.now, l.created_at),
                            if l.used {
                                "someone signed in with it"
                            } else if l.expires_at < app.now {
                                "expired unused"
                            } else {
                                "not used yet"
                            }
                        )),
                    ])
                    .padding(14)
                    .width(Length::Fill)
                    .style(theme::chip),
                );
            }
        }
    }
    col.into()
}
