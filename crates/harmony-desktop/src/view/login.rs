// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The sign-in screen: server, invite and code flows.

use crate::app::resume::ResumeMsg;
use iced::widget::{button, center, column, container, row, space, svg, text, text_input};
use iced::{Alignment, Color, Length};

use crate::app::{App, CodeStep, Login, Msg};
use crate::theme::{self, ThemeMode};

use super::*;

/// The logo with the wordmark, in the colours of the theme in use.
pub(super) fn lockup<'a>() -> El<'a> {
    let art: &'static [u8] = match theme::mode() {
        ThemeMode::Dark => include_bytes!("../../assets/brand/lockup.svg"),
        ThemeMode::Light => include_bytes!("../../assets/brand/lockup-light.svg"),
    };
    svg(svg::Handle::from_memory(art)).width(240).into()
}

/// A second app on the same data folder: only one may write the encryption state.
pub(super) fn already_running<'a>(accent: Color) -> El<'a> {
    let close = button(center(text("Close").font(SEMI)))
        .width(Length::Fill)
        .height(42)
        .on_press(Msg::Quit)
        .style(theme::primary(accent));
    let form = column![
        lockup(),
        text("Harmony is already running").size(18).font(SEMI),
        muted("Use the window that is open."),
        space::vertical().height(8),
        close,
    ]
    .spacing(12)
    .align_x(Alignment::Center);
    center(
        container(form.width(340))
            .padding(32)
            .style(theme::inline_card),
    )
    .into()
}

pub(super) fn login<'a>(app: &'a App, l: &'a Login, accent: Color) -> El<'a> {
    if l.code_step != CodeStep::Closed {
        return login_code_steps(l, accent);
    }
    let mut form = column![
        lockup(),
        text("Chat with your communities and friends.").color(theme::t().text_muted),
        space::vertical().height(8),
    ]
    .spacing(6)
    .align_x(Alignment::Center);
    form = form.push(server_field(l, (!l.busy).then_some(Msg::SignIn), accent));
    let mut sign_in = button(center(
        text(if l.checking {
            "Checking the server..."
        } else if l.busy {
            "Waiting for your browser..."
        } else {
            "Sign in"
        })
        .font(SEMI),
    ))
    .width(Length::Fill)
    .height(42)
    .style(theme::primary(accent));
    if !l.busy {
        sign_in = sign_in.on_press(Msg::SignIn);
    }
    form = form.push(sign_in);
    if l.busy {
        form = form.push(
            button(text("Cancel").size(13))
                .on_press(Msg::SignInCancel)
                .style(theme::secondary),
        );
    }
    if let Some(e) = &l.error {
        form = form.push(text(e.as_str()).size(13).color(theme::t().danger));
    }
    if l.resume.locked {
        form = locked_store(form, l);
    }
    if let Some(note) = l.sign_in_again_note() {
        form = form.push(muted(note));
    }
    if let Some(note) = l.unsent_note() {
        form = form.push(muted(note));
        form = form.push(
            button(text("Copy unsent messages").size(13))
                .on_press(Msg::CopyUnsent)
                .style(theme::secondary),
        );
    }
    if l.busy && !l.checking {
        form = form.push(muted(
            "Finish signing in with your browser, then come back here.",
        ));
    }
    form = form.push(crate::view_automation::other_device_button(l.busy));
    form = form.push(login_invite(app, l, accent));
    form = form.push(login_code());
    center(
        container(form.spacing(12).width(340))
            .padding(32)
            .style(theme::inline_card),
    )
    .into()
}

/// A key store that holds the saved session shut: ask again, or give the session up.
fn locked_store<'a>(
    mut form: iced::widget::Column<'a, Msg>,
    l: &'a Login,
) -> iced::widget::Column<'a, Msg> {
    let small = |words, msg: Option<ResumeMsg>| {
        button(text(words).size(13))
            .on_press_maybe(msg.map(Msg::from))
            .style(theme::secondary)
    };
    // While it is being tried by itself there is nothing to press for that.
    if l.resume.retry.is_none() {
        let again = (!l.resume.unlocking).then_some(ResumeMsg::Unlock);
        form = form.push(small("Try again", again));
    }
    if l.resume.giving_up {
        let buttons = row![
            small("Continue", Some(ResumeMsg::GiveUpConfirmed)),
            small("Cancel", Some(ResumeMsg::GiveUp(false))),
        ]
        .spacing(8);
        form.push(muted(crate::app::resume::GIVE_UP_WARNING))
            .push(buttons)
    } else {
        form.push(small(
            "Sign in without the old session",
            Some(ResumeMsg::GiveUp(true)),
        ))
    }
}

/// The server's address; Enter does `submit`. Without `submit` it cannot be changed now.
fn server_field(l: &Login, submit: Option<Msg>, accent: Color) -> El<'_> {
    let mut server = text_input("chat.example.org", &l.server)
        .id("login-server")
        .padding(10)
        .style(theme::input(accent));
    if let Some(submit) = submit {
        server = server.on_input(Msg::ServerInput).on_submit(submit);
    }
    column![text("Your server").size(13), server]
        .spacing(4)
        .into()
}

/// "Enter a code from my other device": the code or link made in Settings → Account of a
/// signed-in device. The browser opens the link first, then the user continues here.
fn login_code<'a>() -> El<'a> {
    button(text("Enter a code from my other device").size(13))
        .on_press(Msg::LoginCodeToggle)
        .style(theme::flat(false, 6.0))
        .into()
}

