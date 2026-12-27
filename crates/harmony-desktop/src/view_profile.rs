// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The profile page and the persona choice (harmony-chat §2.11). State and messages are in
//! [`crate::app`]; the pictures come from the image cache like every other avatar.

use iced::widget::{Column, button, column, container, image, row, scrollable, space, text};
use iced::{Alignment, Color, ContentFit, Length};

use std::borrow::Cow;

use crate::app::{App, Dialog, Msg, PersonaFor, ProfilePage};
use crate::backend::{PersonaInfo, PersonaMark, ProfileView, User};
use crate::state::{Chat, civil_from_days, day_number};
use crate::theme;
use crate::view::{El, SEMI, SERIF, avatar, modal, muted};

/// A small label next to a name: `BOT`, or the persona's ID.
pub fn chip<'a>(label: impl text::IntoFragment<'a>, accent: Color) -> El<'a> {
    container(
        text(label)
            .size(10)
            .font(SEMI)
            .color(theme::t().text_on_accent),
    )
    .padding([1, 5])
    .style(theme::round(accent, 4.0))
    .into()
}

fn date(ms: i64, offset: i32) -> String {
    let (y, m, d) = civil_from_days(day_number(ms, offset));
    format!("{y}-{m:02}-{d:02}")
}

/// Corner radius of the profile banner.
const BANNER_RADIUS: f32 = 16.0;
const BANNER_HEIGHT: f32 = 110.0;
/// The widest the banner gets: in the dialog, a little narrower in the popout.
const BANNER_WIDTH: f32 = 372.0;

/// What the profile page says about a persona. Whose account it is shows by its address (core
/// §8.1); the account's own name only to its owner.
fn persona_note(mark: &PersonaMark, address: &str, own: bool) -> String {
    if own {
        format!(
            "Here this is a persona of {} (the account {address}).",
            mark.root_name
        )
    } else {
        format!("Here this is a persona of the account {address}.")
    }
}

/// The page of somebody who is not in the place any more, named as `user`. With `masked`, nothing
/// else of the account's profile goes with it.
fn seen_as(view: &ProfileView, user: User, masked: bool) -> ProfileView {
    let mut view = view.clone();
    view.user = user;
    if masked {
        view.banner = None;
        view.bio = None;
        view.created = None;
    }
    view
}

