// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The widgets of the Roles tab and of the role checklist on a profile. State and messages are
//! in [`crate::roles`].

use iced::widget::{
    Column, Row, button, checkbox, column, container, row, scrollable, space, text, text_input,
};
use iced::{Alignment, Color, Length};

use crate::icons::{self, Look, Size, icon_button};
use crate::app::{App, Msg};
use crate::backend::{RoleInfo, RoleSet};
use crate::moderation::{ModMsg, ModState};
use crate::roles::{
    GROUPS, MemberRoles, MemberRolesMsg, PALETTE, RoleDraft, RolesMsg as R, RolesTab,
};
use crate::theme;
use crate::view::{BOLD, El, SEMI, muted};

fn msg(m: R) -> Msg {
    ModMsg::Roles(m).into()
}

/// A round colour dot; grey for a role without a colour.
fn swatch<'a>(color: Option<[u8; 3]>, size: f32) -> El<'a> {
    let c = color.map_or(theme::t().text_faint, |[r, g, b]| Color::from_rgb8(r, g, b));
    container(space::horizontal())
        .width(size)
        .height(size)
        .style(theme::round(c, size / 2.0))
        .into()
}

fn small<'a>(label: &'a str, m: Option<Msg>) -> iced::widget::Button<'a, Msg> {
    button(text(label).size(13))
        .padding([6, 12])
        .on_press_maybe(m)
        .style(theme::secondary)
}

pub fn tab<'a>(app: &'a App, m: &'a ModState) -> El<'a> {
    let Some(t) = &m.roles else {
        return muted("Loading the roles...").into();
    };
    let head = column![
        text("Roles").size(22).font(BOLD),
        muted("Roles give people a colour and permissions. A role can only be changed by people whose highest role is above it."),
    ]
    .spacing(6);
    let editor: El<'a> = match t.selected_role() {
        Some(r) => editor(app, m, t, r),
        None => muted("Choose a role.").into(),
    };
    column![
        head,
        row![list(m, t), container(editor).width(Length::Fill)].spacing(24),
    ]
    .spacing(16)
    .into()
}

fn list<'a>(m: &'a ModState, t: &'a RolesTab) -> El<'a> {
    let mut col = Column::new().spacing(4).width(290);
    for r in &t.set.roles {
        let selected = t.selected.as_ref() == Some(&r.id);
        let mut name = r.name.clone();
        if t.dirty(r) {
            name.push_str("  •");
        }
        let locked = !t.set.can_edit(r);
        let label = column![
            text(name).size(14).font(SEMI),
            muted(if t.set.is_everyone(r) {
                "Everyone, always"
            } else if locked {
                "Above your role: read only"
            } else {
                ""
            })
            .size(11),
        ]
        .spacing(0);
        let arrows: El<'a> = if t.set.is_everyone(r) {
            space::horizontal().width(52).into()
        } else {
            let can = |up: bool| {
                (!m.busy && t.set.moved(&r.id, up).is_some())
                    .then(|| msg(R::Move(r.id.clone(), up)))
            };
            row![
                icon_button(
                    icons::UP,
                    "Move up",
                    can(true),
                    Look::Plain,
                    Size::Small,
                    iced::widget::tooltip::Position::Top,
                ),
                icon_button(
                    icons::DOWN,
                    "Move down",
                    can(false),
                    Look::Plain,
                    Size::Small,
                    iced::widget::tooltip::Position::Top,
                ),
            ]
            .spacing(2)
            .into()
        };
        col = col.push(
            row![
                arrows,
                button(
                    row![swatch(r.color, 12.0), label.width(Length::Fill)]
                        .spacing(8)
                        .align_y(Alignment::Center)
                )
                .width(Length::Fill)
                .padding([6, 10])
                .on_press(msg(R::Select(r.id.clone())))
                .style(theme::flat(selected, 6.0)),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        );
    }
    col = col.push(space::vertical().height(6));
    col = col.push(muted("New role").size(12));
    let mut add = button(text("Add").size(13))
        .padding([6, 12])
        .style(theme::secondary);
    if !m.busy {
        add = add.on_press(msg(R::Create));
    }
    col = col.push(
        row![
            text_input("Name, like Helpers", &t.new_name)
                .on_input(|s| msg(R::NewName(s)))
                .on_submit(msg(R::Create))
                .padding(7),
            add,
        ]
        .spacing(6),
    );
    col.into()
}