/// One step at a time: the code, then what is left to do in the browser.
fn login_code_steps(l: &Login, accent: Color) -> El<'_> {
    let line = |s: &'static str| -> El<'_> { text(s).size(14).width(Length::Fill).center().into() };
    let error = l
        .error
        .as_ref()
        .map(|e| -> El<'_> { text(e.as_str()).size(13).color(theme::t().danger).into() });
    let mut body = Vec::new();
    let step = if l.code_step == CodeStep::Opened {
        body.push(line("When it says you can sign in, come back."));
        let mut go = button(center(
            text(if l.busy {
                "Waiting for your browser..."
            } else {
                "Sign in"
            })
            .font(SEMI),
        ))
        .width(Length::Fill)
        .height(38)
        .style(theme::primary(accent));
        if !l.busy {
            go = go.on_press(Msg::LoginCodeContinue);
        }
        body.push(go.into());
        body.extend(error);
        if l.busy {
            body.push(
                button(text("Cancel").size(13))
                    .on_press(Msg::SignInCancel)
                    .style(theme::secondary)
                    .into(),
            );
        }
        let back = (!l.busy).then(|| Msg::LoginCodeInput(l.code_input.clone()));
        crate::view::stepper::step(2, 2, "Finish in your browser", back, body)
    } else {
        body.push(line("There: Settings, Add a device."));
        // Whoever comes straight here has not named a server yet.
        let ready = l.code_step != CodeStep::Opening;
        body.push(server_field(l, ready.then_some(Msg::LoginCodeOpen), accent));
        let mut field = text_input("Paste the code or link", &l.code_input)
            .id("login-code")
            .padding(10)
            .style(theme::input(accent));
        if ready {
            field = field
                .on_input(Msg::LoginCodeInput)
                .on_submit(Msg::LoginCodeOpen);
        }
        body.push(column![text("Code").size(13), field].spacing(4).into());
        let mut open = button(center(
            text(if l.code_step == CodeStep::Opening {
                "Opening..."
            } else {
                "Open"
            })
            .font(SEMI),
        ))
        .width(Length::Fill)
        .height(38)
        .style(theme::primary(accent));
        if l.code_step == CodeStep::Entering && !l.code_input.trim().is_empty() {
            open = open.on_press(Msg::LoginCodeOpen);
        }
        body.push(open.into());
        body.extend(error);
        crate::view::stepper::step(
            1,
            2,
            "Enter a code from my other device",
            Some(Msg::LoginCodeToggle),
            body,
        )
    };
    center(
        container(
            column![lockup(), step]
                .spacing(12)
                .width(340)
                .align_x(Alignment::Center),
        )
        .padding(32)
        .style(theme::inline_card),
    )
    .into()
}

/// "Join with an invite" below the sign-in button: paste a link, see what it is for, then
/// sign in (and join), or create an account first where the server allows it.
pub(super) fn login_invite<'a>(app: &'a App, l: &'a Login, accent: Color) -> El<'a> {
    let toggle = button(
        text(if l.invite_open {
            "Hide the invite"
        } else {
            "Join with an invite"
        })
        .size(13),
    )
    .on_press(Msg::LoginInviteToggle)
    .style(theme::flat(l.invite_open, 6.0));
    let mut col = column![toggle].spacing(10).align_x(Alignment::Center);
    if !l.invite_open {
        return col.into();
    }
    col = col.push(muted("Paste an invite link or code."));
    col = col.push(
        text_input("https://chat.example.org/invite/...", &l.invite_input)
            .on_input(Msg::LoginInviteInput)
            .on_submit(Msg::LoginInviteCheck)
            .padding(10)
            .style(theme::input(accent)),
    );
    let Some(info) = &l.invite else {
        let mut check = button(center(
            text(if l.invite_busy {
                "Looking..."
            } else {
                "Look at the invite"
            })
            .font(SEMI),
        ))
        .width(Length::Fill)
        .height(38)
        .style(theme::secondary);
        if !l.invite_busy && !l.invite_input.trim().is_empty() {
            check = check.on_press(Msg::LoginInviteCheck);
        }
        return col.push(check).into();
    };
    let words = column![
        text(if info.dm { "Chat with" } else { "Join" })
            .size(12)
            .color(theme::t().text_muted),
        text(info.title.as_str()).size(18).font(BOLD),
        muted(info.detail.as_str()),
    ]
    .spacing(2);
    let mut card = row![].spacing(12).align_y(Alignment::Center);
    if !info.dm {
        let pic = app.images.at(&info.page_url, 48.0, 48.0);
        card = card.push(avatar(pic, &info.title, &info.page_url, 48.0, None));
    }
    col = col.push(
        container(card.push(words))
            .padding(12)
            .width(Length::Fill)
            .style(theme::chip),
    );
    if info.signup_available {
        col = col
            .push(
                button(center(text("Create an account").font(SEMI)))
                    .width(Length::Fill)
                    .height(38)
                    .on_press(Msg::LoginInviteSignup)
                    .style(theme::secondary),
            )
            .push(muted(
                "No account on this server yet? Create one in your browser first.",
            ));
    }
    if let Some(note) = &l.note {
        col = col.push(text(note.as_str()).size(13));
    }
    if !l.busy {
        col = col.push(
            button(center(text("Sign in and join").font(SEMI)))
                .width(Length::Fill)
                .height(42)
                .on_press(Msg::SignIn)
                .style(theme::primary(accent)),
        );
    }
    col.into()
}
