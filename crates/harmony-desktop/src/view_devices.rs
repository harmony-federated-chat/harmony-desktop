// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widgets of signed-out and lost devices and of the key backup after a loss: the dialogs,
//! the reminder, the parts of Settings, Sessions and Security, and the signed-out screen. State
//! and messages: [`crate::devices`].

use iced::widget::{
    Column, button, center, checkbox, column, container, row, scrollable, space, text, text_input,
};
use iced::{Alignment, Length};

use crate::app::{App, Confirm, Dialog, Form, Login, Msg};
use crate::devices::{
    DevicesMsg as M, PENDING_TEXT, SignOutUi, Step, backup_after_loss, date, key_text,
    old_backup_lines, report_label, signed_out_text, still_signed_in,
};
use crate::theme;
use crate::view::{BOLD, El, SEMI, SERIF, modal, muted};

const WORKING: &str = "Working... If your browser opens, confirm it is you there.";

fn msg(m: M) -> Msg {
    Msg::Devices(m)
}

/// A full-width button of a dialog's column of choices.
fn choice<'a>(
    label: impl text::IntoFragment<'a>,
    on: Option<M>,
    style: impl Fn(&iced::Theme, button::Status) -> button::Style + 'a,
) -> El<'a> {
    button(center(text(label).size(13).font(SEMI)))
        .width(Length::Fill)
        .height(36)
        .on_press_maybe(on.map(msg))
        .style(style)
        .into()
}

fn error(e: Option<&str>) -> Option<El<'_>> {
    e.map(|e| text(e).size(13).color(theme::t().danger).into())
}

/// "Sign out" at another device.
pub fn sign_out(app: &App) -> El<'_> {
    let Some(flow) = &app.devices.sign_out else {
        return space().into();
    };
    let title = match flow.step {
        Step::Ask => format!("Sign out {}?", flow.target.device),
        Step::Yours => "Are these yours?".to_owned(),
        Step::Result => "Signed out".to_owned(),
    };
    let mut col = column![text(title).size(20).font(SERIF)].spacing(12);
    col = match flow.step {
        Step::Ask => ask(app, col, flow),
        Step::Yours => yours(app, col, flow),
        Step::Result => result(app, col, flow),
    };
    if flow.busy && flow.step != Step::Result {
        col = col.push(muted(WORKING));
    }
    col = col.extend(error(flow.error.as_deref()));
    modal(col.into())
}

fn ask<'a>(app: &App, col: Column<'a, Msg>, flow: &'a SignOutUi) -> Column<'a, Msg> {
    let accent = theme::accent(app.accent);
    let idle = !flow.busy && !app.devices.target_unknown();
    col.push(text("Do you still have this device?"))
        .push(muted(
            "If it is lost, you may be asked to sign in again, to make sure it is you.",
        ))
        .push(choice(
            "Yes, just sign it out",
            idle.then_some(M::Just),
            theme::primary(accent),
        ))
        .push(choice(
            "It is lost, stolen or not mine",
            idle.then_some(M::Lost),
            theme::danger,
        ))
        .push(choice(
            "Cancel",
            (idle || flow.confirming).then_some(M::Cancel),
            theme::secondary,
        ))
}

fn yours<'a>(app: &App, col: Column<'a, Msg>, flow: &'a SignOutUi) -> Column<'a, Msg> {
    let idle = !flow.busy;
    let mut list = Column::new().spacing(10);
    for y in &flow.yours {
        let session = y.session.clone();
        list = list.push(
            column![
                checkbox(flow.keep.contains(&y.session))
                    .label(y.name.as_str())
                    .on_toggle_maybe(idle.then_some(move |on| msg(M::Keep(session.clone(), on)))),
                muted(format!(
                    "Approved {}",
                    date(y.approved_at, app.tz_offset_min, true)
                )),
            ]
            .spacing(2),
        );
    }
    col.push(muted(
        "These were approved from that device. Tick the ones you know. The ones you don't tick are signed out too.",
    ))
    .push(container(scrollable(list).height(Length::Shrink)).max_height(240))
    .push(muted(
        "You may be asked to sign in again, to make sure it is you.",
    ))
    .push(choice(
        report_label(flow),
        idle.then_some(M::Report),
        theme::danger,
    ))
    .push(choice(
        "Cancel",
        (idle || flow.confirming).then_some(M::Cancel),
        theme::secondary,
    ))
}

