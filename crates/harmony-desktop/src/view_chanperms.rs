// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The Permissions dialog of a channel or category. State and messages are in
//! [`crate::chanperms`]; opening and saving are in `app/chanperms.rs`.

use iced::widget::{
    Column, Row, button, center, checkbox, column, container, mouse_area, opaque, row, scrollable,
    text, text_input, toggler,
};
use iced::{Alignment, Length};

use crate::app::{App, Msg};
use crate::chanperms::{
    CHANNEL_SCOPE, ChanPermsMsg as C, Editor, Kind, Pick, Tri, can_view, member_viewers,
    set_can_view, set_private, set_tri, subjects,
    tri,
};
use crate::roles::GROUPS;
use crate::theme;
use crate::view::{BOLD, El, SEMI, SERIF, muted};

fn msg(m: C) -> Msg {
    Msg::ChanPerms(m)
}

pub fn dialog<'a>(app: &'a App, e: &'a Editor) -> El<'a> {
    let accent = theme::accent(app.accent);
    let what = if e.category { "category" } else { "channel" };
    let title = if e.category {
        format!("Permissions of {}", e.name)
    } else {
        format!("Permissions of #{}", e.name)
    };
    let mut col = Column::new()
        .spacing(14)
        .push(text(title).size(20).font(SERIF));
    let Some(loaded) = &e.loaded else {
        col = col.push(muted(if e.error.is_some() { "" } else { "Loading..." }));
        col = col.extend(error(e));
        return wide(col.push(buttons(e, false)).into());
    };

    if loaded.has_parent {
        let note = if e.synced() {
            format!(
                "Synced with the category {}: it uses the category's permissions. Changing anything here stops the sync.",
                loaded.parent_name
            )
        } else {
            format!("Not synced with the category {}.", loaded.parent_name)
        };
        col = col.push(
            column![
                toggler(e.synced())
                    .label("Synced with category")
                    .on_toggle_maybe(
                        e.may_sync(!e.synced()).then_some(|v| msg(C::Synced(v))),
                    ),
                muted(note),
            ]
            .spacing(4),
        );
    }

    col = col.push(
        column![
            toggler(e.private())
                .label(format!("Private {what}"))
                .font(SEMI)
                .on_toggle_maybe(
                    e.may(|l| set_private(l, &e.everyone, !e.private()))
                        .then_some(|v| msg(C::Private(v))),
                ),
            muted(format!(
                "Only the roles and people chosen below can see this {what}. Admins always can."
            )),
        ]
        .spacing(4),
    );
    if e.private() {
        col = col.push(who_can_see(e, accent));
    }

    col = col.push(
        button(
            text(if e.advanced {
                "Advanced  (hide)"
            } else {
                "Advanced  (show)"
            })
            .size(13)
            .font(SEMI),
        )
        .padding([6, 10])
        .on_press(msg(C::Advanced(!e.advanced)))
        .style(theme::flat(false, 6.0)),
    );
    if e.advanced {
        col = col.push(advanced(e, accent));
    }
    if e.rights.as_ref().is_some_and(|r| !r.owner) {
        col = col.push(muted(
            "Greyed out choices are ones you may not make: you can only change what you may do here yourself, and only deny or take away from roles and people below your highest role.",
        ));
    }
    col = col.extend(error(e));
    let body = scrollable(col.padding(iced::Padding::ZERO.right(12)))
        .height(Length::Shrink)
        .spacing(4);
    wide(
        column![container(body).max_height(520), buttons(e, true)]
            .spacing(14)
            .into(),
    )
}

fn error(e: &Editor) -> Option<El<'_>> {
    e.error
        .as_deref()
        .map(|m| text(m).size(13).color(theme::t().danger).into())
}

fn wide<'a>(content: El<'a>) -> El<'a> {
    let card = container(content).padding(24).width(560).style(theme::card);
    opaque(
        mouse_area(
            container(center(opaque(card)))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(theme::scrim),
        )
        .on_press(Msg::CloseDialog),
    )
}

fn buttons<'a>(e: &Editor, loaded: bool) -> El<'a> {
    let can_save = loaded && !e.busy && e.patch().is_some();
    row![
        iced::widget::space::horizontal(),
        button(text("Cancel"))
            .padding([8, 14])
            .on_press(Msg::CloseDialog)
            .style(theme::flat(false, 8.0)),
        button(text(if e.busy { "Saving..." } else { "Save" }).font(SEMI))
            .padding([8, 18])
            .on_press_maybe(can_save.then_some(msg(C::Save)))
            .style(theme::primary(theme::t().accent)),
    ]
    .spacing(8)
    .into()
}