pub fn profile<'a>(app: &'a App, chat: &'a Chat, page: &'a ProfilePage) -> El<'a> {
    let accent = theme::accent(app.accent);
    let nav = chat.scope_nav(&page.scope);
    // Somebody who has left shows as the place last saw them, whatever the server still says.
    let gone = chat.gone_as(&nav, &page.user);
    let view = page.view.as_ref().map(|v| match &gone {
        Some((user, masked)) => Cow::Owned(seen_as(v, user.clone(), *masked)),
        None => Cow::Borrowed(v),
    });
    let known = view
        .as_ref()
        .map(|v| v.user.clone())
        .or_else(|| gone.as_ref().map(|(u, _)| u.clone()))
        .or_else(|| {
            chat.user_in(&nav, &page.user)
                .map(std::borrow::Cow::into_owned)
        });
    let Some(user) = known else {
        return popout(page.at, muted("Loading...").into());
    };
    let v: Option<&ProfileView> = view.as_deref();
    let banner: El<'_> = match v
        .and_then(|v| v.banner.as_ref())
        .and_then(|id| app.images.at(id, BANNER_WIDTH, BANNER_HEIGHT))
    {
        Some(h) => image(h.clone())
            .width(Length::Fill)
            .height(BANNER_HEIGHT)
            .content_fit(ContentFit::Cover)
            .border_radius(BANNER_RADIUS)
            .into(),
        None => container(space::horizontal())
            .width(Length::Fill)
            .height(BANNER_HEIGHT)
            // No banner: a calm wash of the accent colour, in both themes.
            .style(theme::round(theme::with_alpha(accent, 0.55), BANNER_RADIUS))
            .into(),
    };
    let pic = user
        .avatar
        .as_ref()
        .and_then(|id| app.images.at(id, 64.0, 64.0));
    let mut name_row = row![text(user.name.clone()).size(20).font(SERIF)]
        .spacing(8)
        .align_y(Alignment::Center);
    if user.bot {
        name_row = name_row.push(chip("BOT", accent));
    }
    // A persona that could not be checked has no name of its own to show.
    let persona = user.persona.as_ref().filter(|p| !p.pid.is_empty());
    if let Some(p) = persona {
        name_row = name_row.push(chip(format!("persona {}", p.pid), accent));
    }
    let mut col = Column::new().spacing(10);
    col = col.push(banner);
    col = col.push(
        row![
            avatar(
                pic,
                &user.name,
                &crate::state::colour_seed(&user),
                64.0,
                Some(chat.presence_of(&user.id))
            ),
            column![name_row, muted(user.handle.clone()),].spacing(2),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    );
    if let Some(p) = persona {
        col = col.push(
            container(
                column![
                    text("A persona").font(SEMI).size(13),
                    muted(persona_note(p, &user.handle, user.id == chat.me.id)),
                ]
                .spacing(2),
            )
            .padding(10)
            .width(Length::Fill)
            .style(theme::chip),
        );
    }
    if let Some(c) = user.status.custom_at(app.now) {
        let line = match &c.emoji {
            Some(e) => format!("{} {}", e.glyph(), c.text),
            None => c.text.clone(),
        };
        col = col.push(crate::view::rich(
            chat,
            line.trim(),
            13.0,
            theme::t().text_muted,
            accent,
        ));
    }
    if let Some(a) = &user.status.activity {
        col = col.push(muted(a.line()));
    }
    if let Some(bio) = v.and_then(|v| v.bio.as_ref()).filter(|b| !b.is_empty()) {
        // Markdown, like a message (chat spec §2.11.1); spoilers reveal per profile.
        let key = crate::backend::MessageId::new(format!("bio:{}", user.id.0));
        let ctx = crate::mdview::Ctx {
            chat,
            nav: chat.scope_nav(&page.scope),
            images: &app.images,
            message: &key,
            revealed: &app.revealed,
            size: 14.0,
            color: theme::t().text,
            accent,
        };
        // Its own panel, so it doesn't read as one more line of the facts below.
        col = col.push(
            container(crate::select::area::area(
                &app.marking,
                key.0.clone(),
                false,
                |_| None,
                crate::mdview::render(&ctx, bio),
            ))
            .padding([10, 12])
            .width(Length::Fill)
            .style(theme::chip),
        );
    }
    if let Some(v) = v {
        col = col.push(muted(format!("Server: {}", v.server)));
        if let Some(j) = v.joined {
            col = col.push(muted(format!(
                "Joined this community on {}",
                date(j, app.tz_offset_min)
            )));
        }
        if let Some(c) = v.created {
            col = col.push(muted(format!(
                "Account made on {}",
                date(c, app.tz_offset_min)
            )));
        }
        if !v.roles.is_empty() {
            let mut roles = Column::new().spacing(2);
            roles = roles.push(text("Roles").font(SEMI).size(13));
            let mut line = iced::widget::Row::new().spacing(6);
            for r in &v.roles {
                let [rr, gg, bb] = r.color.unwrap_or([0x99, 0xaa, 0xb5]);
                line = line.push(chip(r.name.clone(), Color::from_rgb8(rr, gg, bb)));
            }
            col = col.push(roles.push(line.wrap()));
        }
        if !v.mutual.is_empty() {
            // Each one opens that community.
            let mut links = iced::widget::Row::new().spacing(4);
            for c in &v.mutual {
                links = links.push(
                    button(text(c.name.clone()).size(13).color(theme::t().text_link))
                        .padding([2, 6])
                        .on_press(Msg::ProfileCommunity(c.id.clone()))
                        .style(theme::flat(false, 6.0)),
                );
            }
            col = col.push(
                column![
                    text(format!("Communities in common ({})", v.mutual.len()))
                        .font(SEMI)
                        .size(13),
                    links.wrap(),
                ]
                .spacing(2),
            );
        }
        if let Some(n) = &v.note {
            col = col.push(text(n.clone()).size(12).color(theme::t().warning));
        }
    } else if let Some(e) = &page.error {
        col = col.push(text(e.clone()).size(13).color(theme::t().danger));
    } else {
        col = col.push(muted("Loading the full profile..."));
    }
    let may_manage_roles = page.view.is_some()
        && page
            .scope
            .community
            .as_ref()
            .and_then(|c| chat.detail(c))
            .is_some_and(|d| d.perms.manage_roles);
    if may_manage_roles {
        col = col.push(crate::view_roles::member_roles(app, page.roles.as_ref()));
    }
    if chat.me.id == page.user {
        col = col.push(
            column![
                text("Status").font(SEMI).size(13),
                crate::view::settings::presence_picker(chat.choice).wrap(),
                button(text("Set custom status").size(13))
                    .padding([6, 12])
                    .on_press(Msg::OpenStatus)
                    .style(theme::secondary),
            ]
            .spacing(4),
        );
    }
    let mut actions = row![space::horizontal()].spacing(8);
    if chat.me.id == page.user {
        actions = actions.push(
            button(text("Edit bio"))
                .padding([8, 14])
                .on_press(Msg::EditBio)
                .style(theme::secondary),
        );
    } else {
        if !chat.is_blocked(&page.user) {
            actions = actions.push(
                button(text("Message").font(SEMI))
                    .padding([8, 18])
                    .on_press(Msg::OpenDm(page.user.clone()))
                    .style(theme::primary(accent)),
            );
        }
        let (label, msg) = if chat.is_blocked(&page.user) {
            (
                "Unblock",
                crate::wayout::BlockMsg::Unblock(page.user.clone()),
            )
        } else {
            (
                "Block",
                crate::wayout::BlockMsg::Ask(page.user.clone(), chat.scope_nav(&page.scope)),
            )
        };
        actions = actions.push(
            button(text(label))
                .padding([8, 14])
                .on_press(msg.into())
                .style(theme::secondary),
        );
    }
    actions = actions.push(
        button(text("Close"))
            .padding([8, 14])
            .on_press(Msg::CloseDialog)
            .style(theme::flat(false, 8.0)),
    );
    popout(page.at, col.push(actions).into())
}

