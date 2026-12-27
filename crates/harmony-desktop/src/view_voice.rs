// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widgets of voice: the voice channels in the channel list with who is in them, the call
//! panel in the sidebar, the video grid (the call view) and the device popover. The state is in
//! [`crate::voice`], the messages in `app/voice.rs`.

use iced::widget::{
    Column, Row, button, column, container, mouse_area, opaque, row, rule, scrollable, slider,
    space, text,
};
use iced::{Alignment, Color, ContentFit, Length, Padding};

use crate::app::{App, Msg};
use crate::backend::{Channel, ChannelId, CommunityDetail};
use crate::chanlayout::{DragItem, DragRow, DropAt, Half, MenuTarget, row_actions_shown};
use crate::icons::{self, Look, Size, icon_button};
use crate::state::{Chat, Nav};
use crate::theme;
use crate::view::{
    BOLD, El, HALF_ROW, SEMI, SERIF, avatar, drop_line, drop_target, face_in, muted, row_more,
};
use crate::voice::{
    DeviceKind, MENU_WIDTH, RoomMember, TileKind, VideoTile, VoiceItem, VoiceMsg, VoiceSubject,
    menu_origin, panel, voice_item_label, voice_items,
};
use crate::voice::{Panel, ROUND_GAP, RoundLayout, round_layout};

fn v(m: VoiceMsg) -> Msg {
    Msg::Voice(m)
}

/// The "Voice channels" section of the channel list: each room with its people.
pub(super) fn channels<'a>(
    app: &'a App,
    detail: &'a CommunityDetail,
    accent: Color,
) -> Option<El<'a>> {
    if detail.voice.is_empty() || !app.backend.voice_available() {
        return None;
    }
    let mut col = Column::new().spacing(1);
    col = col.push(
        container(
            text("VOICE CHANNELS")
                .size(11)
                .font(BOLD)
                .color(theme::t().text_faint),
        )
        .padding([8, 6]),
    );
    for ch in &detail.voice {
        col = col.push(room(app, detail, ch, accent));
    }
    Some(col.into())
}

fn room<'a>(app: &'a App, detail: &'a CommunityDetail, ch: &'a Channel, accent: Color) -> El<'a> {
    let ui = &app.voice;
    let inside = ui.snap.channel.as_ref() == Some(&ch.id);
    let msg = if inside {
        v(VoiceMsg::OpenView)
    } else {
        v(VoiceMsg::Join(ch.id.clone()))
    };
    let mut col = Column::new().spacing(1);
    let target = MenuTarget::Channel(ch.id.clone());
    let manage = detail.perms.manage_channels;
    let chosen = inside && ui.view;
    // The "more" button lies in the row, so the row keeps its place for it.
    let mut pad = Padding::from([5, 8]);
    if manage {
        pad.right = 6.0 + Size::Small.sides().0;
    }
    // With `manage_channels` the row is not a button: a press may start a drag, and the release
    // then joins the channel if nothing was dragged.
    let content = row![
        icons::icon(icons::SPEAKER, 15.0, theme::t().text_faint),
        text(ch.name.as_str())
            .size(14)
            .font(if inside { BOLD } else { SEMI })
            .width(Length::Fill),
    ]
    .push(ch.private.then(crate::view::lock_mark))
    .spacing(8)
    .align_y(Alignment::Center);
    let body: El<'a> = if manage {
        container(content)
            .width(Length::Fill)
            .padding(pad)
            .style(theme::round(
                if chosen {
                    theme::t().bg_selected
                } else {
                    Color::TRANSPARENT
                },
                6.0,
            ))
            .into()
    } else {
        button(content)
            .width(Length::Fill)
            .padding(pad)
            .on_press(msg)
            .style(theme::flat(chosen, 6.0))
            .into()
    };
    col = col.push(if manage {
        let open = app.chat.as_ref().and_then(|c| c.channel_menu.as_ref());
        let shown = row_actions_shown(&target, app.hovered_row.as_ref(), chosen, open);
        let more = container(row_more(target.clone(), "Channel actions", shown))
            .padding([0, 4])
            .align_right(Length::Fill)
            .center_y(Length::Fill);
        El::from(
            mouse_area(iced::widget::stack![body, more])
                .on_enter(Msg::RowHover(target.clone()))
                .on_exit(Msg::RowUnhover(target.clone()))
                .on_right_press(Msg::ChannelMenu(target))
                .on_press(Msg::ChanDragPress(DragItem::Voice(ch.id.clone())))
                .interaction(iced::mouse::Interaction::Pointer),
        )
    } else {
        body
    });
    for m in ui
        .snap
        .rooms
        .get(&ch.id)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        col = col.push(member_row(app, detail, &ch.id, m));
    }
    let Some(chat) = app.chat.as_ref().filter(|_| manage) else {
        return col.into();
    };
    // The people in the channel belong to it: a drag or a release on them is one on it.
    let item = DragItem::Voice(ch.id.clone());
    let mut area = mouse_area(col).on_release(Msg::ChanDragRelease(item));
    if chat.chan_drag.is_some() {
        let row = DragRow::Voice(ch.id.clone());
        area = area.on_move(move |p| Msg::ChanDragHover(row.clone(), p.y < HALF_ROW));
    }
    let at = drop_target(chat);
    let line =
        |half| (at == Some(&DropAt::Channel(ch.id.clone(), half))).then(|| drop_line(accent));
    Column::new()
        .push(line(Half::Upper))
        .push(area)
        .push(line(Half::Lower))
        .into()
}

