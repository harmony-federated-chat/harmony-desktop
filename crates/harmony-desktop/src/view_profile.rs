// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The profile page and the persona choice (harmony-chat §2.11). State and messages are in
//! [`crate::app`]; the pictures come from the image cache like every other avatar.

use iced::widget::{
    Column, button, center, column, container, image, mouse_area, opaque, row, scrollable, space,
    stack, text,
};
use iced::{Alignment, Color, ContentFit, Length};

use std::borrow::Cow;

use crate::app::{App, Dialog, Msg, PersonaFor, ProfilePage};
use crate::backend::{
    Community, PersonaInfo, PersonaMark, ProfileView, Role, RoleInfo, RoleSet, User,
};
use crate::roles::MemberRolesMsg;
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

const CARD_WIDTH: f32 = 320.0;
/// Inside the card's border (`theme::card`).
const CARD_RADIUS: f32 = 9.0;
/// The band without a picture, and the banner with one.
const BAND_HEIGHT: f32 = 72.0;
const BANNER_HEIGHT: f32 = 104.0;
const AVATAR: f32 = 80.0;
/// How far the picture reaches up over the banner, and down under it.
const OVERLAP: f32 = 40.0;
const UNDER: f32 = 52.0;
/// The longest role name a chip shows.
const ROLE_NAME: usize = 30;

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

/// The one button under the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainAction {
    EditProfile,
    Message,
    Unblock,
}

/// What is behind "…".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    Status,
    ReportServer,
    Block,
}

/// The rules of the card are the web app's (`logic/profile-card.ts`): the button, and what is
/// behind "…" with its words, dangerous ones last.
#[expect(clippy::fn_params_excessive_bools)]
pub fn card_actions(
    mine: bool,
    blocked: bool,
    has_status: bool,
    foreign: bool,
) -> (MainAction, Vec<(MenuKind, &'static str)>) {
    let report = foreign.then_some((MenuKind::ReportServer, "Report this server"));
    if mine {
        let words = if has_status {
            "Change status"
        } else {
            "Set status"
        };
        (MainAction::EditProfile, vec![(MenuKind::Status, words)])
    } else if blocked {
        (MainAction::Unblock, report.into_iter().collect())
    } else {
        let mut menu: Vec<_> = report.into_iter().collect();
        menu.push((MenuKind::Block, "Block"));
        (MainAction::Message, menu)
    }
}

/// What the card shows of a profile.
pub struct CardFacts<'a> {
    pub joined: Option<i64>,
    pub created: Option<i64>,
    pub mutual: &'a [Community],
}

/// A persona's card (`masked`) tells neither the account's age nor its communities. Its bio and
/// banner are the persona's already. The own profile (`mine`) names no communities in common.
pub fn card_facts(view: &ProfileView, masked: bool, mine: bool) -> CardFacts<'_> {
    CardFacts {
        joined: view.joined,
        created: view.created.filter(|_| !masked),
        mutual: if masked || mine { &[] } else { &view.mutual },
    }
}

/// Role chips shown before the rest is folded away.
pub const ROLE_LIMIT: usize = 8;

/// The roles held, each with whether the user may take it away, and those they may give. `set` is
/// `None` for who may not manage roles (or before it is loaded).
pub fn role_chips<'a>(
    held: &'a [Role],
    set: Option<&'a RoleSet>,
    locked: bool,
) -> (Vec<(&'a Role, bool)>, Vec<&'a RoleInfo>) {
    let set = set.filter(|_| !locked);
    let may = |id| set.is_some_and(|s| s.get(id).is_some_and(|r| s.can_assign(r)));
    let addable = set
        .into_iter()
        .flat_map(|s| s.roles.iter().filter(|r| s.can_assign(r)))
        .filter(|r| !held.iter().any(|h| h.id == r.id))
        .collect();
    (held.iter().map(|r| (r, may(&r.id))).collect(), addable)
}

/// The lines of the bio that show before "Show all".
const BIO_LINES: usize = 3;
/// The height they take.
const BIO_HEIGHT: f32 = 60.0;

/// Whether the bio is longer than the three lines that show of it (an estimate: the text is laid
/// out only when drawn).
pub fn bio_is_long(bio: &str) -> bool {
    // About this many letters fit on a line of the card.
    const LINE: usize = 40;
    let lines: usize = bio
        .trim_end()
        .lines()
        .map(|l| l.chars().count().div_ceil(LINE).max(1))
        .sum();
    lines > BIO_LINES
}

/// What is open on the card.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CardUi {
    pub menu: bool,
    pub adding: bool,
    pub all_bio: bool,
    pub all_roles: bool,
}