fn result<'a>(app: &App, col: Column<'a, Msg>, flow: &'a SignOutUi) -> Column<'a, Msg> {
    let accent = theme::accent(app.accent);
    let Some(report) = &flow.report else {
        return col;
    };
    let idle = !flow.busy && !app.devices.replacing;
    let count = report.sessions.len();
    let mut col = col.push(text(if count == 1 {
        "1 device is signed out.".to_owned()
    } else {
        format!("{count} devices are signed out.")
    }));
    for name in still_signed_in(flow) {
        col = col.push(
            text(format!(
                "{name} is still signed in. Sign it out from the list."
            ))
            .size(13)
            .color(theme::t().danger),
        );
    }
    if let Some(key) = key_text(report.key, true) {
        col = col.push(text(key).size(13).color(theme::t().danger));
    }
    let (backup, offer) = backup_after_loss(report);
    if !backup.is_empty() {
        let risk = matches!(
            report.backup,
            crate::backend::LostBackup::Known | crate::backend::LostBackup::Unchecked
        );
        col = col.push(text(backup).size(13).color(if risk {
            theme::t().danger
        } else {
            theme::t().text
        }));
    }
    let offer = offer && app.devices.offers_new_key();
    if report.key == crate::backend::KeyRemoval::Unsupported && app.may_start_fresh() {
        col = col.push(choice(
            "Trust only this device",
            idle.then_some(M::StartFresh),
            theme::danger,
        ));
    }
    if offer {
        col = col.push(choice(
            "Make a new backup key",
            idle.then_some(M::NewKey),
            theme::primary(accent),
        ));
    }
    if flow.confirming {
        col = col
            .push(muted(WORKING))
            .push(choice("Cancel", Some(M::Cancel), theme::secondary));
    }
    let next = if report.backup == crate::backend::LostBackup::NeedsNewWay {
        "Continue"
    } else {
        "Done"
    };
    let done = idle.then_some(M::Done);
    col.push(if offer {
        choice(next, done, theme::secondary)
    } else {
        choice(next, done, theme::primary(accent))
    })
}

/// The step after a loss: a new recovery code, or "Later".
pub fn new_way(app: &App) -> El<'_> {
    let accent = theme::accent(app.accent);
    let way = &app.devices.new_way;
    let mut col = column![
        text("Your backup needs a new recovery code")
            .size(20)
            .font(SERIF)
    ]
    .spacing(12);
    match &way.code {
        Some(code) => {
            col = col
                .push(muted(
                    "Write it down and keep it safe. It is shown only now.",
                ))
                .push(
                    container(text(code.as_str()).size(20).font(BOLD))
                        .padding(14)
                        .width(Length::Fill)
                        .style(theme::chip),
                )
                .push(
                    row![
                        space::horizontal(),
                        button(text(app.copy_label(code)))
                            .padding([8, 18])
                            .on_press(Msg::CopyText(code.clone()))
                            .style(theme::secondary),
                        button(text("I saved it"))
                            .padding([8, 18])
                            .on_press(msg(M::CodeSaved))
                            .style(theme::primary(accent)),
                    ]
                    .spacing(8),
                );
        }
        None => {
            col = col
                .push(muted(
                    "Your old recovery code and passkey now only open your older messages. New ones are kept only on your devices until you make a new way in.",
                ))
                .push(muted(
                    "This app cannot make a passkey for the backup. You can add one in the web app.",
                ))
                .push(choice(
                    if way.busy { "Making it..." } else { "New recovery code" },
                    (!way.busy).then_some(M::MakeCode),
                    theme::primary(accent),
                ))
                .push(choice(
                    "Later",
                    (!way.busy).then_some(M::Later),
                    theme::secondary,
                ));
        }
    }
    col = col.extend(error(way.error.as_deref()));
    modal(col.into())
}

/// A card with a line and its buttons.
fn notice<'a>(line: &'a str, buttons: Vec<El<'a>>, warning: bool) -> El<'a> {
    let mut actions = row![].spacing(8);
    for b in buttons {
        actions = actions.push(b);
    }
    container(column![text(line).size(13), actions.wrap()].spacing(8))
        .padding(14)
        .width(Length::Fill)
        .style(if warning {
            theme::round(theme::with_alpha(theme::t().warning, 0.18), 8.0)
        } else {
            theme::round(theme::t().bg_raised, 8.0)
        })
        .into()
}

/// The window from which a bar's buttons stand beside its line.
const WIDE_BAR: f32 = 760.0;

/// A [`notice`] above the main view: one line where the window is wide enough.
fn wide_notice<'a>(line: &'a str, buttons: Vec<El<'a>>, warning: bool) -> El<'a> {
    if crate::pointer::window().width < WIDE_BAR {
        return notice(line, buttons, warning);
    }
    let actions = buttons
        .into_iter()
        .fold(row![].spacing(8), iced::widget::Row::push);
    container(
        row![text(line).size(13).width(Length::Fill), actions]
            .spacing(12)
            .align_y(Alignment::Center),
    )
    .padding([8, 14])
    .width(Length::Fill)
    .style(theme::round(theme::t().bg_raised, 8.0))
    .into()
}

