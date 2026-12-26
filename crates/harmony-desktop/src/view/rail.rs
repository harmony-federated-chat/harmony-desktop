// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The server rail: communities, folders, drag and drop, the context menu.

use iced::widget::{
    Column, Row, button, center, column, container, image, mouse_area, row, rule, scrollable,
    space, stack, svg, text, tooltip,
};
use iced::{Alignment, Color, ContentFit, Length, Padding, border};

use crate::app::{App, Dialog, Edge, Form, Msg, NAV_ROW, RailAction, initials, line_at};
use crate::backend::{Community, Folder, FolderId};
use crate::rail::{FOLDER_COLORS, MAX_FOLDERS, Place, RailItem, Target};
use crate::state::{Chat, Nav};
use crate::theme::{self};

use super::*;

/// The icon of a community: its picture, or its first letters on a colour.
pub(super) fn community_face<'a>(
    app: &App,
    c: &Community,
    size: f32,
    radius: f32,
    selected: bool,
    accent: Color,
) -> El<'a> {
    if let Some(h) = c
        .icon
        .as_deref()
        .and_then(|id| app.images.at(id, size, size))
    {
        return image(h.clone())
            .width(size)
            .height(size)
            .content_fit(ContentFit::Cover)
            .border_radius(radius)
            .into();
    }
    // The selected tile is sage in both themes (the rail stays dark), whatever the user accent.
    let _ = accent;
    let base = if selected {
        theme::t().rail_icon_selected_bg
    } else {
        theme::avatar_color(&c.id.0)
    };
    container(center(
        text(initials(&c.name))
            .size((size * 0.33).max(8.0))
            .font(BOLD)
            .color(if selected {
                theme::t().rail_icon_selected_fg
            } else {
                theme::t().rail_icon_hover
            }),
    ))
    .width(size)
    .height(size)
    .style(theme::round(base, radius))
    .into()
}

/// Where the menu of the `i`th rail slot goes (the rail is laid out in fixed steps).
pub(super) fn slot_y(first: f32, i: usize) -> f32 {
    first + 56.0 * f32::from(u16::try_from(i).unwrap_or(0))
}

pub(super) fn rgb(c: [u8; 3]) -> Color {
    Color::from_rgb8(c[0], c[1], c[2])
}

/// The icon of a folder: a tab and a body with the first four communities as a small grid.
pub(super) fn folder_face<'a>(app: &App, chat: &Chat, f: &Folder, open: bool) -> El<'a> {
    let tint = f.color.map_or(theme::t().bg_selected, rgb);
    let tint = if open { tint } else { tint.scale_alpha(0.7) };
    let cell = |slot: usize| -> El<'a> {
        let Some(c) = f
            .communities
            .get(slot)
            .and_then(|id| chat.communities.iter().find(|c| &c.id == id))
        else {
            return space::horizontal().width(17).height(17).into();
        };
        community_face(app, c, 17.0, 5.0, false, tint)
    };
    let grid = column![
        row![cell(0), cell(1)].spacing(3),
        row![cell(2), cell(3)].spacing(3)
    ]
    .spacing(3);
    let tab = container(space::horizontal())
        .width(22)
        .height(7)
        .style(move |_| container::Style {
            background: Some(tint.into()),
            border: iced::Border {
                radius: border::Radius {
                    top_left: 5.0,
                    top_right: 5.0,
                    bottom_right: 0.0,
                    bottom_left: 0.0,
                },
                ..iced::Border::default()
            },
            ..container::Style::default()
        });
    column![
        tab,
        container(grid)
            .width(48)
            .height(41)
            .center_x(48)
            .center_y(41)
            .style(move |_| container::Style {
                background: Some(tint.into()),
                border: iced::Border {
                    radius: border::Radius {
                        top_left: 0.0,
                        top_right: 8.0,
                        bottom_right: 8.0,
                        bottom_left: 8.0,
                    },
                    ..iced::Border::default()
                },
                ..container::Style::default()
            })
    ]
    .into()
}