/// Opens or closes a part of the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardMsg {
    Menu,
    Adding,
    Bio,
    Roles,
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
        return popout(page.at, container(muted("Loading...")).padding(20).into());
    };
    let v: Option<&ProfileView> = view.as_deref();
    let mine = chat.me.id == page.user;
    let masked =
        !mine && (user.persona.is_some() || gone.as_ref().is_some_and(|(_, masked)| *masked));
    let blocked = chat.is_blocked(&page.user);
    let custom = user.status.custom_at(app.now);
    let (main, menu) = card_actions(
        mine,
        blocked,
        custom.is_some(),
        crate::operator::other_server(&user.handle, &chat.me.handle).is_some(),
    );

    let banner_id = v.and_then(|v| v.banner.as_ref());
    let picture = banner_id.and_then(|id| app.images.at(id, CARD_WIDTH, BANNER_HEIGHT));
    let height = if picture.is_some() {
        BANNER_HEIGHT
    } else {
        BAND_HEIGHT
    };
    let top = iced::border::Radius::default()
        .top_left(CARD_RADIUS)
        .top_right(CARD_RADIUS);
    let banner: El<'_> = if let Some(h) = picture {
        image(h.clone())
            .width(Length::Fill)
            .height(height)
            .content_fit(ContentFit::Cover)
            .border_radius(top)
            .into()
    } else {
        // No picture: a band in the person's own hue, as their letters have.
        let hue = theme::avatar_color(&crate::state::colour_seed(&user));
        container(space::horizontal())
            .width(Length::Fill)
            .height(height)
            .style(move |_| container::Style {
                background: Some(hue.into()),
                border: iced::border::rounded(top),
                ..container::Style::default()
            })
            .into()
    };

    let pic = user
        .avatar
        .as_ref()
        .and_then(|id| app.images.at(id, AVATAR, AVATAR));
    // Ringed in the card's colour, over the banner's lower edge.
    let face = container(avatar(
        pic,
        &user.name,
        &crate::state::colour_seed(&user),
        AVATAR,
        Some(chat.presence_of(&user.id)),
    ))
    .padding(4)
    .style(theme::round(theme::t().bg_sidebar, AVATAR));
    let mut beside = row![face].spacing(6);
    let status: Option<El<'_>> = match (custom, &user.status.activity) {
        (Some(c), _) => Some(crate::view::status_line(
            app,
            chat,
            c.emoji.as_ref(),
            &c.text,
            13.0,
            theme::t().text_muted,
            accent,
        )),
        (None, Some(a)) => Some(muted(a.line()).size(13).into()),
        (None, None) => None,
    };
    let bubble: Option<El<'_>> = match status {
        Some(status) => Some(
            container(container(status).max_height(36).clip(true))
                .padding([6, 10])
                .style(theme::chip)
                .into(),
        ),
        None if mine => Some(
            button(
                row![
                    crate::icons::icon(crate::icons::PLUS, 14.0, theme::t().text_muted),
                    text("Set a status").size(13),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .on_press(Msg::OpenStatus)
            .style(theme::secondary)
            .into(),
        ),
        None => None,
    };
    if let Some(bubble) = bubble {
        beside = beside.push(container(bubble).padding(iced::Padding {
            top: OVERLAP + 8.0,
            ..iced::Padding::ZERO
        }));
    }
    let mut head = stack![
        column![banner, space().height(UNDER)],
        container(beside).padding(iced::Padding {
            top: height - OVERLAP - 4.0,
            left: 10.0,
            right: 10.0,
            bottom: 0.0,
        }),
    ];
    if !menu.is_empty() {
        head = head.push(
            container(
                button(
                    text("\u{2026}")
                        .size(16)
                        .font(SEMI)
                        .center()
                        .width(Length::Fill),
                )
                .width(32)
                .height(32)
                .padding([4, 0])
                .on_press(Msg::ProfileCard(CardMsg::Menu))
                .style(over_banner),
            )
            .align_right(Length::Fill)
            .padding(8),
        );
    }

    let wrapping = text::Wrapping::WordOrGlyph;
    let mut name_row = row![
        text(user.name.clone())
            .size(21)
            .font(SERIF)
            .wrapping(wrapping)
    ]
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
    let mut who = column![
        name_row.wrap(),
        muted(user.handle.clone()).size(13).wrapping(wrapping),
    ]
    .spacing(1);
    if let Some(p) = persona {
        who = who.push(muted(persona_note(p, &user.handle, mine)));
    }
    let mut col = column![who].spacing(10).width(Length::Fill);

    if let Some(bio) = v.and_then(|v| v.bio.as_ref()).filter(|b| !b.is_empty()) {
        // Markdown, like a message (chat spec §2.11.1); spoilers reveal per profile.
        let key = crate::backend::MessageId::new(format!("bio:{}", user.id.0));
        let ctx = crate::mdview::Ctx {
            chat,
            nav: chat.scope_nav(&page.scope),
            images: &app.images,
            message: &key,
            pictures: &[],
            mine: false,
            revealed: &app.revealed,
            size: 14.0,
            color: theme::t().text,
            accent,
        };
        let long = bio_is_long(bio);
        let mut shown = container(crate::select::area::area(
            &app.marking,
            key.0.clone(),
            false,
            |_| None,
            crate::mdview::render(&ctx, bio),
        ))
        .width(Length::Fill);
        if long && !page.card.all_bio {
            shown = shown.max_height(BIO_HEIGHT).clip(true);
        }
        let mut part = column![shown].spacing(2);
        if long {
            let words = if page.card.all_bio {
                "Show less"
            } else {
                "Show all"
            };
            part = part.push(
                button(text(words).size(12).font(SEMI))
                    .padding([2, 0])
                    .on_press(Msg::ProfileCard(CardMsg::Bio))
                    .style(theme::flat(false, 4.0)),
            );
        }
        col = col.push(part);
    }

    if let Some(v) = v {
        if let Some(n) = &v.note {
            col = col.push(text(n.clone()).size(12).color(theme::t().warning));
        }
        if let Some(part) = roles_part(v, page) {
            col = col.push(part);
        }
        let facts = card_facts(v, masked, mine);
        let mut dates = row![].spacing(12);
        if let Some(j) = facts.joined {
            dates = dates.push(muted(format!("Joined {}", date(j, app.tz_offset_min))));
        }
        if let Some(c) = facts.created {
            dates = dates.push(muted(format!(
                "Account made {}",
                date(c, app.tz_offset_min)
            )));
        }
        col = col.push(dates.wrap());
        if !facts.mutual.is_empty() {
            // Each one opens that community.
            let mut links = row![muted(format!("{} in common:", facts.mutual.len()))]
                .spacing(4)
                .align_y(Alignment::Center);
            for c in facts.mutual {
                links = links.push(
                    button(text(c.name.clone()).size(12).color(theme::t().text_link))
                        .padding([1, 4])
                        .on_press(Msg::ProfileCommunity(c.id.clone()))
                        .style(theme::flat(false, 6.0)),
                );
            }
            col = col.push(links.wrap());
        }
    } else if let Some(e) = &page.error {
        col = col.push(text(e.clone()).size(13).color(theme::t().danger));
    } else {
        col = col.push(muted("Loading..."));
    }
    if v.is_some()
        && let Some(e) = &page.error
    {
        col = col.push(text(e.clone()).size(13).color(theme::t().danger));
    }

    let (words, msg) = match main {
        MainAction::EditProfile => ("Edit profile", Msg::OpenSettings),
        MainAction::Message => ("Message", Msg::OpenDm(page.user.clone())),
        MainAction::Unblock => (
            "Unblock",
            crate::wayout::BlockMsg::Unblock(page.user.clone()).into(),
        ),
    };
    let main_button = button(text(words).font(SEMI).center().width(Length::Fill))
        .width(Length::Fill)
        .padding([8, 14])
        .on_press(msg);
    col = col.push(if main == MainAction::Unblock {
        main_button.style(theme::secondary)
    } else {
        main_button.style(theme::primary(accent))
    });

    let mut card: El<'_> = column![
        head,
        container(col).padding(iced::Padding {
            top: 0.0,
            left: 14.0,
            right: 14.0,
            bottom: 14.0,
        }),
    ]
    .spacing(2)
    .into();
    if page.card.menu && !menu.is_empty() {
        let mut list = Column::new().spacing(2);
        for (kind, words) in menu {
            let item = button(text(words).size(13))
                .width(Length::Fill)
                .padding([6, 10]);
            list = list.push(match kind {
                MenuKind::Status => item
                    .on_press(Msg::OpenStatus)
                    .style(theme::flat(false, 6.0)),
                MenuKind::ReportServer => item
                    .on_press(
                        crate::operator::OperatorMsg::ReportServer(crate::operator::domain_of(
                            &user.handle,
                        ))
                        .into(),
                    )
                    .style(theme::flat(false, 6.0)),
                MenuKind::Block => item
                    .on_press(
                        crate::wayout::BlockMsg::Ask(
                            page.user.clone(),
                            chat.scope_nav(&page.scope),
                        )
                        .into(),
                    )
                    .style(theme::danger_item),
            });
        }
        if mine {
            list = list.push(crate::view::settings::presence_picker(chat.choice).wrap());
        }
        // A press anywhere else on the card closes it.
        card = stack![
            mouse_area(card).on_press(Msg::ProfileCard(CardMsg::Menu)),
            container(opaque(
                container(list).padding(6).width(220).style(theme::card)
            ))
            .align_right(Length::Fill)
            .padding(iced::Padding {
                top: 44.0,
                right: 8.0,
                ..iced::Padding::ZERO
            }),
        ]
        .into();
    }
    popout(page.at, card)
}