pub(crate) fn subject(detail: &CommunityDetail, room: &ChannelId, m: &RoomMember) -> VoiceSubject {
    VoiceSubject {
        in_room: Some(room.0.clone()),
        is_me: m.is_me,
        mute: detail.perms.mute_members,
        deafen: detail.perms.deafen_members,
        move_members: detail.perms.move_members,
        server_muted: m.server_muted,
        server_deaf: m.server_deaf,
        others: detail
            .voice
            .iter()
            .map(|c| (c.id.0.clone(), c.name.clone()))
            .collect(),
    }
}

/// One thing a participant's row says about them: an icon with these words as its tooltip, or
/// the words alone. `danger` is for those that must stand out.
struct Flag {
    icon: Option<&'static [u8]>,
    words: &'static str,
    danger: bool,
}

fn member_flags(m: &RoomMember) -> Vec<Flag> {
    let flag = |on: bool, icon, words, danger| {
        on.then_some(Flag {
            icon,
            words,
            danger,
        })
    };
    [
        flag(
            m.server_muted,
            Some(icons::MIC_OFF_SERVER),
            "server muted",
            true,
        ),
        flag(
            m.muted && !m.server_muted,
            Some(icons::MIC_OFF),
            "muted",
            false,
        ),
        flag(m.deafened, Some(icons::HEADPHONES_OFF), "deafened", false),
        flag(m.camera, Some(icons::VIDEO), "camera", false),
        flag(m.screen, Some(icons::SCREEN), "sharing", false),
        flag(m.unverified, None, "not verified", true),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn member_row<'a>(
    _app: &'a App,
    detail: &'a CommunityDetail,
    room: &ChannelId,
    m: &'a RoomMember,
) -> El<'a> {
    let t = theme::t();
    // The speaking ring: a lit dot in front of the name.
    let dot = text("\u{25cf}")
        .size(10)
        .color(if m.speaking { t.success } else { t.text_faint });
    let mut r = Row::new()
        .push(dot)
        .push(
            text(m.name.as_str())
                .size(13)
                .color(if m.speaking { t.text } else { t.text_muted }),
        )
        .spacing(8)
        .align_y(Alignment::Center);
    for f in member_flags(m) {
        let color = if f.danger { t.danger } else { t.text_faint };
        r = r.push(match f.icon {
            Some(bytes) => icons::tip(
                icons::icon(bytes, 14.0, color),
                f.words,
                iced::widget::tooltip::Position::Top,
            ),
            None => text(f.words).size(11).color(color).into(),
        });
    }
    let who = (room.clone(), m.user.clone());
    let can = !voice_items(&subject(detail, room, m)).is_empty();
    let area = mouse_area(container(r).padding([2, 8]).width(Length::Fill));
    if can {
        area.on_right_press(v(VoiceMsg::Menu(Some(who)))).into()
    } else {
        area.into()
    }
}

/// The member menu as an overlay at the pointer, kept inside the window (like the user menu).
pub(crate) fn menu_overlay<'a>(app: &'a App, detail: &'a CommunityDetail) -> Option<El<'a>> {
    let (room, user) = app.voice.menu.as_ref()?;
    let m = app
        .voice
        .snap
        .rooms
        .get(room)?
        .iter()
        .find(|m| m.user == *user)?;
    let s = subject(detail, room, m);
    let n = voice_items(&s).len();
    #[allow(clippy::cast_precision_loss)]
    let height = n as f32 * 34.0 + 20.0;
    let (left, top) = menu_origin(
        app.voice.menu_at,
        MENU_WIDTH,
        height,
        crate::pointer::window(),
    );
    Some(opaque(
        mouse_area(
            container(opaque(member_menu(room, m, &s)))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    left,
                    top,
                    ..Padding::ZERO
                }),
        )
        .on_press(v(VoiceMsg::Menu(None)))
        .on_right_press(v(VoiceMsg::Menu(None))),
    ))
}