fn small<'a>(
    label: &'a str,
    on: Option<Msg>,
    style: impl Fn(&iced::Theme, button::Status) -> button::Style + 'a,
) -> El<'a> {
    button(text(label).size(13))
        .padding([6, 12])
        .on_press_maybe(on)
        .style(style)
        .into()
}

const NO_BACKUP: &str = "No key backup. If you lose your devices, you lose your old messages.";

const NEEDS_NEW_WAY: &str =
    "Your backup needs a new recovery code. New messages are kept only on your devices until then.";

/// Above the main view, until it is put off or done.
pub fn reminder(app: &App) -> Option<El<'_>> {
    let accent = theme::accent(app.accent);
    if app.remind_no_backup() {
        let bar = container(wide_notice(
            NO_BACKUP,
            vec![
                small("Set up", Some(msg(M::SetUpBackup)), theme::primary(accent)),
                small("Later", Some(msg(M::PutOffNoBackup)), theme::secondary),
            ],
            false,
        ));
        return Some(bar.padding([8, 12]).into());
    }
    app.devices.remind().then(|| {
        container(wide_notice(
            NEEDS_NEW_WAY,
            vec![
                small(
                    "Set it up",
                    Some(msg(M::OpenNewWay)),
                    theme::primary(accent),
                ),
                small("Later", Some(msg(M::PutOff)), theme::secondary),
            ],
            false,
        ))
        .padding([8, 12])
        .into()
    })
}

/// Settings, Security: what is wrong with the backup, until it is done.
pub fn backup_notices(app: &App) -> Vec<El<'_>> {
    let accent = theme::accent(app.accent);
    let mut out = Vec::new();
    let Some(info) = &app.devices.backup else {
        return out;
    };
    let new_key = || {
        if !app.devices.offers_new_key() {
            return Vec::new();
        }
        let mut buttons = vec![small(
            "Make a new backup key",
            (!app.devices.replacing).then_some(msg(M::NewKey)),
            theme::secondary,
        )];
        if app.devices.replacing {
            buttons.push(small("Cancel", Some(msg(M::Cancel)), theme::secondary));
        }
        buttons
    };
    if app.no_backup() {
        out.push(notice(
            NO_BACKUP,
            vec![small(
                "Set up",
                Some(Msg::OpenDialog(Dialog::Recovery(None, Form::default()))),
                theme::primary(accent),
            )],
            false,
        ));
    }
    if info.needs_new_way {
        out.push(notice(
            NEEDS_NEW_WAY,
            vec![small(
                "Set it up",
                Some(msg(M::OpenNewWay)),
                theme::primary(accent),
            )],
            false,
        ));
    }
    if info.waits_for_key {
        out.push(notice(
            if app.devices.offers_new_key() {
                "The new key for your backup has not arrived on this device yet. Open Harmony on another of your devices. If you have none left, make a new one."
            } else {
                "The new key for your backup has not arrived on this device yet. Open Harmony on another of your devices."
            },
            new_key(),
            true,
        ));
    } else if let Some(warning) = app.devices.risk_notice() {
        out.push(notice(warning, new_key(), true));
    }
    if info.foreign {
        out.push(notice(
            "The backup on the server is not the right one for your account, so nothing is saved to it. Delete it, then make a new recovery code.",
            vec![small(
                "Delete the key backup",
                Some(Msg::OpenDialog(Dialog::Confirm(
                    Confirm::DeleteBackup,
                    Form::default(),
                ))),
                theme::danger,
            )],
            true,
        ));
    }
    out
}