/// The "…" button: it stands on the banner, whatever its colours are.
fn over_banner(_: &iced::Theme, status: button::Status) -> button::Style {
    let alpha = match status {
        button::Status::Hovered | button::Status::Pressed => 0.75,
        _ => 0.55,
    };
    button::Style {
        background: Some(Color::from_rgba(0.0, 0.0, 0.0, alpha).into()),
        text_color: Color::WHITE,
        border: iced::border::rounded(16.0),
        ..button::Style::default()
    }
}

fn role_dot<'a>(color: Option<[u8; 3]>) -> El<'a> {
    let color = color.map_or(theme::t().text_muted, |[r, g, b]| Color::from_rgb8(r, g, b));
    container(space().width(10).height(10))
        .style(theme::round(color, 5.0))
        .into()
}

fn short(name: &str) -> String {
    if name.chars().count() <= ROLE_NAME {
        return name.to_owned();
    }
    let cut: String = name.chars().take(ROLE_NAME).collect();
    format!("{cut}\u{2026}")
}

/// The role chips, with × and + for who may give and take them, and the list behind +.
fn roles_part<'a>(v: &ProfileView, page: &'a ProfilePage) -> Option<El<'a>> {
    let state = page.roles.as_ref();
    let set = state.and_then(|s| s.set.as_ref());
    let locked = state.is_some_and(|s| s.locked);
    let busy = state.is_some_and(|s| s.busy);
    let (held, addable) = role_chips(&v.roles, set, locked);
    // Why nothing came of it: the roles did not load, or the change was refused.
    let note = state
        .filter(|s| {
            s.set
                .as_ref()
                .is_none_or(|set| !s.locked && set.roles.iter().any(|r| set.can_assign(r)))
        })
        .and_then(|s| s.note.clone());
    if held.is_empty() && addable.is_empty() && note.is_none() {
        return None;
    }
    let mut line = row![].spacing(6);
    let folded = held.len().saturating_sub(ROLE_LIMIT);
    let shown = if page.card.all_roles {
        held.len()
    } else {
        held.len().min(ROLE_LIMIT)
    };
    for (r, removable) in held.into_iter().take(shown) {
        let mut inside = row![role_dot(r.color), text(short(&r.name)).size(12)]
            .spacing(6)
            .align_y(Alignment::Center);
        if removable {
            let mut x = button(text("\u{d7}").size(14))
                .padding([0, 4])
                .style(theme::flat(false, 4.0));
            if !busy {
                x = x.on_press(Msg::MemberRoles(MemberRolesMsg::Set(r.id.clone(), false)));
            }
            inside = inside.push(x);
        }
        line = line.push(
            container(inside)
                .height(26)
                .align_y(Alignment::Center)
                .padding(iced::Padding {
                    left: 8.0,
                    right: if removable { 3.0 } else { 8.0 },
                    ..iced::Padding::ZERO
                })
                .style(theme::chip),
        );
    }
    let fold = |words: String, msg: Msg| {
        button(text(words).size(12).center())
            .height(26)
            .padding([4, 8])
            .on_press(msg)
            .style(theme::secondary)
    };
    if folded > 0 {
        let words = if page.card.all_roles {
            "Less".to_owned()
        } else {
            format!("{folded} more")
        };
        line = line.push(fold(words, Msg::ProfileCard(CardMsg::Roles)));
    }
    if !addable.is_empty() {
        line = line.push(fold("+".to_owned(), Msg::ProfileCard(CardMsg::Adding)));
    }
    let mut part = column![line.wrap()].spacing(6);
    if page.card.adding && !addable.is_empty() {
        let mut list = Column::new().spacing(2);
        for r in addable {
            let mut item = button(
                row![role_dot(r.color), text(short(&r.name)).size(13)]
                    .spacing(8)
                    .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([5, 8])
            .style(theme::flat(false, 6.0));
            if !busy {
                item = item.on_press(Msg::MemberRoles(MemberRolesMsg::Set(r.id.clone(), true)));
            }
            list = list.push(item);
        }
        part = part.push(
            container(scrollable(list))
                .max_height(150)
                .padding(4)
                .width(Length::Fill)
                .style(theme::chip),
        );
    }
    if let Some(n) = note {
        part = part.push(muted(n));
    }
    Some(part.into())
}