pub(super) fn folder_title(chat: &Chat, f: &Folder) -> String {
    f.name.clone().unwrap_or_else(|| {
        let n = chat
            .rail
            .entries()
            .iter()
            .filter_map(|e| match e {
                crate::backend::RailEntry::Folder(x) => Some(&x.id),
                crate::backend::RailEntry::Community(_) => None,
            })
            .position(|id| *id == f.id)
            .map_or(1, |p| p + 1);
        format!("Folder {n}")
    })
}

/// One place of the rail: the icon between the marker and the badge, with a tooltip. Press,
/// drag and release to move it; right click opens the menu at `y`. The slots of a list touch,
/// so every height in it means a place; `folder` is the list and `last` whether this ends it.
#[allow(clippy::too_many_arguments)]
pub(super) fn rail_slot<'a>(
    app: &App,
    face: El<'a>,
    item: RailItem,
    tip: String,
    selected: bool,
    unread: bool,
    mentions: u32,
    y: f32,
    folder: Option<&FolderId>,
    last: bool,
    accent: Color,
) -> El<'a> {
    let marker_h = if selected {
        28.0
    } else if unread {
        8.0
    } else {
        0.0
    };
    let marker = container(
        container(space::horizontal())
            .width(4)
            .height(marker_h)
            .style(theme::round(theme::t().rail_icon_hover, 2.0)),
    )
    .width(12)
    .height(48)
    .align_y(Alignment::Center);
    let dragging = app.rail_drag.as_ref().filter(|d| d.moving);
    let place = app.rail_place();
    let mark = if folder.is_some() {
        accent
    } else {
        theme::rail_accent(app.accent)
    };
    let target = match (&place, &item) {
        (Place::Group(t), RailItem::Community(c)) => t == c,
        (Place::Into(t), RailItem::Folder(f)) => t == f,
        _ => false,
    };
    // Where the dragged one still is.
    let face: El<'a> = if dragging.is_some_and(|d| d.item == item) {
        stack![
            face,
            container(space::horizontal())
                .width(48)
                .height(48)
                .style(theme::round(theme::rail_bg().scale_alpha(0.7), 14.0)),
        ]
        .into()
    } else {
        face
    };
    let mut framed = stack![container(face).width(48).height(48)];
    if target {
        framed = framed.push(container(space::horizontal()).width(48).height(48).style(
            move |_| container::Style {
                border: iced::Border {
                    color: mark,
                    width: 3.0,
                    radius: 14.0.into(),
                },
                ..container::Style::default()
            },
        ));
    }
    let mut stacked = stack![
        container(row![marker, framed].align_y(Alignment::Center))
            .width(72)
            .height(SLOT)
            .center_y(SLOT)
    ];
    if mentions > 0 {
        stacked = stacked.push(
            container(pill(mentions))
                .width(72)
                .height(SLOT - 4.0)
                .padding(Padding {
                    right: 4.0,
                    ..Padding::ZERO
                })
                .align_x(Alignment::End)
                .align_y(Alignment::End),
        );
    }
    // In the space between the icons, so nothing moves for it.
    if let Some(edge) = line_at(&place, &item, folder, last) {
        stacked = stacked.push(
            container(
                container(space::horizontal())
                    .width(48)
                    .height(4)
                    .style(theme::round(mark, 2.0)),
            )
            .width(72)
            .height(SLOT)
            .center_x(72)
            .align_y(match edge {
                Edge::Above => Alignment::Start,
                Edge::Below => Alignment::End,
            }),
        );
    }
    let over = item.clone();
    let mut slot = mouse_area(container(stacked).width(72).height(SLOT))
        .on_press(Msg::RailPress(item.clone()))
        .on_right_press(Msg::RailMenu(item, y));
    // Only while something is held: a move over an idle rail redraws nothing.
    if app.rail_drag.is_some() {
        slot = slot.on_move(move |p| Msg::RailOver(Target::Item(over.clone(), (p.y - 4.0) / 48.0)));
    }
    let tip: El<'a> = if dragging.is_some() {
        space::horizontal().width(0).into()
    } else {
        container(text(tip).size(12))
            .padding([4, 8])
            .style(theme::round(theme::t().bg_panel, 6.0))
            .into()
    };
    tooltip(held(app, slot), tip, tooltip::Position::Right).into()
}