fn member_menu<'a>(room: &ChannelId, m: &RoomMember, s: &VoiceSubject) -> El<'a> {
    let items: Vec<El<'a>> = voice_items(s)
        .into_iter()
        .map(|i: VoiceItem| {
            let label = voice_item_label(&i, s);
            button(text(label).size(13))
                .width(Length::Fill)
                .padding([6, 12])
                .on_press(v(VoiceMsg::Moderate(room.clone(), m.user.clone(), i)))
                .style(theme::flat(false, 6.0))
                .into()
        })
        .collect();
    container(Column::with_children(items).spacing(2))
        .width(MENU_WIDTH)
        .padding(6)
        .style(theme::card)
        .into()
}

/// A call button: `label` is its tooltip, and `on` shows it filled.
fn control<'a>(
    bytes: &'static [u8],
    label: &str,
    on: bool,
    waiting: bool,
    msg: VoiceMsg,
    accent: Color,
) -> El<'a> {
    // While a start is under way the button waits (a press would be ignored).
    icon_button(
        bytes,
        label,
        (!waiting).then(|| v(msg)),
        if on { Look::On(accent) } else { Look::Plain },
        Size::Normal,
        iced::widget::tooltip::Position::Top,
    )
}

/// What is under way, in words: the waiting buttons alone would look as if the click was lost.
fn starting(p: &Panel) -> Option<String> {
    let under_way: Vec<&str> = [
        (p.camera_starting, p.camera.as_str()),
        (p.screen_starting, p.screen.as_str()),
    ]
    .into_iter()
    .filter_map(|(on, words)| on.then_some(words))
    .collect();
    (!under_way.is_empty()).then(|| under_way.join(" "))
}

/// The buttons of a call: mute, deafen, camera, screen, then `more` and leaving.
fn controls<'a>(p: &Panel, more: Option<El<'a>>, accent: Color) -> Row<'a, Msg> {
    let pick = |on: bool, yes: &'static [u8], no: &'static [u8]| if on { yes } else { no };
    Row::new()
        .push(control(
            pick(p.mute_on, icons::MIC_OFF, icons::MIC),
            &p.mute,
            p.mute_on,
            false,
            VoiceMsg::Mute,
            accent,
        ))
        .push(control(
            pick(p.deafen_on, icons::HEADPHONES_OFF, icons::HEADPHONES),
            &p.deafen,
            p.deafen_on,
            false,
            VoiceMsg::Deafen,
            accent,
        ))
        .push(control(
            pick(p.camera_on, icons::VIDEO, icons::VIDEO_OFF),
            &p.camera,
            p.camera_on,
            p.camera_starting,
            VoiceMsg::Camera,
            accent,
        ))
        .push(control(
            icons::SCREEN,
            &p.screen,
            p.screen_on,
            p.screen_starting,
            VoiceMsg::Screen,
            accent,
        ))
        .push(more)
        .push(icon_button(
            icons::PHONE_OFF,
            "Leave call",
            Some(v(VoiceMsg::Leave)),
            Look::Danger,
            Size::Normal,
            iced::widget::tooltip::Position::Top,
        ))
}

/// The call panel at the bottom of the sidebar while this device is in a room.
pub(super) fn call_panel<'a>(app: &'a App, accent: Color) -> Option<El<'a>> {
    let ui = &app.voice;
    if ui.snap.channel.is_none() {
        // Read in the conversation itself when that is open in the middle.
        let (channel, said) = ui.watch.notice.as_ref()?;
        let in_middle = app
            .chat
            .as_ref()
            .is_some_and(|c| c.nav == crate::state::Nav::Dm(channel.clone()));
        return (!in_middle).then(|| call_notice(said));
    }
    let p = panel(&ui.snap);
    let t = theme::t();
    let mut col = Column::new().spacing(6).padding(10);
    col = col.push(
        row![
            column![
                text(p.title.clone()).size(14).font(BOLD),
                text(p.status.clone()).size(11).color(t.text_faint),
            ]
            .width(Length::Fill),
            button(text("Open").size(12))
                .padding([3, 8])
                .on_press(v(VoiceMsg::OpenView))
                .style(theme::flat(false, 6.0)),
        ]
        .align_y(Alignment::Center),
    );
    if let Some(words) = starting(&p) {
        col = col.push(text(words).size(11).color(t.text_muted));
    }
    if let Some(n) = &ui.snap.note {
        col = col.push(text(n.clone()).size(11).color(t.danger));
    }
    let devices_button = control(
        icons::SETTINGS,
        "Audio and video devices",
        ui.devices_open,
        false,
        VoiceMsg::Devices,
        accent,
    );
    col = col.push(controls(&p, Some(devices_button), accent).spacing(4).wrap());
    if ui.devices_open {
        col = col.push(devices(app));
    }
    Some(
        container(column![rule::horizontal(1), col])
            .style(theme::bg(t.bg_sidebar))
            .into(),
    )
}

