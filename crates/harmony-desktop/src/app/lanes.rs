// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The lanes beside the chat: header messages, and keeping them in step with the channel. The
//! model is in [`crate::lanes`], the widgets in [`crate::view_lanes`].

use iced::Task;

use super::*;
use crate::lanes::{Lane, room};

/// A press in a lane's header or strip.
#[derive(Debug, Clone, PartialEq)]
pub enum LaneMsg {
    Collapse(Lane),
    /// Also what a click on a strip does.
    Expand(Lane),
    Close(Lane),
    /// The channel name of a thread's breadcrumb: back to the channel (or forum).
    Crumb,
    /// A press on the left edge of an expanded lane.
    DragStart(Lane),
    /// The pointer moved to this x while dragging.
    DragMove(f32),
    /// Released (or Escape): the lane keeps the last width.
    DragEnd,
    /// A double-click on the edge.
    ResetWidth(Lane),
    /// The "+" at the end of the lane row: show or hide its menu.
    AddMenu,
    /// A click outside the menu.
    AddClose,
    /// A pick in the menu: open that lane.
    Add(Lane),
    /// Open this DM beside the main chat (from the "+" menu).
    AddDm(crate::backend::ChannelId),
}

impl App {
    /// The width lanes and chat share now.
    pub(crate) fn lane_room() -> f32 {
        room(crate::pointer::window().width)
    }

    /// A header button: open, expand or close the lane.
    pub(crate) fn toggle_lane(&mut self, lane: Lane) {
        if lane == Lane::Threads
            && self.lanes.is_open(lane)
            && self
                .lanes
                .layout(Self::lane_room())
                .iter()
                .any(|p| p.lane == lane && !p.collapsed)
        {
            self.close_thread_lane();
        } else {
            self.lanes.toggle(lane, Self::lane_room());
        }
    }

    /// Closes the thread lane and the thread open in it.
    pub(crate) fn close_thread_lane(&mut self) {
        if let Some(chat) = &mut self.chat {
            chat.visit(|chat| {
                chat.threads.close();
                vec![]
            });
        }
        self.thread_ui.edit = None;
        self.thread_ui.rename = None;
        self.lanes.close(Lane::Threads);
    }

    pub(super) fn update_lanes(&mut self, msg: &LaneMsg) -> Task<Msg> {
        match msg {
            LaneMsg::Collapse(l) => self.lanes.collapse(*l),
            LaneMsg::Expand(l) => self.lanes.open(*l),
            LaneMsg::Close(Lane::Threads) => self.close_thread_lane(),
            // The channel name of a thread: that channel's thread list (a forum lists its posts
            // in the main area, so the lane just closes).
            LaneMsg::Crumb => {
                let forum = self.chat.as_ref().is_some_and(|c| {
                    c.threads.open.as_ref().is_some_and(|o| {
                        c.kind_of(&o.channel) == crate::backend::ChannelKind::Forum
                    })
                });
                if forum {
                    self.close_thread_lane();
                } else {
                    return self.update_thread(crate::threads::ThreadMsg::ShowList);
                }
            }
            LaneMsg::Close(Lane::Extra(id)) => self.close_extra(*id),
            LaneMsg::Close(l) => self.lanes.close(*l),
            LaneMsg::AddMenu => self.lane_menu = !self.lane_menu,
            LaneMsg::AddClose => self.lane_menu = false,
            LaneMsg::AddDm(c) => {
                self.lane_menu = false;
                return self.open_beside(crate::state::Nav::Dm(c.clone()));
            }
            LaneMsg::Add(l) => {
                self.lane_menu = false;
                return match l {
                    Lane::Pins => self.update_expr(crate::expressions::ExprMsg::TogglePins),
                    Lane::Threads => self.update_thread(crate::threads::ThreadMsg::ToggleList),
                    Lane::Members | Lane::Extra(_) => {
                        self.lanes.open(*l);
                        Task::none()
                    }
                };
            }
            LaneMsg::DragStart(l) => {
                let at = crate::pointer::position().x;
                self.lane_drag = Some(self.lanes.press(*l, at, Self::lane_room()));
            }
            LaneMsg::DragMove(x) => {
                if let Some(mut d) = self.lane_drag {
                    self.lanes.drag(&mut d, *x, Self::lane_room());
                    self.lane_drag = Some(d);
                }
            }
            LaneMsg::DragEnd => match self.lane_drag.take() {
                // Released on a strip without pulling it: a click, which unfolds the lane.
                Some(d) if d.folded => self.lanes.open(d.lane),
                Some(_) => self.save_lane_widths(),
                None => {}
            },
            LaneMsg::ResetWidth(l) => {
                self.lane_drag = None;
                self.lanes.reset_width(*l);
                self.save_lane_widths();
            }
        }
        Task::none()
    }