/// The room a full card takes: nearer the window's edge than this, it is moved in.
const CARD_NEEDS: f32 = 480.0;

/// [`crate::pointer::place`]'s `top` or `bottom`, moved so that the card keeps its room in a
/// window of `height`. Returns `(top, bottom, max_height)`.
fn with_room(top: f32, bottom: f32, height: f32) -> (f32, f32, f32) {
    const EDGE: f32 = 8.0;
    let most = (height - EDGE - CARD_NEEDS).max(EDGE);
    // One of the two is 0: the card hangs from the other.
    let (top, bottom) = (top.min(most), bottom.min(most));
    (top, bottom, height - top.max(bottom) - EDGE)
}

/// The profile as a card beside where it was opened, or in the middle when it wasn't opened by a
/// click. A click outside closes it, as with a dialog; only the middle one dims what is behind.
fn popout<'a>(at: Option<iced::Point>, content: El<'a>) -> El<'a> {
    let window = crate::pointer::window();
    let place = at.map(|at| {
        let (left, top, bottom, _) = crate::pointer::place(at, CARD_WIDTH, window);
        let (top, bottom, max_height) = with_room(top, bottom, window.height);
        (left, top, bottom, max_height)
    });
    let thin = scrollable::Scrollbar::new().width(4).scroller_width(4);
    let card = container(scrollable(content).direction(scrollable::Direction::Vertical(thin)))
        .width(CARD_WIDTH)
        .padding(1)
        .style(theme::card);
    let layer = match place {
        Some((left, top, bottom, max_height)) => container(opaque(card.max_height(max_height)))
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
        None => container(center(opaque(card)))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(20)
            .style(theme::scrim),
    };
    opaque(mouse_area(layer).on_press(Msg::CloseDialog))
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

    #[test]
    fn the_button_and_the_menu_by_whose_card_it_is() {
        let (main, menu) = card_actions(true, false, false, false);
        assert_eq!(main, MainAction::EditProfile);
        assert_eq!(menu, [(MenuKind::Status, "Set status")]);
        assert_eq!(
            card_actions(true, false, true, false).1[0].1,
            "Change status"
        );
        assert_eq!(
            card_actions(false, false, true, false),
            (MainAction::Message, vec![(MenuKind::Block, "Block")])
        );
        assert_eq!(
            card_actions(false, true, false, false),
            (MainAction::Unblock, vec![])
        );
        let report = (MenuKind::ReportServer, "Report this server");
        assert_eq!(
            card_actions(false, false, false, true).1,
            [report, (MenuKind::Block, "Block")]
        );
        assert_eq!(card_actions(false, true, false, true).1, [report]);
    }

    fn view_of() -> ProfileView {
        ProfileView {
            user: User {
                id: crate::backend::UserId::new("u"),
                handle: "a@x".into(),
                name: "A".into(),
                presence: crate::backend::Presence::Online,
                avatar: None,
                status: crate::status::UserStatus::default(),
                persona: None,
                bot: false,
            },
            root: "a@x".into(),
            server: "x".into(),
            banner: None,
            bio: Some("bio".into()),
            custom_status: None,
            mutual: vec![Community {
                id: crate::backend::CommunityId::new("c"),
                name: "Shared".into(),
                icon: None,
                banner: None,
                description: String::new(),
                host: String::new(),
            }],
            roles: vec![],
            joined: Some(1),
            created: Some(2),
            note: None,
            mine: None,
        }
    }

    #[test]
    fn a_personas_card_tells_nothing_of_the_account() {
        let v = view_of();
        let open = card_facts(&v, false, false);
        assert_eq!(
            (open.joined, open.created, open.mutual.len()),
            (Some(1), Some(2), 1)
        );
        let masked = card_facts(&v, true, false);
        assert_eq!(
            (masked.joined, masked.created, masked.mutual.len()),
            (Some(1), None, 0)
        );
        assert!(card_facts(&v, false, true).mutual.is_empty());
    }

    #[test]
    fn roles_are_taken_and_given_only_below_the_users_own() {
        let info = |id: &str, position: i32| RoleInfo {
            id: crate::backend::RoleId::new(id),
            name: id.into(),
            color: None,
            position,
            permissions: 0,
            hoist: false,
            mentionable: false,
        };
        let set = RoleSet {
            community: crate::backend::CommunityId::new("c"),
            owner: false,
            position: 5,
            permissions: 0,
            roles: vec![
                info("admin", 9),
                info("mod", 3),
                info("dev", 2),
                info("c", 0),
            ],
        };
        let role = |id: &str| Role {
            id: crate::backend::RoleId::new(id),
            name: id.into(),
            color: None,
            rank: 0,
            hoisted: false,
            mentionable: false,
        };
        let held = [role("admin"), role("mod")];
        let marks = |set, locked| {
            let (held, addable) = role_chips(&held, set, locked);
            (
                held.iter().map(|(_, x)| *x).collect::<Vec<_>>(),
                addable.iter().map(|r| r.name.clone()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(marks(None, false), (vec![false, false], vec![]));
        assert_eq!(
            marks(Some(&set), false),
            (vec![false, true], vec!["dev".into()])
        );
        assert_eq!(marks(Some(&set), true), (vec![false, false], vec![]));
    }

    #[test]
    fn a_card_near_the_middle_of_a_low_window_is_moved_to_fit() {
        assert_eq!(with_room(10.0, 0.0, 700.0), (10.0, 0.0, 682.0));
        assert_eq!(with_room(330.0, 0.0, 700.0), (212.0, 0.0, 480.0));
        assert_eq!(with_room(0.0, 330.0, 700.0), (0.0, 212.0, 480.0));
        assert_eq!(with_room(200.0, 0.0, 300.0), (8.0, 0.0, 284.0));
    }

    #[test]
    fn a_long_bio_is_folded() {
        assert!(!bio_is_long("one\ntwo\nthree"));
        assert!(bio_is_long("one\ntwo\nthree\nfour"));
        assert!(bio_is_long(&"word ".repeat(40)));
    }
}