fn devices<'a>(app: &'a App) -> El<'a> {
    let ui = &app.voice;
    let mut items: Vec<El<'a>> = vec![];
    let groups = [
        (
            "MICROPHONE",
            DeviceKind::Mic,
            &ui.devices.mics,
            ui.chosen.mic.as_str(),
        ),
        (
            "CAMERA",
            DeviceKind::Camera,
            &ui.devices.cameras,
            ui.chosen.camera.as_str(),
        ),
        (
            "SPEAKERS",
            DeviceKind::Speaker,
            &ui.devices.speakers,
            ui.chosen.speaker.as_str(),
        ),
    ];
    for (title, kind, list, chosen) in groups {
        items.push(
            text(title)
                .size(11)
                .font(BOLD)
                .color(theme::t().text_faint)
                .into(),
        );
        let all = std::iter::once(("", "System default"))
            .chain(list.iter().map(|d| (d.id.as_str(), d.name.as_str())));
        for (id, name) in all {
            items.push(
                button(text(name.to_owned()).size(12))
                    .width(Length::Fill)
                    .padding([3, 8])
                    .on_press(v(VoiceMsg::Choose(kind, id.to_owned())))
                    .style(theme::flat(chosen == id, 4.0))
                    .into(),
            );
        }
    }
    items.push(
        button(
            text(if ui.share_audio {
                "Screen share includes sound: on"
            } else {
                "Screen share includes sound: off"
            })
            .size(12),
        )
        .padding([3, 8])
        .on_press(v(VoiceMsg::ShareAudio))
        .style(theme::flat(ui.share_audio, 4.0))
        .into(),
    );
    container(Column::with_children(items).spacing(3))
        .padding(6)
        .style(theme::inline_card)
        .into()
}

/// The full screen button.
fn fullscreen_button<'a>(ui: &crate::voice::VoiceUi) -> El<'a> {
    let (bytes, label) = if ui.fullscreen {
        (icons::SHRINK, "Leave full screen")
    } else {
        (icons::EXPAND, "Full screen")
    };
    icon_button(
        bytes,
        label,
        Some(v(VoiceMsg::Fullscreen)),
        Look::Plain,
        Size::Normal,
        iced::widget::tooltip::Position::Bottom,
    )
}

/// The tiles (or the people, while there is no video) and the control bar below them.
fn call_body<'a>(app: &'a App, accent: Color) -> El<'a> {
    let ui = &app.voice;
    let p = panel(&ui.snap);
    let body: El<'a> = if ui.snap.tiles.is_empty() {
        voices_only(app)
    } else {
        tiles(app, accent)
    };
    let bar = controls(&p, None, accent)
        .spacing(6)
        .padding([10, 16])
        .wrap();
    column![body, container(bar).center_x(Length::Fill)]
        .height(Length::Fill)
        .into()
}