/// What is under a stretch of a list gets no pointer, so only the stretch says what a drag is
/// over. That has to hold before the press is a drag too: the move that makes it one is heard
/// by everything that still has the pointer.
fn held<'a>(app: &App, area: iced::widget::MouseArea<'a, Msg>) -> iced::widget::MouseArea<'a, Msg> {
    let moving = app.rail_drag.as_ref().is_some_and(|d| d.moving);
    area.interaction(if moving {
        iced::mouse::Interaction::Grabbing
    } else {
        iced::mouse::Interaction::Idle
    })
}

/// A stretch of a list outside its icons that means a place while dragging.
fn drop_area<'a>(app: &App, content: impl Into<El<'a>>, target: Target) -> El<'a> {
    let mut area = mouse_area(content);
    if app.rail_drag.is_some() {
        area = area.on_move(move |_| Msg::RailOver(target.clone()));
    }
    held(app, area).into()
}

/// The icon that follows the pointer while dragging.
pub(super) fn drag_ghost<'a>(app: &'a App, chat: &'a Chat, accent: Color) -> Option<El<'a>> {
    let drag = app.rail_drag.as_ref().filter(|d| d.moving)?;
    let face = match &drag.item {
        RailItem::Community(id) => {
            let c = chat.communities.iter().find(|c| &c.id == id)?;
            community_face(app, c, 48.0, 14.0, false, accent)
        }
        RailItem::Folder(id) => folder_face(app, chat, chat.rail.folder(id)?, false),
    };
    Some(
        container(face)
            .padding(Padding {
                left: (drag.at.x + 10.0).max(0.0),
                top: (drag.at.y + 8.0).max(0.0),
                ..Padding::ZERO
            })
            .into(),
    )
}

/// Height of a rail slot: the icon and the space around it.
const SLOT: f32 = 56.0;

/// Back and forward: a thin strip across the top of the rail in a slightly lighter shade, with
/// two square flat buttons; greyed out when there is nowhere to go.
fn nav_buttons<'a>(chat: &Chat) -> El<'a> {
    let arrow = |glyph: &'static [u8], tip: &'static str, msg: Msg, on: bool| -> El<'a> {
        let color = if on {
            theme::t().rail_icon
        } else {
            theme::t().rail_icon.scale_alpha(0.3)
        };
        let b = button(center(crate::icons::icon(glyph, 18.0, color)))
            .width(Length::Fill)
            .height(NAV_ROW)
            .padding(0)
            .on_press_maybe(on.then_some(msg))
            .style(theme::rail_strip_nav);
        tooltip(
            b,
            container(text(tip).size(12))
                .padding([4, 8])
                .style(theme::round(theme::t().bg_panel, 6.0)),
            tooltip::Position::Right,
        )
        .into()
    };
    container(row![
        arrow(
            crate::icons::LEFT,
            "Back (Alt+Left)",
            Msg::NavBack,
            chat.can_back()
        ),
        arrow(
            crate::icons::RIGHT,
            "Forward (Alt+Right)",
            Msg::NavForward,
            chat.can_forward()
        ),
    ])
    .width(72)
    .height(NAV_ROW)
    .style(theme::bg(theme::rail_strip_bg()))
    .into()
}