fn editor<'a>(app: &'a App, m: &'a ModState, t: &'a RolesTab, r: &'a RoleInfo) -> El<'a> {
    let accent = theme::accent(app.accent);
    let d: RoleDraft = t.draft_of(r);
    let set: &RoleSet = &t.set;
    let editable = set.can_edit(r) && !m.busy;
    let everyone = set.is_everyone(r);
    let mut col = Column::new().spacing(14);
    col = col.push(text(r.name.as_str()).size(18).font(BOLD));
    if !set.can_edit(r) {
        col = col.push(muted(
            "This role is at or above your highest role, so you can look but not change it.",
        ));
    }

    // Save, discard, delete.
    if set.can_edit(r) {
        let dirty = t.dirty(r);
        let mut save = button(text(if m.busy { "Saving..." } else { "Save" }).font(SEMI))
            .padding([8, 18])
            .style(theme::primary(accent));
        if dirty && !m.busy {
            save = save.on_press(msg(R::Save));
        }
        let mut bar = row![
            save,
            small("Discard", (dirty && !m.busy).then(|| msg(R::Discard)))
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if !everyone {
            bar = bar.push(space::horizontal());
            if t.confirm_delete.as_ref() == Some(&r.id) {
                bar = bar
                    .push(muted("Members lose this role."))
                    .push(small("Keep it", Some(msg(R::CancelDelete))))
                    .push(
                        button(text("Delete").size(13))
                            .padding([6, 12])
                            .on_press_maybe((!m.busy).then(|| msg(R::Delete)))
                            .style(theme::danger),
                    );
            } else {
                bar = bar.push(small("Delete role", (!m.busy).then(|| msg(R::AskDelete))));
            }
        }
        col = col.push(bar);
    }

    // Name.
    let name: El<'a> = if everyone {
        muted("@everyone can't be renamed or deleted. It is what every member has.").into()
    } else {
        column![
            muted("Name"),
            text_input("Role name", &d.name)
                .on_input_maybe(editable.then_some(|s| msg(R::Name(s))))
                .padding(8),
        ]
        .spacing(4)
        .into()
    };
    col = col.push(name);

    // Colour.
    if !everyone {
        let mut dots = Row::new().spacing(6).align_y(Alignment::Center);
        for rgb in PALETTE {
            dots = dots.push(
                button(swatch(Some(rgb), 16.0))
                    .padding(3)
                    .on_press_maybe(editable.then(|| msg(R::Palette(rgb))))
                    .style(theme::flat(
                        crate::roles::hex_of(Some(rgb)) == d.color,
                        12.0,
                    )),
            );
        }
        dots = dots.push(small(
            "No colour",
            editable.then(|| msg(R::Color(String::new()))),
        ));
        col = col.push(
            column![
                muted("Colour"),
                row![
                    text_input("#5a8dee", &d.color)
                        .on_input_maybe(editable.then_some(|s| msg(R::Color(s))))
                        .width(110)
                        .padding(8),
                    dots,
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            ]
            .spacing(4),
        );
        col = col.push(
            column![
                checkbox(d.hoist)
                    .label("Show members separately in the member list")
                    .on_toggle_maybe(editable.then_some(|v| msg(R::Hoist(v)))),
                checkbox(d.mentionable)
                    .label("Anyone can mention this role")
                    .on_toggle_maybe(editable.then_some(|v| msg(R::Mentionable(v)))),
            ]
            .spacing(6),
        );
    }

    // Permissions.
    col = col.push(text("Permissions").size(16).font(BOLD));
    for g in GROUPS {
        col = col.push(
            text(g.title)
                .size(12)
                .font(BOLD)
                .color(theme::t().text_faint),
        );
        for p in g.perms {
            let on = d.permissions & p.bit != 0;
            // Turning one off is always fine; turning one on needs it to be held.
            let can = editable && (on || set.can_grant(p.bit));
            let bit = p.bit;
            col = col.push(
                column![
                    checkbox(on)
                        .label(p.label)
                        .on_toggle_maybe(can.then_some(move |v| msg(R::Perm(bit, v)))),
                    row![
                        space::horizontal().width(26),
                        muted(p.help).size(12),
                        text(if p.danger { "  Powerful" } else { "" })
                            .size(11)
                            .font(SEMI)
                            .color(theme::t().danger),
                    ],
                ]
                .spacing(1),
            );
        }
    }
    if set.can_edit(r) {
        col = col.push(muted(
            "Greyed-out permissions are ones you don't have yourself, so you can't give them.",
        ));
    }

    col.into()
}

/// The "Manage roles" part of a profile: a button, then the checklist.
pub fn member_roles<'a>(app: &'a App, state: Option<&'a MemberRoles>) -> El<'a> {
    let accent = theme::accent(app.accent);
    let Some(s) = state else {
        return small("Manage roles", Some(MemberRolesMsg::Open.into_msg())).into();
    };
    let mut col = Column::new().spacing(6);
    col = col.push(text("Manage roles").font(SEMI).size(13));
    let Some(set) = &s.set else {
        return col
            .push(match &s.note {
                Some(n) => muted(n.as_str()),
                None => muted("Loading the roles..."),
            })
            .into();
    };
    let mut list = Column::new().spacing(4);
    for r in set.roles.iter().filter(|r| set.can_assign(r)) {
        let id = r.id.clone();
        list = list.push(
            row![
                checkbox(s.chosen.contains(&r.id))
                    .label(r.name.as_str())
                    .on_toggle_maybe((!s.locked && !s.busy).then(move || {
                        let id = id.clone();
                        move |v| Msg::MemberRoles(MemberRolesMsg::Toggle(id.clone(), v))
                    })),
                swatch(r.color, 10.0),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    col = col.push(scrollable(list).height(Length::Shrink).spacing(4));
    if let Some(n) = &s.note {
        col = col.push(muted(n.as_str()));
    }
    let mut save = button(text(if s.busy { "Saving..." } else { "Save roles" }).size(13))
        .padding([6, 14])
        .style(theme::primary(accent));
    if !s.locked && !s.busy {
        save = save.on_press(MemberRolesMsg::Save.into_msg());
    }
    col.push(
        row![
            save,
            small("Cancel", Some(MemberRolesMsg::Cancel.into_msg()))
        ]
        .spacing(8),
    )
    .into()
}

impl MemberRolesMsg {
    fn into_msg(self) -> Msg {
        Msg::MemberRoles(self)
    }
}