/// The call view alone, filling the window (full screen).
pub(super) fn call_view<'a>(app: &'a App, accent: Color) -> El<'a> {
    let ui = &app.voice;
    let p = panel(&ui.snap);
    let t = theme::t();
    // A private room of the community shown has the lock here too.
    let private = app.chat.as_ref().and_then(|chat| {
        let crate::state::Nav::Channel(g, _) = &chat.nav else {
            return None;
        };
        let room = ui.snap.channel.as_ref()?;
        let detail = chat.detail(g)?;
        detail.voice.iter().find(|c| &c.id == room && c.private)
    });
    let header = row![
        icons::icon(icons::SPEAKER, 18.0, t.text_muted),
        text(p.title.clone()).size(18).font(SERIF),
    ]
    .push(private.map(|c| crate::view::lock_button(app, &c.id, true)))
    .push(space::horizontal())
    .push(starting(&p).map(|w| text(w).size(12).color(t.text_muted)))
    .extend([
        text(p.status.clone()).size(12).color(t.text_faint).into(),
        fullscreen_button(ui),
    ])
    .spacing(12)
    .align_y(Alignment::Center)
    .padding([12, 16]);
    container(column![header, rule::horizontal(1), call_body(app, accent)].height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Where the room is, for how its people show there (a persona, a nick).
fn room_nav(chat: &Chat, room: &ChannelId) -> Nav {
    chat.communities
        .iter()
        .find(|c| {
            chat.detail(&c.id)
                .is_some_and(|d| d.voice.iter().any(|v| &v.id == room))
        })
        .map_or_else(
            || Nav::Dm(room.clone()),
            |c| Nav::Channel(c.id.clone(), room.clone()),
        )
}

/// A participant as a round picture with the name below, both as the room's place shows them.
/// The ring around the picture is lit while they speak; it takes its room either way, so nothing
/// moves. Takes [`RoundLayout::cell`].
fn round_person<'a>(app: &'a App, m: &'a RoomMember, size: f32) -> El<'a> {
    let t = theme::t();
    let room = app.voice.snap.channel.as_ref();
    let (name, face): (String, El<'a>) = match app.chat.as_ref().zip(room) {
        Some((chat, room)) => {
            let nav = room_nav(chat, room);
            let name = chat
                .user_in(&nav, &m.user)
                .map_or_else(|| m.name.clone(), |u| u.name.clone());
            let face = face_in(app, chat, &nav, &m.user, &name, size, None);
            (name, face)
        }
        None => (m.name.clone(), avatar(None, &m.name, &m.user.0, size, None)),
    };
    let ring = if m.speaking {
        t.success
    } else {
        Color::TRANSPARENT
    };
    let face =
        container(face)
            .padding(3)
            .style(move |_: &iced::Theme| iced::widget::container::Style {
                border: iced::Border {
                    color: ring,
                    width: 3.0,
                    radius: (size / 2.0 + 3.0).into(),
                },
                ..Default::default()
            });
    let (width, height) = RoundLayout::cell(size);
    // Muted and deafened by the name; the camera and the screen show as their own tiles.
    let flags: Vec<Flag> = member_flags(m)
        .into_iter()
        .filter(|f| f.icon.is_some() && !matches!(f.words, "camera" | "sharing"))
        .collect();
    let name_width = width - flags.len() as f32 * 17.0;
    let mut line = Row::new()
        .push(
            container(
                text(name)
                    .size(13)
                    .wrapping(iced::widget::text::Wrapping::None)
                    .color(if m.speaking { t.text } else { t.text_muted }),
            )
            .max_width(name_width)
            .clip(true),
        )
        .spacing(4)
        .align_y(Alignment::Center);
    for f in flags {
        let color = if f.danger { t.danger } else { t.text_faint };
        line = line.push(f.icon.map(|bytes| {
            icons::tip(
                icons::icon(bytes, 13.0, color),
                f.words,
                iced::widget::tooltip::Position::Top,
            )
        }));
    }
    Column::new()
        .push(face)
        .push(line)
        .push(
            m.unverified
                .then(|| text("not verified").size(10).color(t.danger)),
        )
        .spacing(2)
        .align_x(Alignment::Center)
        .width(width)
        .height(height)
        .into()
}

/// No video: everybody in the room as round pictures, in the middle of the call's area.
fn voices_only<'a>(app: &'a App) -> El<'a> {
    let snap = &app.voice.snap;
    let members: &'a [RoomMember] = snap
        .channel
        .as_ref()
        .and_then(|c| snap.rooms.get(c))
        .map_or(&[], Vec::as_slice);
    iced::widget::responsive(move |area| {
        let lay = round_layout(members.len(), area.width - 32.0, area.height - 32.0);
        let mut rows = Column::new()
            .spacing(ROUND_GAP as u32)
            .align_x(Alignment::Center);
        for chunk in members.chunks(lay.cols) {
            let mut r = Row::new().spacing(ROUND_GAP as u32);
            for m in chunk {
                r = r.push(round_person(app, m, lay.size));
            }
            rows = rows.push(r);
        }
        container(scrollable(container(rows).center_x(Length::Fill)))
            .padding(16)
            .center(Length::Fill)
            .into()
    })
    .into()
}