pub(super) fn rail<'a>(app: &'a App, chat: &'a Chat, accent: Color) -> El<'a> {
    let home_selected = matches!(chat.nav, Nav::Home | Nav::Dm(_));
    let home_unread = chat.dm_unread_total(app.now);
    let mut col = Column::new().align_x(Alignment::Center).padding(Padding {
        bottom: 10.0,
        ..Padding::ZERO
    });
    let home = column![
        rail_button(
            home_selected,
            (home_unread > 0 && !home_selected).then_some(0),
            home_unread,
            crate::write::request_waiting(&app.dm_requests),
            Msg::GoHome,
            theme::rail_tile(),
            app.rail_drag.as_ref().is_some_and(|d| d.moving),
        ),
        container(rule::horizontal(2)).width(32)
    ]
    .spacing(8)
    .align_x(Alignment::Center);
    col = col.push(drop_area(
        app,
        container(home).width(72).center_x(72).padding(Padding {
            top: 10.0,
            bottom: 4.0,
            ..Padding::ZERO
        }),
        Target::Top,
    ));
    let count = chat.rail.entries().len();
    for (i, entry) in chat.rail.entries().iter().enumerate() {
        let y = slot_y(86.0 + NAV_ROW, i);
        let last = i + 1 == count;
        match entry {
            crate::backend::RailEntry::Community(id) => {
                let Some(c) = chat.communities.iter().find(|c| &c.id == id) else {
                    continue;
                };
                col = col.push(community_slot(app, chat, c, accent, y, None, last));
            }
            crate::backend::RailEntry::Folder(f) => {
                let open = chat.rail.open_folder().is_some_and(|o| o.id == f.id);
                let (unread, mentions) = chat.folder_badge(f, app.now);
                col = col.push(rail_slot(
                    app,
                    folder_face(app, chat, f, open),
                    RailItem::Folder(f.id.clone()),
                    folder_title(chat, f),
                    open,
                    unread > 0,
                    mentions,
                    y,
                    None,
                    last,
                    accent,
                ));
            }
        }
    }
    let add = button(center(crate::icons::icon(
        crate::icons::PLUS,
        22.0,
        theme::t().success,
    )))
    .width(48)
    .height(48)
    .on_press(Msg::OpenDialog(Dialog::Add))
    .style(theme::rail(false, theme::rail_tile(), accent));
    col = col.push(drop_area(
        app,
        container(add).width(72).center_x(72).padding(Padding {
            top: 4.0,
            ..Padding::ZERO
        }),
        Target::End,
    ));
    // The empty space below the items means the last place.
    let backdrop = drop_area(
        app,
        container(space::horizontal())
            .width(72)
            .height(Length::Fill),
        Target::End,
    );
    container(column![
        drop_area(app, nav_buttons(chat), Target::Top),
        stack![
            backdrop,
            scrollable(col).id("rail-list").height(Length::Fill)
        ]
    ])
    .width(72)
    .height(Length::Fill)
    .style(theme::bg(theme::rail_bg()))
    .into()
}

pub(super) fn community_slot<'a>(
    app: &App,
    chat: &Chat,
    c: &Community,
    accent: Color,
    y: f32,
    folder: Option<&FolderId>,
    last: bool,
) -> El<'a> {
    let selected = chat.current_community() == Some(&c.id);
    let (unread, mentions) = chat.community_badge(&c.id, app.now);
    let radius = if selected { 14.0 } else { 24.0 };
    let face = community_face(app, c, 48.0, radius, selected, accent);
    // A muted community is dimmed, and so is one whose server does not answer.
    let down = chat.unavailable(&c.id);
    let tip = down.map_or_else(
        || c.name.clone(),
        |host| format!("{}: the server {host} is not answering", c.name),
    );
    let face: El<'a> = if down.is_some() || chat.community_muted(&c.id, app.now) {
        stack![
            face,
            container(space::horizontal())
                .width(48)
                .height(48)
                .style(theme::round(Color::from_rgba(0.0, 0.0, 0.0, 0.55), radius)),
        ]
        .into()
    } else {
        face
    };
    rail_slot(
        app,
        face,
        RailItem::Community(c.id.clone()),
        tip,
        selected,
        unread > 0 && !selected,
        mentions,
        y,
        folder,
        last,
        accent,
    )
}

