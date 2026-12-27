// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The dialog of "Add a device" (web `AddDevice.svelte`).

use iced::widget::{Column, button, column, container, image, row, space, text, tooltip};
use iced::{Alignment, ContentFit, Length};

use crate::add_device::{AddMsg, Kind, SHARE_WARNING, Step};
use crate::app::{App, Msg};
use crate::approval::ApprovalMsg;
use crate::icons::{self, Look, Size};
use crate::theme;
use crate::view::{BOLD, El, SEMI, SERIF};
use crate::view_approval::spaced;

/// A line of the step, centred.
fn line<'a>(s: impl text::IntoFragment<'a>) -> El<'a> {
    text(s).size(14).width(Length::Fill).center().into()
}

/// The step's main button.
fn main_button<'a>(app: &App, label: &'a str, msg: Option<Msg>) -> El<'a> {
    button(text(label).font(SEMI).width(Length::Fill).center())
        .width(Length::Fill)
        .padding([9, 14])
        .on_press_maybe(msg)
        .style(theme::primary(theme::accent(app.accent)))
        .into()
}

fn choice<'a>(app: &App, icon: &'static [u8], label: &'a str, kind: Kind) -> El<'a> {
    // The one the Enter key takes is filled.
    let on = app.add_device.computer == (kind == Kind::Computer);
    let color = theme::t().text;
    let face = column![
        icons::icon(icon, 36.0, color),
        text(label).font(SEMI).color(color)
    ]
    .spacing(8)
    .width(Length::Fill)
    .align_x(Alignment::Center);
    button(face)
        .width(Length::Fill)
        .padding([18, 8])
        .on_press(AddMsg::Choose(kind).into())
        .style(move |t, status| {
            let mut style = theme::secondary(t, status);
            if on {
                style.border.color = theme::t().text_muted;
                style.border.width = 2.0;
            }
            style
        })
        .into()
}

fn body(app: &App) -> Vec<El<'_>> {
    let a = &app.add_device;
    let ui = &app.approval;
    match a.step {
        Step::Choose => vec![
            row![
                choice(app, icons::MOBILE, "Phone", Kind::Phone),
                choice(app, icons::COMPUTER, "Computer", Kind::Computer),
            ]
            .spacing(12)
            .into(),
        ],
        Step::Open => vec![
            line("Choose \"Enter a code from my other device\"."),
            main_button(app, "Next", Some(AddMsg::Next.into())),
        ],
        Step::Approve => {
            let session = a.session.clone().unwrap_or_default();
            let mut out = match ui.codes.get(&session) {
                Some(code) => vec![
                    line("Check that the new device shows the same code."),
                    text(spaced(code)).size(30).font(BOLD).into(),
                    main_button(
                        app,
                        "It matches, approve",
                        (!ui.busy).then(|| Msg::Approval(ApprovalMsg::Approve(session.clone()))),
                    ),
                ],
                None => vec![
                    line("Then it can read your messages."),
                    main_button(
                        app,
                        if ui.comparing.is_some() {
                            "Waiting for the new device..."
                        } else {
                            "Approve"
                        },
                        (!ui.busy && ui.comparing.is_none())
                            .then(|| Msg::Approval(ApprovalMsg::Compare(session.clone()))),
                    ),
                ],
            };
            out.push(
                button(text("This wasn't me").size(13).color(theme::t().danger))
                    .on_press_maybe((!ui.busy).then_some(AddMsg::NotMe.into()))
                    .style(theme::flat(false, 6.0))
                    .into(),
            );
            out
        }
        Step::Done => vec![main_button(app, "Close", Some(Msg::CloseDialog))],
        Step::Scan | Step::Code => code_body(app),
    }
}

fn line_of<'a>(s: String) -> El<'a> {
    text(s).size(14).width(Length::Fill).center().into()
}

/// The server of the own account, as the new device wants it.
fn own_server(app: &App) -> Option<&str> {
    server_of(&app.chat.as_ref()?.me.handle)
}

fn server_of(address: &str) -> Option<&str> {
    address.rsplit_once('@').map(|(_, server)| server)
}

/// The QR code or the code, and what can be in its place.
fn code_body(app: &App) -> Vec<El<'_>> {
    let a = &app.add_device;
    let t = theme::t();
    let again = AddMsg::NewCode.into();
    if a.busy {
        return vec![line("Confirm in your browser to make the code.")];
    }
    if let Some(e) = &a.error {
        return vec![
            text(e.as_str())
                .size(13)
                .color(t.danger)
                .width(Length::Fill)
                .center()
                .into(),
            main_button(app, "Try again", Some(again)),
        ];
    }
    if a.expired {
        return vec![
            line("This code has run out."),
            main_button(app, "New code", Some(again)),
        ];
    }
    let Some(shown) = &a.link else {
        return Vec::new();
    };
    let mut out: Vec<El<'_>> = vec![
        text(SHARE_WARNING)
            .size(13)
            .color(t.warning)
            .width(Length::Fill)
            .center()
            .into(),
    ];
    if a.step == Step::Scan {
        if let Some(qr) = &shown.qr {
            out.push(
                container(
                    image(qr.clone())
                        .content_fit(ContentFit::Contain)
                        .width(220)
                        .height(220),
                )
                .padding(4)
                .into(),
            );
        }
    } else {
        let url = shown.link.url.clone();
        let copied = app.copied.as_ref() == Some(&url);
        out.push(text(shown.link.code.as_str()).size(30).font(BOLD).into());
        // The new device asks for it.
        if let Some(server) = own_server(app) {
            out.push(line_of(format!("Server: {server}")));
        }
        out.push(main_button(
            app,
            if copied { "Copied" } else { "Copy link" },
            Some(Msg::CopyText(url)),
        ));
    }
    out.push(
        text("Waiting for the new device...")
            .size(12)
            .color(t.text_muted)
            .into(),
    );
    out
}

pub(crate) fn dialog(app: &App) -> El<'_> {
    let a = &app.add_device;
    let back = matches!(a.step, Step::Scan | Step::Open | Step::Code).then(|| AddMsg::Back.into());
    let title = row![
        text("Add a device").size(20).font(SERIF),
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
    crate::view::modal(
        Column::new()
            .push(title)
            .push(crate::view::stepper::step(
                a.step.number(),
                3,
                a.step.heading(),
                back,
                body(app),
            ))
            .spacing(10)
            .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::server_of;

    #[test]
    fn the_server_is_what_follows_the_last_at() {
        assert_eq!(server_of("ann@chat.example"), Some("chat.example"));
        assert_eq!(server_of("ann"), None);
    }
}