/// A participant without a camera picture, as a tile among the pictures.
fn avatar_tile<'a>(app: &'a App, m: &'a RoomMember, size: f32) -> El<'a> {
    let t = theme::t();
    container(round_person(app, m, size))
        .center(Length::Fill)
        .clip(true)
        .style(move |_: &iced::Theme| iced::widget::container::Style {
            border: iced::Border {
                color: t.border,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        })
        .into()
}

fn tile_el<'a>(app: &'a App, t: &'a VideoTile, height: impl Into<Length>, big: bool) -> El<'a> {
    let th = theme::t();
    let ui = &app.voice;
    let focused = ui.focus.as_deref() == Some(t.tile.id.as_str());
    let pic: El<'a> = match ui.frames.picture(t) {
        Some(p) => iced::widget::image(p.handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Contain)
            .into(),
        None => container(muted("Waiting for video..."))
            .center(Length::Fill)
            .into(),
    };
    let label = match t.tile.kind {
        TileKind::Camera => t.name.clone(),
        TileKind::Screen => format!("{} (screen)", t.name),
    };
    let unverified = ui
        .snap
        .rooms
        .values()
        .flatten()
        .any(|m| m.connection_id == t.tile.connection_id && m.unverified);
    let mut caption = Row::new().push(text(label).size(12).font(SEMI)).spacing(8);
    if unverified {
        caption = caption.push(text("not verified").size(11).color(th.danger));
    }
    let mut col = Column::new().push(pic).push(caption);
    if t.tile.kind == TileKind::Screen && !t.tile.local {
        let (vol, muted_) = ui
            .snap
            .screen_volume
            .get(&t.tile.connection_id)
            .copied()
            .unwrap_or((1.0, false));
        let conn = t.tile.connection_id.clone();
        let conn2 = conn.clone();
        col = col.push(
            row![
                button(text(if muted_ { "Unmute sound" } else { "Mute sound" }).size(11))
                    .padding([2, 6])
                    .on_press(v(VoiceMsg::ScreenMute(conn)))
                    .style(theme::secondary),
                slider(0.0..=1.5, vol, move |x| v(VoiceMsg::ScreenVolume(
                    conn2.clone(),
                    x
                )))
                .step(0.05_f32)
                .width(120),
                text(format!("{}%", (vol * 100.0).round()))
                    .size(11)
                    .color(th.text_faint),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        );
    }
    let ring = if focused { th.accents[0] } else { th.border };
    let _ = big;
    mouse_area(
        container(col.spacing(3))
            .padding(4)
            .height(height)
            .width(Length::Fill)
            .style(move |_: &iced::Theme| iced::widget::container::Style {
                border: iced::Border {
                    color: ring,
                    width: if focused { 2.0 } else { 1.0 },
                    radius: 8.0.into(),
                },
                ..Default::default()
            }),
    )
    .on_press(v(VoiceMsg::Focus(if focused {
        None
    } else {
        Some(t.tile.id.clone())
    })))
    .into()
}

fn tiles<'a>(app: &'a App, _accent: Color) -> El<'a> {
    let ui = &app.voice;
    let (w, h) = app.call_size();
    let by_id = |id: &str| ui.snap.tiles.iter().find(|t| t.tile.id == id);
    let room: &[RoomMember] = ui
        .snap
        .channel
        .as_ref()
        .and_then(|c| ui.snap.rooms.get(c))
        .map_or(&[], Vec::as_slice);
    let members = crate::voice::avatar_members(&ui.snap.tiles, room);
    if ui.speaker_view() {
        let arr = ui.arrangement();
        let main = arr.main.as_deref().and_then(by_id);
        let mut thumbs = Row::new().spacing(6);
        for id in &arr.others {
            if let Some(t) = by_id(id) {
                thumbs = thumbs
                    .push(container(tile_el(app, t, 110.0, false)).width(crate::voice::THUMB_W));
            }
        }
        for m in &members {
            thumbs = thumbs.push(
                container(avatar_tile(app, m, 56.0))
                    .width(crate::voice::THUMB_W)
                    .height(110.0),
            );
        }
        let mut col = Column::new().spacing(6).padding(8).height(Length::Fill);
        if let Some(m) = main {
            col = col.push(tile_el(app, m, Length::Fill, true));
        }
        // Room under the tiles for the scrollbar, so it does not cover their name labels.
        let strip = scrollable(container(thumbs).padding(iced::Padding::ZERO.bottom(12)))
            .direction(iced::widget::scrollable::Direction::Horizontal(
                iced::widget::scrollable::Scrollbar::default(),
            ));
        col = col.push(container(strip).center_x(Length::Fill));
        col.into()
    } else {
        let n = ui.snap.tiles.len() + members.len();
        let (cols, rows) = crate::voice::grid_dims(n, w / h);
        let cell_h = ((h - 40.0) / rows as f32).max(90.0);
        let mut cells: Vec<El<'a>> = ui
            .snap
            .tiles
            .iter()
            .map(|t| tile_el(app, t, cell_h, false))
            .collect();
        let face = (cell_h - 64.0)
            .min(w / cols as f32 - 48.0)
            .clamp(48.0, 128.0);
        cells.extend(
            members
                .iter()
                .map(|m| container(avatar_tile(app, m, face)).height(cell_h).into()),
        );
        let mut grid = Column::new()
            .spacing(crate::voice::GRID_GAP as u32)
            .padding(8);
        let mut cells = cells.into_iter();
        for _ in 0..rows {
            let mut r = Row::new().spacing(crate::voice::GRID_GAP as u32);
            let mut filled = 0;
            for c in cells.by_ref().take(cols) {
                r = r.push(c);
                filled += 1;
            }
            for _ in filled..cols {
                r = r.push(space().width(Length::Fill));
            }
            grid = grid.push(r);
        }
        grid.height(Length::Fill).into()
    }
}