/// The second column next to the rail: the communities of the open folder.
pub(super) fn folder_column<'a>(
    app: &'a App,
    chat: &'a Chat,
    f: &'a Folder,
    accent: Color,
) -> El<'a> {
    let mut col = Column::new().align_x(Alignment::Center).padding(Padding {
        bottom: 10.0,
        ..Padding::ZERO
    });
    let head = column![
        container(
            text(folder_title(chat, f))
                .size(11)
                .font(BOLD)
                .color(theme::t().text_muted),
        )
        .width(72)
        .padding([0, 4])
        .center_x(72),
        container(rule::horizontal(2)).width(32)
    ]
    .spacing(8)
    .align_x(Alignment::Center);
    col = col.push(drop_area(
        app,
        container(head).width(72).padding(Padding {
            top: 10.0,
            bottom: 4.0,
            ..Padding::ZERO
        }),
        Target::FolderTop(f.id.clone()),
    ));
    let count = f.communities.len();
    for (j, id) in f.communities.iter().enumerate() {
        let Some(c) = chat.communities.iter().find(|c| &c.id == id) else {
            continue;
        };
        col = col.push(community_slot(
            app,
            chat,
            c,
            accent,
            slot_y(96.0 + NAV_ROW, j),
            Some(&f.id),
            j + 1 == count,
        ));
    }
    let backdrop = drop_area(
        app,
        container(space::horizontal())
            .width(72)
            .height(Length::Fill),
        Target::FolderEnd(f.id.clone()),
    );
    row![
        container(stack![
            backdrop,
            scrollable(col).id("rail-folder-list").height(Length::Fill)
        ])
        .width(72)
        .height(Length::Fill)
        .style(theme::bg(theme::t().bg_sidebar)),
        rule::vertical(1)
    ]
    .into()
}

pub(super) fn menu_item<'a>(label: impl text::IntoFragment<'a>, msg: Msg) -> El<'a> {
    button(text(label).size(13))
        .width(Length::Fill)
        .padding([6, 12])
        .on_press(msg)
        .style(theme::flat(false, 6.0))
        .into()
}

/// The context menu of a rail item, over everything else.
pub(super) fn rail_menu<'a>(chat: &'a Chat, item: &RailItem, y: f32) -> El<'a> {
    let mut col = Column::new().spacing(2).width(210);
    match item {
        RailItem::Community(c) => {
            let current = chat.rail.folder_of(c).map(|f| f.id.clone());
            col = col.push(menu_item(
                "Notifications...",
                Msg::OpenNotifications(crate::notif::Scope::Community, c.0.clone()),
            ));
            if chat.rail.folder_count() < MAX_FOLDERS {
                col = col.push(menu_item(
                    "New folder",
                    Msg::RailAction(RailAction::NewFolder(c.clone())),
                ));
            }
            for e in chat.rail.entries() {
                if let crate::backend::RailEntry::Folder(f) = e
                    && Some(&f.id) != current.as_ref()
                {
                    col = col.push(menu_item(
                        format!("Add to {}", folder_title(chat, f)),
                        Msg::RailAction(RailAction::AddTo(c.clone(), f.id.clone())),
                    ));
                }
            }
            if current.is_some() {
                col = col.push(menu_item(
                    "Remove from folder",
                    Msg::RailAction(RailAction::RemoveFromFolder(c.clone())),
                ));
            }
            col = col.push(menu_item(
                "Leave community",
                Msg::OpenDialog(Dialog::Leave(c.clone(), Form::default())),
            ));
        }
        RailItem::Folder(f) => {
            col = col.push(menu_item(
                "Rename...",
                Msg::RailAction(RailAction::Rename(f.clone())),
            ));
            let mut swatches = Row::new().spacing(6).padding([4, 12]);
            for color in FOLDER_COLORS {
                swatches = swatches.push(
                    button(space::horizontal())
                        .width(20)
                        .height(20)
                        .on_press(Msg::RailAction(RailAction::Color(f.clone(), Some(color))))
                        .style(theme::rail(false, rgb(color), rgb(color))),
                );
            }
            col = col.push(container(swatches));
            col = col.push(menu_item(
                "No colour",
                Msg::RailAction(RailAction::Color(f.clone(), None)),
            ));
        }
    }
    col = col.push(menu_item(
        "Move to top",
        Msg::RailAction(RailAction::ToTop(item.clone())),
    ));
    col = col.push(menu_item(
        "Move up",
        Msg::RailAction(RailAction::Move(item.clone(), -1)),
    ));
    col = col.push(menu_item(
        "Move down",
        Msg::RailAction(RailAction::Move(item.clone(), 1)),
    ));
    if let RailItem::Folder(f) = item {
        col = col.push(menu_item(
            "Dissolve folder",
            Msg::RailAction(RailAction::Dissolve(f.clone())),
        ));
    }
    stack![
        mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
        )
        .on_press(Msg::CloseRailMenu)
        .on_right_press(Msg::CloseRailMenu),
        container(container(col).padding(6).style(theme::card)).padding(Padding {
            // Next to the rail, and next to the folder column when that is open.
            left: if chat.rail.open_folder().is_some() {
                154.0
            } else {
                78.0
            },
            top: y.max(8.0),
            ..Padding::ZERO
        }),
    ]
    .into()
}