/// Settings, Security: the replaced backups and the old code that opens them.
pub fn old_backups(app: &App) -> Option<El<'_>> {
    let info = app.devices.backup.as_ref().filter(|b| !b.old.is_empty())?;
    let accent = theme::accent(app.accent);
    let offset = app.tz_offset_min;
    let mut col = column![text("Older backups").font(BOLD)].spacing(8);
    for old in &info.old {
        let mut lines = Column::new().spacing(2);
        for line in old_backup_lines(old, offset) {
            lines = lines.push(text(line).size(13));
        }
        col = col.push(
            container(lines)
                .padding(14)
                .width(Length::Fill)
                .style(theme::chip),
        );
    }
    if !app.devices.old_ways.is_empty() {
        let ways: Vec<String> = (app.devices.old_ways.iter())
            .map(|w| {
                format!(
                    "{} added {}",
                    if w.passkey {
                        "a passkey"
                    } else {
                        "a recovery code"
                    },
                    date(w.added_at, offset, true)
                )
            })
            .collect();
        col = col.push(muted(format!("Opened by: {}.", ways.join(", "))));
    }
    // With the backup in use still locked, "Restore from recovery code" takes the old one too.
    let unread = info
        .old
        .iter()
        .any(|o| o.read != Some(crate::backend::OldRead::Read));
    if unread && (info.holds_key || !info.exists) {
        if info.old.iter().any(|o| o.passkey) {
            col = col.push(muted("To open it with your old passkey, use the web app."));
        }
        if info.old.iter().any(|o| o.recovery_code) {
            let ready = !app.devices.opening_old && !app.devices.old_code.trim().is_empty();
            let mut input = text_input("XXXXX-XXXXX-XXXXX-XXXXX-XXXXX", &app.devices.old_code)
                .on_input(|v| msg(M::OldCodeInput(v)))
                .padding(8)
                .style(theme::input(accent));
            if ready {
                input = input.on_submit(msg(M::OpenOld));
            }
            col = col
                .push(text("Old recovery code").size(13).font(SEMI))
                .push(
                    row![
                        input,
                        small(
                            "Open with your old code",
                            ready.then_some(msg(M::OpenOld)),
                            theme::secondary
                        ),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                );
        }
    }
    Some(col.into())
}

/// Settings, Sessions, below the list: for after a loss, from a device that may read.
pub fn start_fresh(app: &App) -> Option<El<'_>> {
    app.may_start_fresh().then(|| {
        column![
            muted("Use this if you think somebody else got into your account."),
            small(
                "Trust only this device",
                Some(msg(M::StartFresh)),
                theme::secondary,
            ),
        ]
        .spacing(8)
        .into()
    })
}

/// Settings, Sessions: devices that are signed out but whose keys still count.
pub fn pending(app: &App) -> Vec<El<'_>> {
    (app.devices.pending.iter())
        .map(|session| {
            container(column![
                text(app.devices.name_of(session)).font(SEMI),
                muted(PENDING_TEXT),
            ])
            .padding(14)
            .width(Length::Fill)
            .style(theme::chip)
            .into()
        })
        .collect()
}

/// The screen of a device that another one signed out.
pub fn signed_out<'a>(app: &'a App, l: &'a Login) -> Option<El<'a>> {
    let by = app.devices.signed_out.as_ref()?;
    let accent = theme::accent(app.accent);
    let mut col = column![
        text("You are signed out").size(26).font(SERIF),
        text(signed_out_text(by, app.tz_offset_min)),
        muted(
            "Signing in again sets this computer up as a new device. To keep reading older messages, then approve it from another of your signed-in devices or enter your recovery code. Without either they cannot be read here any more.",
        ),
    ]
    .spacing(12)
    .max_width(460);
    if let Some(note) = l.unsent_note() {
        col = col.push(muted(note)).push(small(
            "Copy unsent messages",
            Some(Msg::CopyUnsent),
            theme::secondary,
        ));
    }
    col = col.push(choice(
        "Sign in again",
        Some(M::SignInAgain),
        theme::primary(accent),
    ));
    Some(
        container(center(
            container(col)
                .padding(28)
                .max_width(520)
                .style(theme::inline_card),
        ))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::bg(theme::t().bg_main))
        .into(),
    )
}

/// The question before logging out when that would, or may, lose the messages.
pub fn sign_out_risk<'a>(app: &'a App, risk: crate::wayout::LogoutRisk) -> El<'a> {
    use crate::wayout::LogoutRisk;
    let (title, body) = crate::wayout::logout_words(risk).unwrap_or_default();
    let choice = |label: &'a str| button(text(label)).padding([8, 14]);
    modal(
        column![
            text(title).size(20).font(SERIF),
            muted(body),
            row![
                space::horizontal(),
                choice("Cancel")
                    .on_press(Msg::CloseDialog)
                    .style(theme::flat(false, 8.0)),
                choice("Sign out anyway")
                    .on_press(Msg::Devices(M::SignOutAnyway))
                    .style(theme::secondary),
            ]
            .push(match risk {
                LogoutRisk::Unsaved => None,
                LogoutRisk::Unopened => Some(
                    choice("Open the backup")
                        .on_press(Msg::Devices(M::OpenBackup))
                        .style(theme::primary(theme::accent(app.accent))),
                ),
                _ => Some(
                    choice("Make a recovery code")
                        .on_press(Msg::OpenDialog(Dialog::Recovery(None, Form::default())))
                        .style(theme::primary(theme::accent(app.accent))),
                ),
            })
            .spacing(8),
        ]
        .spacing(14)
        .into(),
    )
}