fn who_can_see<'a>(e: &'a Editor, accent: iced::Color) -> El<'a> {
    let list = e.effective();
    let mut col = Column::new()
        .spacing(6)
        .push(text("Who can see it").size(14).font(BOLD));
    if e.roles.is_empty() {
        col = col.push(muted("This community has no roles yet. Make one in Roles."));
    }
    for (id, name) in &e.roles {
        let id = id.clone();
        col = col.push(
            checkbox(can_view(list, Kind::Role, &id))
                .label(name.as_str())
                .on_toggle_maybe(
                    e.may(|l| set_can_view(l, Kind::Role, &id, !can_view(list, Kind::Role, &id)))
                        .then(|| {
                            let id = id.clone();
                            move |v| msg(C::RoleView(id.clone(), v))
                        }),
                ),
        );
    }
    for fid in member_viewers(list) {
        let label = e.label(Kind::Member, fid);
        let fid = fid.to_owned();
        let allowed = e.may(|l| set_can_view(l, Kind::Member, &fid, false));
        col = col.push(
            row![
                text(label).size(14),
                button(text("Remove").size(12))
                    .padding([2, 8])
                    .on_press_maybe(allowed.then(|| msg(C::RemoveMember(fid))))
                    .style(theme::flat(false, 4.0)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    col = col.push(if e.picking == Some(Pick::Viewer) {
        member_picker(e, accent)
    } else {
        button(text("Add member...").size(13))
            .padding([6, 12])
            .on_press(msg(C::Picking(Some(Pick::Viewer))))
            .style(theme::secondary)
            .into()
    });
    container(col)
        .padding(12)
        .width(Length::Fill)
        .style(theme::chip)
        .into()
}

fn member_picker<'a>(e: &'a Editor, accent: iced::Color) -> El<'a> {
    let mut col = Column::new().spacing(2).push(
        text_input("Find a member", &e.filter)
            .on_input(|s| msg(C::Filter(s)))
            .padding(8)
            .style(theme::input(accent)),
    );
    for (fid, name) in e.matching_members() {
        col = col.push(
            button(text(name.as_str()).size(13))
                .width(Length::Fill)
                .padding([4, 8])
                .on_press(msg(C::Picked(fid.clone())))
                .style(theme::flat(false, 4.0)),
        );
    }
    col = col.push(
        button(text("Cancel").size(12))
            .padding([2, 8])
            .on_press(msg(C::Picking(None)))
            .style(theme::flat(false, 4.0)),
    );
    col.into()
}

/// The roles and members that can be picked in the advanced part.
fn subject_chips<'a>(e: &'a Editor) -> Vec<(Kind, String)> {
    let mut v = vec![(Kind::Role, e.everyone.clone())];
    v.extend(e.roles.iter().map(|(id, _)| (Kind::Role, id.clone())));
    for s in subjects(e.effective()) {
        if s.0 == Kind::Member && !v.contains(&s) {
            v.push(s);
        }
    }
    if let Some(s) = &e.subject
        && !v.contains(s)
    {
        v.push(s.clone());
    }
    v
}

fn advanced<'a>(e: &'a Editor, accent: iced::Color) -> El<'a> {
    let list = e.effective();
    let mut col = Column::new().spacing(8).push(muted(
        "Pick a role or a member, then choose for each permission: allow, leave to the role's own permissions, or deny.",
    ));
    let mut chips = Row::new().spacing(4);
    let mut lines = Column::new().spacing(4);
    for (n, (kind, id)) in subject_chips(e).into_iter().enumerate() {
        let picked = e.subject.as_ref() == Some(&(kind, id.clone()));
        let marked = list.iter().any(|o| o.kind == kind && o.id == id);
        let label = format!("{}{}", e.label(kind, &id), if marked { " *" } else { "" });
        chips = chips.push(
            button(text(label).size(12))
                .padding([4, 8])
                .on_press(msg(C::Subject(kind, id)))
                .style(theme::flat(picked, 6.0)),
        );
        if n % 4 == 3 {
            lines = lines.push(std::mem::replace(&mut chips, Row::new().spacing(4)));
        }
    }
    lines = lines.push(chips);
    col = col.push(lines);
    col = col.push(if e.picking == Some(Pick::Subject) {
        member_picker(e, accent)
    } else {
        button(text("Add member...").size(13))
            .padding([6, 12])
            .on_press(msg(C::Picking(Some(Pick::Subject))))
            .style(theme::secondary)
            .into()
    });
    if let Some((kind, id)) = &e.subject {
        col = col.push(
            row![
                text(e.label(*kind, id)).size(14).font(BOLD),
                button(text("Reset all").size(12))
                    .padding([2, 8])
                    .on_press_maybe(
                        e.may(|l| l.retain(|o| !(o.kind == *kind && o.id == *id)))
                            .then(|| msg(C::ClearSubject)),
                    )
                    .style(theme::flat(false, 4.0)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
        for p in GROUPS
            .iter()
            .flat_map(|g| g.perms)
            .filter(|p| p.bit & CHANNEL_SCOPE != 0)
        {
            let now = tri(list, *kind, id, p.bit);
            // The choice that is made already stays.
            let open = [Tri::Allow, Tri::Inherit, Tri::Deny]
                .map(|to| to == now || e.may(|l| set_tri(l, *kind, id, p.bit, to)));
            col = col.push(perm_row(p.label, p.help, p.bit, now, open));
        }
    } else {
        col = col.push(muted("Nothing picked yet."));
    }
    container(col)
        .padding(12)
        .width(Length::Fill)
        .style(theme::chip)
        .into()
}

type SegStyle = Box<dyn Fn(&iced::Theme, button::Status) -> button::Style>;

fn perm_row<'a>(label: &'a str, help: &'a str, bit: u64, now: Tri, open: [bool; 3]) -> El<'a> {
    let seg = |text_: &'static str, to: Tri, open: bool| {
        let on = now == to;
        let style: SegStyle = match (to, on) {
            (Tri::Allow, true) => Box::new(theme::primary(theme::t().accent)),
            (Tri::Deny, true) => Box::new(theme::danger),
            _ => Box::new(theme::flat(on, 6.0)),
        };
        button(text(text_).size(12))
            .padding([3, 9])
            .on_press_maybe(open.then(|| msg(C::SetPerm(bit, to))))
            .style(style)
    };
    row![
        column![text(label).size(13), muted(help).size(11)]
            .spacing(1)
            .width(Length::Fill),
        row![
            seg("Allow", Tri::Allow, open[0]),
            seg("Inherit", Tri::Inherit, open[1]),
            seg("Deny", Tri::Deny, open[2])
        ]
        .spacing(2),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}