/// The home tile: the bubble-wave direct messages icon (ink on the selected tile).
pub(super) fn rail_button<'a>(
    selected: bool,
    dot: Option<u8>,
    badge: u32,
    waiting: bool,
    on_press: Msg,
    base: Color,
    quiet: bool,
) -> El<'a> {
    let art: &'static [u8] = if selected {
        include_bytes!("../../assets/brand/icon-dm-selected.svg")
    } else {
        include_bytes!("../../assets/brand/icon-dm.svg")
    };
    let icon = button(center(
        svg(svg::Handle::from_memory(art)).width(28).height(28),
    ))
    .width(48)
    .height(48)
    .on_press(on_press)
    .style(theme::rail(
        selected,
        base,
        theme::t().rail_icon_selected_bg,
    ));
    let marker_h = if selected {
        28.0
    } else if dot.is_some() {
        8.0
    } else {
        0.0
    };
    let marker = container(
        container(space::horizontal())
            .width(4)
            .height(marker_h)
            .style(theme::round(theme::t().rail_icon_hover, 2.0)),
    )
    .width(12)
    .height(48)
    .align_y(Alignment::Center);
    let mut stacked = stack![row![marker, icon].align_y(Alignment::Center)];
    if badge > 0 {
        stacked = stacked.push(
            container(container(pill(badge)).style(|_| container::Style::default()))
                .width(72)
                .height(48)
                .padding(Padding {
                    right: 4.0,
                    ..Padding::ZERO
                })
                .align_x(Alignment::End)
                .align_y(Alignment::End),
        );
    }
    if waiting {
        // A quiet dot: a message request waits.
        stacked = stacked.push(
            container(
                container(space::horizontal())
                    .width(10)
                    .height(10)
                    .style(theme::round(theme::t().cta, 5.0)),
            )
            .width(72)
            .height(48)
            .padding(Padding {
                top: 2.0,
                right: 12.0,
                ..Padding::ZERO
            })
            .align_x(Alignment::End),
        );
    }
    let tile = container(stacked).width(72).height(48);
    if !waiting {
        return tile.into();
    }
    // Not over a drag.
    let tip: El<'a> = if quiet {
        space::horizontal().width(0).into()
    } else {
        container(text("Direct messages, a message request waits").size(12))
            .padding([4, 8])
            .style(theme::round(theme::t().bg_panel, 6.0))
            .into()
    };
    tooltip(tile, tip, tooltip::Position::Right).into()
}