/// The profile as a card beside where it was opened, or in the middle when it wasn't opened by a
/// click. A click outside closes it, as with a dialog, but nothing behind it is dimmed.
fn popout<'a>(at: Option<iced::Point>, content: El<'a>) -> El<'a> {
    const WIDTH: f32 = 380.0;
    let Some(at) = at else {
        return modal(content);
    };
    let (left, top, bottom, max_height) =
        crate::pointer::place(at, WIDTH, crate::pointer::window());
    let card = container(scrollable(container(content).padding(20)))
        .width(WIDTH)
        .max_height(max_height)
        .style(theme::card);
    iced::widget::opaque(
        iced::widget::mouse_area(
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(iced::Padding {
                    left,
                    top,
                    bottom,
                    right: 0.0,
                })
                .align_y(if top > 0.0 {
                    iced::alignment::Vertical::Top
                } else {
                    iced::alignment::Vertical::Bottom
                }),
        )
        .on_press(Msg::CloseDialog),
    )
}

/// "Which identity?": the root and each persona, as a list to choose from.
pub fn choose<'a>(
    app: &'a App,
    purpose: &'a PersonaFor,
    personas: &'a [PersonaInfo],
    selected: Option<&'a str>,
    form: &'a crate::app::Form,
) -> El<'a> {
    let accent = theme::accent(app.accent);
    let (title, label) = match purpose {
        PersonaFor::Join(_) => ("Join as", "Join"),
        PersonaFor::Create(..) => ("Create as", "Create"),
        PersonaFor::OpenDm(_) | PersonaFor::Write(..) => ("Message as", "Open"),
        PersonaFor::Community(_) | PersonaFor::Dm(_) => ("Show as", "Use"),
    };
    let option = |pid: Option<&'a str>, name: String, sub: String| {
        let on = pid == selected;
        button(
            row![
                text(if on { "●" } else { "○" }).color(accent),
                column![text(name), muted(sub)].spacing(1),
            ]
            .spacing(10),
        )
        .width(Length::Fill)
        .padding([6, 10])
        .on_press(Msg::PickPersona(pid.map(str::to_owned)))
        .style(theme::flat(on, 6.0))
    };
    let mut list = Column::new().spacing(4);
    list = list.push(option(
        None,
        "Your account".to_owned(),
        "Your own name and picture".to_owned(),
    ));
    for p in personas {
        list = list.push(option(
            Some(p.pid.as_str()),
            p.display_name.clone().unwrap_or_else(|| p.pid.clone()),
            format!("persona {}", p.pid),
        ));
    }
    let mut ok = button(text(if form.busy { "Working..." } else { label }).font(SEMI))
        .padding([8, 18])
        .style(theme::primary(accent));
    if !form.busy {
        ok = ok.on_press(Msg::DialogSubmit);
    }
    let mut c = column![
        text(title).size(20).font(SERIF),
        muted("People see the identity you choose here. The others stay unseen."),
        list,
    ]
    .spacing(12);
    if let Some(e) = &form.error {
        c = c.push(text(e.clone()).size(13).color(theme::t().danger));
    }
    c = c.push(
        row![
            space::horizontal(),
            button(text("Cancel"))
                .padding([8, 14])
                .on_press(Msg::CloseDialog)
                .style(theme::flat(false, 8.0)),
            ok
        ]
        .spacing(8),
    );
    modal(c.into())
}