// ---- DM calls (V1j2) ----------------------------------------------------------------------

/// The call control in a DM's header: a button to start a call, "Join call" while one goes on in
/// this chat, or a note that this device is in it (the web's phone button).
pub(crate) fn dm_call_control<'a>(app: &'a App, dm: &ChannelId) -> Option<El<'a>> {
    if !app.backend.voice_available() {
        return None;
    }
    let accent = theme::accent(app.accent);
    Some(match crate::voice::dm_call(&app.voice.snap, dm) {
        crate::voice::DmCall::InCall => text(
            app.voice
                .snap
                .calling
                .clone()
                .unwrap_or_else(|| "In the call".to_owned()),
        )
        .size(12)
        .color(theme::t().text_muted)
        .into(),
        crate::voice::DmCall::Join => icon_button(
            icons::PHONE,
            "Join call",
            Some(v(VoiceMsg::Call(dm.clone()))),
            Look::On(accent),
            Size::Normal,
            iced::widget::tooltip::Position::Bottom,
        ),
        crate::voice::DmCall::Start => icon_button(
            icons::PHONE,
            "Start a call",
            Some(v(VoiceMsg::Call(dm.clone()))),
            Look::Plain,
            Size::Normal,
            iced::widget::tooltip::Position::Bottom,
        ),
    })
}

/// Why a call between two was ended, with a button that takes the line away.
pub(crate) fn call_notice<'a>(said: &str) -> El<'a> {
    row![
        text(said.to_owned())
            .size(13)
            .color(theme::t().text_muted)
            .width(Length::Fill),
        icon_button(
            icons::CLOSE,
            "Dismiss",
            Some(v(VoiceMsg::DismissNotice)),
            Look::Plain,
            Size::Small,
            iced::widget::tooltip::Position::Top,
        ),
    ]
    .spacing(8)
    .padding([6, 12])
    .align_y(Alignment::Center)
    .into()
}

/// The lines of a DM's ended calls and of the changes of its people, oldest first.
pub(crate) fn call_lines_of(
    app: &App,
    chat: &crate::state::Chat,
    dm: &ChannelId,
) -> Vec<crate::calls::CallLine> {
    let nav = crate::state::Nav::Dm(dm.clone());
    let name = |u: &crate::backend::UserId| chat.user_name_in(&nav, u);
    let mut lines = app.voice.records.get(dm).map_or_else(Vec::new, |r| {
        crate::calls::call_lines(r, &chat.me.id, &name)
    });
    if let Some(changes) = chat.people_changes.get(dm) {
        lines.extend(crate::calls::people_lines(changes, &chat.me.id, &name));
        lines.sort_by_key(|l| l.timestamp);
    }
    lines
}