    fn save_lane_widths(&mut self) {
        self.lane_memory.widths = self.lanes.widths.clone();
        crate::prefs::save_lanes(&self.lane_memory);
    }

    /// Keeps the lanes in step with where the user is: on a new channel, saves the lanes of the
    /// one left and restores those of the new one; a thread never follows to another channel.
    pub(crate) fn sync_lanes(&mut self) {
        let Some(chat) = &mut self.chat else { return };
        let Some(cur) = chat.current_channel().cloned() else {
            return;
        };
        if self.lanes_at.as_ref() != Some(&cur) {
            if let Some(old) = self.lanes_at.take() {
                self.lane_memory.remember(&old, &self.lanes);
            }
            if chat.threads.open.as_ref().is_some_and(|o| o.channel != cur) {
                chat.threads.close();
                self.thread_ui.edit = None;
                self.thread_ui.rename = None;
            }
            self.lanes = self.lane_memory.restore(&cur, &self.lanes);
            self.lanes_at = Some(cur.clone());
            self.lane_menu = false;
        }
        let forum = chat.kind_of(&cur) == crate::backend::ChannelKind::Forum;
        self.lanes.settle_hand(Self::lane_room());
        self.lanes.settle(forum, chat.threads.open.is_some());
        if self.lane_memory.remember(&cur, &self.lanes) {
            crate::prefs::save_lanes(&self.lane_memory);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{DmChannel, DmStatus, ThreadId};
    use crate::lanes::Lane;
    use crate::mock::MockBackend;
    use crate::state::Chat;
    use crate::threads::ThreadMsg as T;
    use std::sync::Arc;

    fn dm(id: &str) -> DmChannel {
        DmChannel {
            host: None,
            id: ChannelId::new(id),
            participants: vec![],
            group: false,
            name: Some(id.into()),
            unread: 0,
            last_activity: 0,
            status: DmStatus::Open,
            pending: vec![],
            my_persona: None,
        }
    }

    fn app() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let mut chat = Chat::new(crate::mock::seed_user());
        chat.set_dms(vec![dm("a"), dm("b")]);
        app.chat = Some(chat);
        app.lane_memory = crate::lanes::Memory::default();
        let _ = app.update(Msg::SelectDm(ChannelId::new("a")));
        app
    }

    fn open(app: &App, lane: Lane) -> bool {
        app.lanes.is_open(lane)
    }

    #[test]
    fn the_plus_menu_opens_picks_and_closes() {
        let mut app = app();
        assert!(!app.lane_menu);
        let _ = app.update(Msg::Lane(LaneMsg::AddMenu));
        assert!(app.lane_menu);
        let _ = app.update(Msg::Lane(LaneMsg::AddMenu));
        assert!(!app.lane_menu);
        let _ = app.update(Msg::Lane(LaneMsg::AddMenu));
        let _ = app.update(Msg::Escape);
        assert!(!app.lane_menu);
        let _ = app.update(Msg::Lane(LaneMsg::AddMenu));
        let _ = app.update(Msg::Lane(LaneMsg::AddClose));
        assert!(!app.lane_menu);
    }

    #[test]
    fn picking_from_the_plus_menu_opens_that_lane_and_closes_the_menu() {
        let mut app = app();
        for lane in [Lane::Pins, Lane::Members] {
            app.lanes.close(lane);
        }
        for lane in [Lane::Pins, Lane::Members] {
            let _ = app.update(Msg::Lane(LaneMsg::AddMenu));
            let _ = app.update(Msg::Lane(LaneMsg::Add(lane)));
            assert!(open(&app, lane) && !app.lane_menu);
        }
        // Threads in a text channel (the DM of the fixture only offers Pins).
        let _ = app.update(Msg::Lane(LaneMsg::Add(Lane::Threads)));
        assert!(open(&app, Lane::Threads));
    }

    #[test]
    fn the_lane_menu_closes_when_the_channel_changes() {
        let mut app = app();
        let _ = app.update(Msg::Lane(LaneMsg::AddMenu));
        let _ = app.update(Msg::SelectDm(ChannelId::new("b")));
        assert!(!app.lane_menu);
    }

    #[test]
    fn the_lanes_toggle_independently() {
        let mut app = app();
        assert!(open(&app, Lane::Members));
        let _ = app.update(Msg::ToggleMembers);
        assert!(!open(&app, Lane::Members));
        let _ = app.update(crate::expressions::ExprMsg::TogglePins.into());
        let _ = app.update(T::ToggleList.into());
        assert!(open(&app, Lane::Pins) && open(&app, Lane::Threads));
        let _ = app.update(T::ToggleList.into());
        assert!(open(&app, Lane::Pins) && !open(&app, Lane::Threads));
        let _ = app.update(crate::expressions::ExprMsg::TogglePins.into());
        assert!(app.lanes.open_lanes().is_empty());
    }

    #[test]
    fn opening_a_thread_keeps_the_pins_open() {
        let mut app = app();
        let _ = app.update(crate::expressions::ExprMsg::TogglePins.into());
        let (c, t) = (ChannelId::new("a"), ThreadId::new("t"));
        let _ = app.update(T::Open(c, t.clone()).into());
        assert!(open(&app, Lane::Pins) && open(&app, Lane::Threads));
        assert_eq!(
            app.chat.as_ref().unwrap().threads.open.as_ref().unwrap().id,
            t
        );
    }

    #[test]
    fn the_lane_header_closes_collapses_and_expands() {
        let mut app = app();
        let _ = app.update(Msg::Lane(LaneMsg::Collapse(Lane::Members)));
        assert!(app.lanes.layout(3000.0)[0].collapsed);
        let _ = app.update(Msg::Lane(LaneMsg::Expand(Lane::Members)));
        assert!(!app.lanes.layout(3000.0)[0].collapsed);
        let _ = app.update(Msg::Lane(LaneMsg::Close(Lane::Members)));
        assert!(!open(&app, Lane::Members));
    }

    #[test]
    fn closing_the_thread_lane_closes_the_thread_but_the_list_link_keeps_the_lane() {
        let mut app = app();
        let (c, t) = (ChannelId::new("a"), ThreadId::new("t"));
        let _ = app.update(T::Open(c.clone(), t.clone()).into());
        let _ = app.update(T::ShowList.into());
        assert!(open(&app, Lane::Threads));
        assert!(app.chat.as_ref().unwrap().threads.open.is_none());
        let _ = app.update(T::Open(c, t).into());
        let _ = app.update(Msg::Lane(LaneMsg::Close(Lane::Threads)));
        assert!(!open(&app, Lane::Threads));
        assert!(app.chat.as_ref().unwrap().threads.open.is_none());
        let _ = app.update(T::Open(ChannelId::new("a"), ThreadId::new("t")).into());
        let _ = app.update(Msg::Lane(LaneMsg::Crumb));
        // The channel name shows the channel's thread list in the lane, it doesn't close it.
        assert!(open(&app, Lane::Threads));
        assert!(app.chat.as_ref().unwrap().threads.open.is_none());
    }

    #[test]
    fn escape_leaves_the_lanes_alone() {
        let mut app = app();
        let _ = app.update(crate::expressions::ExprMsg::TogglePins.into());
        let _ = app.update(T::ToggleList.into());
        let before = app.lanes.clone();
        let _ = app.update(Msg::Escape);
        assert_eq!(app.lanes, before);
    }

    #[test]
    fn lanes_are_remembered_per_channel() {
        let mut app = app();
        let _ = app.update(crate::expressions::ExprMsg::TogglePins.into());
        let _ = app.update(Msg::Lane(LaneMsg::Collapse(Lane::Members)));
        let _ = app.update(Msg::SelectDm(ChannelId::new("b")));
        // A channel not seen before: no pins, the member list as it was.
        assert_eq!(app.lanes.open_lanes(), vec![Lane::Members]);
        assert!(app.lanes.layout(3000.0)[0].collapsed);
        let _ = app.update(T::ToggleList.into());
        let _ = app.update(Msg::SelectDm(ChannelId::new("a")));
        assert_eq!(app.lanes.open_lanes(), vec![Lane::Pins, Lane::Members]);
        let _ = app.update(Msg::SelectDm(ChannelId::new("b")));
        assert_eq!(app.lanes.open_lanes(), vec![Lane::Threads, Lane::Members]);
    }

    #[test]
    fn a_thread_of_another_channel_does_not_follow_you() {
        let mut app = app();
        let _ = app.update(T::Open(ChannelId::new("a"), ThreadId::new("t")).into());
        let _ = app.update(Msg::SelectDm(ChannelId::new("b")));
        assert!(app.chat.as_ref().unwrap().threads.open.is_none());
        assert!(!open(&app, Lane::Threads));
    }
}