/// The editor of the bio, or of a persona's name and bio.
pub fn edit<'a>(app: &'a App, d: &'a Dialog) -> Option<El<'a>> {
    let accent = theme::accent(app.accent);
    let field = |ph: &'a str, v: &'a str, n: usize, main: bool| {
        let mut i = iced::widget::text_input(ph, v)
            .on_input(move |s| Msg::DialogInput(n, s))
            .on_submit(Msg::DialogSubmit)
            .padding(10)
            .style(theme::input(accent));
        if main {
            i = i.id("dialog-input");
        }
        i
    };
    let (title, hint, f, fields): (String, &str, &crate::app::Form, Vec<El<'a>>) = match d {
        Dialog::Bio(f) => {
            let used = app.bio_editor.text().trim_end().chars().count();
            let editor = iced::widget::text_editor(&app.bio_editor)
                .id("dialog-input")
                .placeholder("Tell people about yourself")
                .on_action(Msg::BioEdit)
                .height(140)
                .padding(10)
                .style(theme::editor(accent));
            (
                "Your bio".into(),
                "Shown on your profile. Enter starts a new line; Markdown works (**bold**, *italic*, links).",
                f,
                vec![
                    editor.into(),
                    muted(format!("{used} / 256")).size(11).into(),
                ],
            )
        }
        Dialog::EditPersona(pid, f) => (
            format!("Edit persona {pid}"),
            "Places that show this persona get the change.",
            f,
            vec![
                field("Display name", &f.a, 0, true).into(),
                field("Bio", &f.b, 1, false).into(),
            ],
        ),
        _ => return None,
    };
    let mut ok = button(text(if f.busy { "Working..." } else { "Save" }).font(SEMI))
        .padding([8, 18])
        .style(theme::primary(accent));
    if !f.busy {
        ok = ok.on_press(Msg::DialogSubmit);
    }
    let mut c = column![text(title).size(20).font(SERIF), muted(hint)].spacing(12);
    for x in fields {
        c = c.push(x);
    }
    if let Some(e) = &f.error {
        c = c.push(text(e.clone()).size(13).color(theme::t().danger));
    }
    c = c.push(
        row![
            space::horizontal(),
            button(text("Cancel"))
                .padding([8, 14])
                .on_press(Msg::CloseDialog)
                .style(theme::flat(false, 8.0)),
            ok
        ]
        .spacing(8),
    );
    Some(modal(c.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn somebody_elses_persona_does_not_name_the_account() {
        let mark = PersonaMark {
            pid: "work".into(),
            root_name: "Ada Lovelace".into(),
            root_avatar: None,
        };
        assert!(!persona_note(&mark, "ada@x.org", false).contains("Lovelace"));
        assert!(persona_note(&mark, "ada@x.org", false).contains("ada@x.org"));
        assert!(persona_note(&mark, "ada@x.org", true).contains("Ada Lovelace"));
    }
}