/// An ended call, or a change of the people, between the messages: a centred muted line with the time.
pub(crate) fn call_line<'a>(line: &crate::calls::CallLine, tz_offset_min: i32) -> El<'a> {
    container(
        row![
            rule::horizontal(1),
            text(format!(
                "{}  {}",
                line.text,
                crate::state::format_time(line.timestamp, tz_offset_min)
            ))
            .size(12)
            .color(theme::t().text_muted),
            rule::horizontal(1)
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .padding([6, 20])
    .into()
}

/// The incoming calls as cards in the top right corner of the window: who calls, Accept and
/// Decline. Nothing steals focus; a ring that stops takes its card away.
pub(crate) fn incoming_overlay(app: &App) -> Option<El<'_>> {
    let rings = &app.voice.snap.rings;
    if rings.is_empty() {
        return None;
    }
    let chat = app.chat.as_ref()?;
    let mut col = Column::new().spacing(8).align_x(Alignment::End);
    for r in rings {
        let group = chat
            .dm(&r.channel)
            .filter(|d| d.group)
            .map(crate::backend::DmChannel::title);
        let mut who = column![
            text(format!("{} is calling", chat.caller_name(r)))
                .size(14)
                .font(BOLD)
        ]
        .spacing(2);
        if let Some(g) = group {
            who = who.push(muted(g));
        }
        if r.muted {
            who = who.push(muted("Silent: this chat is muted"));
        }
        col = col.push(
            container(
                row![
                    who,
                    button(text("Accept").size(13).color(theme::t().bg_main))
                        .padding([6, 12])
                        .on_press(v(VoiceMsg::Accept(r.channel.clone())))
                        .style(|_, status| {
                            let t = theme::t();
                            iced::widget::button::Style {
                                background: Some(iced::Background::Color(Color {
                                    a: if matches!(status, iced::widget::button::Status::Hovered) {
                                        0.85
                                    } else {
                                        1.0
                                    },
                                    ..t.success
                                })),
                                text_color: t.bg_main,
                                border: iced::Border {
                                    radius: 6.0.into(),
                                    ..iced::Border::default()
                                },
                                ..iced::widget::button::Style::default()
                            }
                        }),
                    button(text("Decline").size(13))
                        .padding([6, 12])
                        .on_press(v(VoiceMsg::Decline(r.channel.clone())))
                        .style(theme::danger),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([10, 14])
            .style(theme::card),
        );
    }
    Some(
        container(opaque(col))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End)
            // Below the header: its buttons (Call, Search) stay within reach while it rings.
            .padding(Padding {
                top: 60.0,
                right: 16.0,
                ..Padding::ZERO
            })
            .into(),
    )
}

/// The floating preview over the pages other than the call view: the share or the speaker, small.
/// Press and drag moves it; a click opens the call view.
pub(crate) fn preview_overlay(app: &App) -> Option<El<'_>> {
    let ui = &app.voice;
    if !ui.preview_shown() {
        return None;
    }
    let t = ui.preview_tile()?;
    let th = theme::t();
    let pic: El<'_> = match ui.frames.picture(t) {
        Some(p) => iced::widget::image(p.handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Contain)
            .into(),
        None => container(muted("Waiting for video..."))
            .center(Length::Fill)
            .into(),
    };
    let label = match t.tile.kind {
        TileKind::Camera => t.name.clone(),
        TileKind::Screen => format!("{} (screen)", t.name),
    };
    let card = mouse_area(
        container(column![pic, text(label).size(11).font(SEMI)].spacing(2))
            .padding(4)
            .width(crate::voice::PREVIEW_W)
            .height(crate::voice::PREVIEW_H)
            .style(move |_: &iced::Theme| iced::widget::container::Style {
                background: Some(th.bg_sidebar.into()),
                border: iced::Border {
                    color: th.accents[0],
                    width: 2.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            }),
    )
    .on_press(v(VoiceMsg::PreviewPress))
    .interaction(iced::mouse::Interaction::Grab);
    let at = ui.preview_origin(crate::pointer::window());
    Some(
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(Padding {
                left: at.x,
                top: at.y,
                ..Padding::ZERO
            })
            .into(),
    )
}

#[cfg(test)]
mod flag_tests {
    use super::*;

    #[test]
    fn every_state_of_a_participant_has_its_icon_and_words() {
        let flags = |m: &RoomMember| {
            member_flags(m)
                .into_iter()
                .map(|f| (f.icon, f.words, f.danger))
                .collect::<Vec<_>>()
        };
        assert!(flags(&RoomMember::default()).is_empty());
        let all = RoomMember {
            muted: true,
            deafened: true,
            camera: true,
            screen: true,
            unverified: true,
            ..RoomMember::default()
        };
        assert_eq!(
            flags(&all),
            [
                (Some(icons::MIC_OFF), "muted", false),
                (Some(icons::HEADPHONES_OFF), "deafened", false),
                (Some(icons::VIDEO), "camera", false),
                (Some(icons::SCREEN), "sharing", false),
                // In words, not as a lock: that reads as "secure".
                (None, "not verified", true),
            ]
        );
        // A moderator's mute is said once, as that, with its own picture.
        let server = RoomMember {
            muted: true,
            server_muted: true,
            ..RoomMember::default()
        };
        assert_eq!(
            flags(&server),
            [(Some(icons::MIC_OFF_SERVER), "server muted", true)]
        );
        assert_ne!(icons::MIC_OFF_SERVER, icons::MIC_OFF);
    }

    #[test]
    fn a_camera_or_share_that_is_starting_is_said_in_words() {
        let mut p = crate::voice::panel(&crate::voice::VoiceSnapshot::default());
        assert_eq!(starting(&p), None);
        p.camera_starting = true;
        p.camera = "Starting camera...".into();
        assert_eq!(starting(&p).as_deref(), Some("Starting camera..."));
        p.screen_starting = true;
        p.screen = "Starting share...".into();
        assert_eq!(
            starting(&p).as_deref(),
            Some("Starting camera... Starting share...")
        );
    }
}
