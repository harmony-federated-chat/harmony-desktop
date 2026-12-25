// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The lanes beside the conversation: the thread lane (the channel's thread list, or the open
//! thread), pinned messages and the member list. Pure state: which lanes are open, in what order,
//! which the user collapsed, which was used last, and (from the window width) which must be
//! shown as a strip to leave the chat room. Remembered per channel in `lanes.json`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::backend::ChannelId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Lane {
    /// The thread list, or the open thread (one lane, with a link back to the list).
    Threads,
    Pins,
    Members,
    /// Another conversation beside the main chat (its id is [`crate::extras`]'s).
    Extra(u32),
}

/// The width of an extra chat lane when expanded.
pub const EXTRA_WIDTH: f32 = 380.0;

impl Lane {
    /// The width of the lane when expanded.
    pub fn width(self) -> f32 {
        match self {
            Lane::Threads => 320.0,
            Lane::Pins => 300.0,
            Lane::Members => 220.0,
            Lane::Extra(_) => EXTRA_WIDTH,
        }
    }

    /// Where it sits in the row, right of the chat: the side lanes, then the extra chats, and the
    /// member list always rightmost (Henrik, 2026-12-07; until lanes can be reordered).
    fn rank(self) -> u8 {
        match self {
            Lane::Threads | Lane::Pins => 0,
            Lane::Extra(_) => 1,
            Lane::Members => 2,
        }
    }
}

/// The narrowest and widest a lane can be dragged.
pub const MIN_WIDTH: f32 = 200.0;
pub const MAX_WIDTH: f32 = 600.0;

/// The widths the user dragged the lanes to (none: the default), the same in every channel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Widths {
    threads: Option<f32>,
    pins: Option<f32>,
    members: Option<f32>,
    /// Extra chat lanes by id.
    extras: Vec<(u32, f32)>,
}

impl Widths {
    pub fn of(&self, lane: Lane) -> Option<f32> {
        match lane {
            Lane::Threads => self.threads,
            Lane::Pins => self.pins,
            Lane::Members => self.members,
            Lane::Extra(id) => self.extras.iter().find(|(i, _)| *i == id).map(|(_, w)| *w),
        }
    }

    pub fn set(&mut self, lane: Lane, w: Option<f32>) {
        match lane {
            Lane::Threads => self.threads = w,
            Lane::Pins => self.pins = w,
            Lane::Members => self.members = w,
            Lane::Extra(id) => {
                self.extras.retain(|(i, _)| *i != id);
                if let Some(w) = w {
                    self.extras.push((id, w));
                }
            }
        }
    }
}

/// A drag of a lane's left edge: where the pointer was pressed and how wide the lane was.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LaneDrag {
    pub lane: Lane,
    origin: f32,
    start: f32,
    /// The width at the last move (kept when the drag ends or is cancelled).
    pub last: f32,
    /// The drag started on a collapsed lane's strip; it unfolds once pulled [`UNFOLD_PULL`] left.
    pub folded: bool,
    /// Where the lane row ends (the lane's right edge plus everything right of it at the press).
    /// It stays put while lanes fold and unfold, so the width is measured from it.
    end: f32,
}

/// How far a strip's edge must be pulled left before the lane unfolds (less is a click).
pub const UNFOLD_PULL: f32 = 12.0;

impl LaneDrag {
    pub fn press(lane: Lane, x: f32, width: f32) -> Self {
        Self {
            lane,
            origin: x,
            start: width,
            last: width,
            folded: false,
            end: x + width,
        }
    }

    /// The width with the pointer at `x` (the lane grows as the edge moves left), not yet clamped.
    pub fn width_at(&self, x: f32) -> f32 {
        self.start + self.origin - x
    }
}

/// The width of a collapsed lane.
pub const STRIP: f32 = 36.0;
/// The width of the column with the "+" at the end of the lane row.
pub const ADD_W: f32 = 30.0;
/// What the server rail, the channel list and the "+" column take of the window's width.
pub const CHROME: f32 = 316.0 + ADD_W;

/// The width the lanes and the chat share, in a window `window` wide.
pub fn room(window: f32) -> f32 {
    window - CHROME
}
/// The chat never gets narrower than this because of lanes.
pub const MIN_CHAT: f32 = 420.0;
/// Below this the chat is of no use: even the newest lane folds, unless the user just unfolded it,
/// and then it is drawn over the chat, as the web does in a narrow window.
pub const LEAST_CHAT: f32 = 320.0;

/// What kind of conversation the lanes sit beside: it decides which lanes can be added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ctx {
    Text,
    /// A forum: its posts are the list; only an open post has a thread lane.
    Forum,
    Dm,
    /// A group conversation: it has a member list, two people need none.
    Group,
}

/// The lanes the "+" menu lists, in menu order: those not open (a folded lane is open).
/// Empty means the "+" is hidden.
pub fn addable(lanes: &Lanes, ctx: Ctx) -> Vec<Lane> {
    let offered: &[Lane] = match ctx {
        Ctx::Text => &[Lane::Pins, Lane::Threads, Lane::Members],
        Ctx::Forum | Ctx::Group => &[Lane::Pins, Lane::Members],
        Ctx::Dm => &[Lane::Pins],
    };
    offered
        .iter()
        .copied()
        .filter(|l| !lanes.is_open(*l))
        .collect()
}

/// The header's buttons for the panels beside the chat, in the web's order, with whether each is
/// shown: those the "+" menu could add, and those open.
pub fn header_lanes(lanes: &Lanes, ctx: Ctx, room: f32) -> Vec<(Lane, bool)> {
    let addable = addable(lanes, ctx);
    [Lane::Threads, Lane::Pins, Lane::Members]
        .into_iter()
        .filter(|l| lanes.is_open(*l) || addable.contains(l))
        .map(|l| (l, lanes.is_shown(l, room)))
        .collect()
}

/// Whether the "+" shows the dot: a thread has news and its lane is not open to show it.
pub fn plus_dot(lanes: &Lanes, ctx: Ctx, unread_threads: usize) -> bool {
    unread_threads > 0 && addable(lanes, ctx).contains(&Lane::Threads)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Slot {
    lane: Lane,
    /// The user collapsed it (kept until they expand it).
    collapsed: bool,
    /// When it was last opened, expanded or focused (higher is newer).
    used: u64,
}

/// A lane as drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub lane: Lane,
    /// Drawn as a strip.
    pub collapsed: bool,
    /// Collapsed for lack of room, not by the user: it comes back when the window grows.
    pub auto: bool,
    /// Drawn over the chat, not beside it (unfolded by hand where there is no room for it).
    pub over: bool,
}

/// The open lanes, left to right (the member list is always last).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lanes {
    slots: Vec<Slot>,
    tick: u64,
    /// Kept in [`Memory`], not per channel.
    #[serde(skip)]
    pub widths: Widths,
    /// The lane last opened, until [`Lanes::settle_hand`] has seen how much room there was.
    #[serde(skip)]
    fresh: Option<Lane>,
    /// The lane opened where it did not fit. Never saved: it is not a choice of how to fold.
    #[serde(skip)]
    over: Option<Lane>,
}

/// What is remembered: not where the last lane was opened by hand.
impl PartialEq for Lanes {
    fn eq(&self, other: &Self) -> bool {
        self.slots == other.slots && self.tick == other.tick && self.widths == other.widths
    }
}

impl Default for Lanes {
    /// Only the member list, as before there were lanes.
    fn default() -> Self {
        Self {
            slots: vec![Slot {
                lane: Lane::Members,
                collapsed: false,
                used: 0,
            }],
            tick: 0,
            widths: Widths::default(),
            fresh: None,
            over: None,
        }
    }
}

impl Lanes {
    /// Only the member list, with the dragged widths.
    pub fn with_widths(widths: Widths) -> Self {
        Self {
            widths,
            ..Self::default()
        }
    }

    fn slot(&self, lane: Lane) -> Option<&Slot> {
        self.slots.iter().find(|s| s.lane == lane)
    }

    pub fn is_open(&self, lane: Lane) -> bool {
        self.slot(lane).is_some()
    }

    /// The width of the lane when expanded: dragged, or the default.
    pub fn width(&self, lane: Lane) -> f32 {
        self.widths.of(lane).unwrap_or_else(|| lane.width())
    }

    /// Sets the width of an expanded lane, within the limits and leaving the chat [`MIN_CHAT`]
    /// in `room` (the other lanes keep their drawn width). Returns the width set.
    pub fn resize(&mut self, lane: Lane, w: f32, room: f32) -> f32 {
        let others: f32 = self
            .layout(room)
            .iter()
            .filter(|p| p.lane != lane && !p.over)
            .map(|p| {
                if p.collapsed {
                    STRIP
                } else {
                    self.width(p.lane)
                }
            })
            .sum();
        let (lo, hi) = (MIN_WIDTH, MAX_WIDTH);
        let max = (room - MIN_CHAT - others).clamp(lo, hi);
        let w = w.clamp(lo, max);
        self.widths.set(lane, Some(w));
        w
    }

    /// A press on a lane's left edge, open or collapsed.
    pub fn press(&self, lane: Lane, x: f32, room: f32) -> LaneDrag {
        let shown = self.is_shown(lane, room);
        let width = if shown { self.width(lane) } else { STRIP };
        LaneDrag {
            folded: !shown,
            end: x + width + self.after(lane, room),
            ..LaneDrag::press(lane, x, width)
        }
    }

    /// How wide the lanes right of `lane` are, as laid out in `room`.
    fn after(&self, lane: Lane, room: f32) -> f32 {
        self.layout(room)
            .iter()
            .skip_while(|p| p.lane != lane)
            .skip(1)
            .map(|p| {
                if p.collapsed {
                    STRIP
                } else {
                    self.width(p.lane)
                }
            })
            .sum()
    }

    /// The pointer moved to `x` during the drag `d`: unfold a collapsed lane once pulled far
    /// enough, then resize it.
    pub fn drag(&mut self, d: &mut LaneDrag, x: f32, room: f32) {
        if d.folded {
            if d.width_at(x) < STRIP + UNFOLD_PULL {
                return;
            }
            d.folded = false;
            self.open(d.lane);
        }
        // Lanes right of this one may fold or unfold as it grows: measure from the row's end.
        let want = d.end - self.after(d.lane, room) - x;
        d.last = self.resize(d.lane, want, room);
    }

    pub fn reset_width(&mut self, lane: Lane) {
        self.widths.set(lane, None);
    }

    fn touch(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }

    /// Open (or expand) the lane and make it the most recently used.
    pub fn open(&mut self, lane: Lane) {
        self.fresh = Some(lane);
        let used = self.touch();
        if let Some(s) = self.slots.iter_mut().find(|s| s.lane == lane) {
            s.collapsed = false;
            s.used = used;
            return;
        }
        self.slots.push(Slot {
            lane,
            collapsed: false,
            used,
        });
        // The member list stays after the other side lanes, the extra chats after it.
        self.slots.sort_by_key(|s| s.lane.rank());
    }

    /// After a change: a lane opened in a window that has no room for it goes over the chat.
    pub fn settle_hand(&mut self, room: f32) {
        if let Some(l) = self.fresh.take() {
            self.over = (!self.fits(l, room)).then_some(l);
        }
    }

    /// Lanes opened by the app itself (restored ones) are not unfolded by hand.
    pub fn forget_hand(&mut self) {
        self.fresh = None;
    }

    /// Whether the chat keeps [`LEAST_CHAT`] with `lane` expanded and all others folded.
    fn fits(&self, lane: Lane, room: f32) -> bool {
        #[allow(clippy::cast_precision_loss)] // a handful of lanes
        let strips = self.slots.len() as f32 * STRIP;
        room - (strips + self.width(lane) - STRIP) >= LEAST_CHAT
    }

    fn drop_hand(&mut self, lane: Lane) {
        if self.fresh == Some(lane) {
            self.fresh = None;
        }
        if self.over == Some(lane) {
            self.over = None;
        }
    }

    pub fn close(&mut self, lane: Lane) {
        self.drop_hand(lane);
        self.slots.retain(|s| s.lane != lane);
        if matches!(lane, Lane::Extra(_)) {
            self.widths.set(lane, None);
        }
    }

    /// The same lanes without the extra chats (what is remembered per channel).
    fn without_extras(&self) -> Lanes {
        let mut l = self.clone();
        l.slots.retain(|s| !matches!(s.lane, Lane::Extra(_)));
        // Opening an extra moves the clock; that is not a change of this channel's lanes.
        l.tick = l.slots.iter().map(|s| s.used).max().unwrap_or(0);
        l.forget_hand();
        l.over = None;
        l
    }

    /// Takes over the extra chats of `other`: they stay when the channel changes.
    fn take_extras(&mut self, other: &Lanes) {
        self.slots.retain(|s| !matches!(s.lane, Lane::Extra(_)));
        self.slots.extend(
            other
                .slots
                .iter()
                .filter(|s| matches!(s.lane, Lane::Extra(_))),
        );
        // Keep the row order (the member list rightmost); the sort is stable, so the extras keep
        // theirs.
        self.slots.sort_by_key(|s| s.lane.rank());
        self.tick = self.tick.max(other.tick);
    }

    /// The open extra chats, left to right, with whether each was folded by the user.
    pub fn extras(&self) -> Vec<(u32, bool)> {
        self.slots
            .iter()
            .filter_map(|s| match s.lane {
                Lane::Extra(id) => Some((id, s.collapsed)),
                _ => None,
            })
            .collect()
    }

    /// The user collapsed the lane to a strip.
    pub fn collapse(&mut self, lane: Lane) {
        self.drop_hand(lane);
        if let Some(s) = self.slots.iter_mut().find(|s| s.lane == lane) {
            s.collapsed = true;
        }
    }

    /// Whether the lane is drawn expanded (open, and not folded to a strip) in a window `width` wide.
    pub fn is_shown(&self, lane: Lane, width: f32) -> bool {
        self.layout(width)
            .iter()
            .any(|p| p.lane == lane && !p.collapsed)
    }

    /// What a header button does in a window `width` wide: open a closed lane, expand a collapsed
    /// one (by the user or for lack of room), close a shown one.
    pub fn toggle(&mut self, lane: Lane, width: f32) {
        if self.is_shown(lane, width) {
            self.close(lane);
        } else {
            self.open(lane);
        }
    }

    /// The lanes as drawn in a window `width` wide. Lanes the user did not collapse are expanded
    /// newest first while the chat keeps [`MIN_CHAT`] (the newest: [`LEAST_CHAT`]), the rest
    /// become strips (`auto`). One unfolded by hand without room is drawn over the chat instead,
    /// and the others are strips.
    pub fn layout(&self, width: f32) -> Vec<Placed> {
        let over = self
            .over
            .filter(|l| self.slot(*l).is_some_and(|s| !s.collapsed) && !self.fits(*l, width));
        let mut by_use: Vec<&Slot> = self.slots.iter().filter(|s| !s.collapsed).collect();
        // Newest first; the member list loses a tie.
        by_use.sort_by_key(|s| (std::cmp::Reverse(s.used), s.lane == Lane::Members));
        #[allow(clippy::cast_precision_loss)] // a handful of lanes
        let mut total = self.slots.len() as f32 * STRIP;
        let mut expanded = Vec::new();
        if over.is_none() {
            for (i, s) in by_use.iter().enumerate() {
                let more = self.width(s.lane) - STRIP;
                let least = if i == 0 { LEAST_CHAT } else { MIN_CHAT };
                if width - (total + more) < least {
                    break;
                }
                total += more;
                expanded.push(s.lane);
            }
        }
        self.slots
            .iter()
            .map(|s| {
                let over = over == Some(s.lane);
                let open = over || expanded.contains(&s.lane);
                Placed {
                    lane: s.lane,
                    collapsed: !open,
                    auto: !open && !s.collapsed,
                    over,
                }
            })
            .collect()
    }

    /// A forum shows its posts in the main area, so its thread lane exists only for an open post.
    pub fn settle(&mut self, forum: bool, thread_open: bool) {
        if forum && !thread_open {
            self.close(Lane::Threads);
        }
    }

    #[cfg(test)]
    pub fn open_lanes(&self) -> Vec<Lane> {
        self.slots.iter().map(|s| s.lane).collect()
    }
}

/// The lanes of every channel the user opened lanes in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    by_channel: HashMap<String, Lanes>,
    /// The dragged lane widths, the same in every channel.
    pub widths: Widths,
    /// The extra chats that were open, left to right, restored on start.
    pub extras: Vec<SavedExtra>,
}

/// An extra chat lane as saved: which conversation, and whether it was folded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedExtra {
    pub id: u32,
    /// The community of a channel; none for a DM.
    pub community: Option<String>,
    pub channel: String,
    pub collapsed: bool,
}

impl Memory {
    /// Returns whether anything changed (and so needs saving).
    pub fn remember(&mut self, channel: &ChannelId, lanes: &Lanes) -> bool {
        if self.by_channel.get(&channel.0) == Some(&lanes.without_extras()) {
            return false;
        }
        self.by_channel
            .insert(channel.0.clone(), lanes.without_extras());
        true
    }

    /// The lanes to show in `channel`: what was left there, or for a new channel the member list
    /// as it is now and nothing else.
    pub fn restore(&self, channel: &ChannelId, current: &Lanes) -> Lanes {
        if let Some(l) = self.by_channel.get(&channel.0) {
            let mut l = l.clone();
            l.widths = current.widths.clone();
            l.take_extras(current);
            return l;
        }
        let mut l = current.clone();
        l.close(Lane::Threads);
        l.close(Lane::Pins);
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_has_a_button_for_every_panel_the_chat_can_have() {
        let lanes_of = |l: &Lanes, c| {
            header_lanes(l, c, 3000.0)
                .into_iter()
                .map(|(l, _)| l)
                .collect::<Vec<_>>()
        };
        let mut l = Lanes::default();
        assert_eq!(
            lanes_of(&l, Ctx::Text),
            [Lane::Threads, Lane::Pins, Lane::Members]
        );
        assert_eq!(lanes_of(&l, Ctx::Forum), [Lane::Pins, Lane::Members]);
        l.close(Lane::Members);
        assert_eq!(lanes_of(&l, Ctx::Dm), [Lane::Pins]);
        l.open(Lane::Pins);
        assert!(header_lanes(&l, Ctx::Dm, 3000.0).contains(&(Lane::Pins, true)));
    }

    #[test]
    fn a_header_button_is_on_only_while_its_panel_is_shown() {
        let mut l = Lanes::default();
        l.collapse(Lane::Members);
        assert!(header_lanes(&l, Ctx::Text, 3000.0).contains(&(Lane::Members, false)));
        // Folded for lack of room counts the same.
        let l = Lanes::default();
        assert!(header_lanes(&l, Ctx::Text, room(600.0)).contains(&(Lane::Members, false)));
        assert!(header_lanes(&l, Ctx::Text, room(1280.0)).contains(&(Lane::Members, true)));
    }

    #[test]
    fn a_narrow_window_folds_the_panels_by_itself_and_they_come_back_with_the_room() {
        let l = Lanes::default();
        let before = serde_json::to_string(&l).unwrap();
        assert!(l.layout(room(600.0))[0].auto);
        assert!(!l.layout(room(900.0))[0].collapsed);
        assert!(!l.layout(room(1280.0))[0].collapsed);
        assert_eq!(serde_json::to_string(&l).unwrap(), before);
    }

    #[test]
    fn a_panel_unfolded_by_hand_in_a_narrow_window_opens_over_the_chat() {
        let narrow = room(600.0);
        let mut l = Lanes::default();
        l.open(Lane::Members);
        l.settle_hand(narrow);
        let p = l.layout(narrow)[0];
        assert!(p.over && !p.collapsed && l.is_shown(Lane::Members, narrow));
        // With the room it sits beside the chat again.
        assert!(!l.layout(room(1280.0))[0].over);
        // Another one takes its place.
        l.open(Lane::Pins);
        l.settle_hand(narrow);
        let over: Vec<_> = l
            .layout(narrow)
            .iter()
            .map(|p| (p.lane, p.over, p.collapsed))
            .collect();
        assert_eq!(
            over,
            [(Lane::Pins, true, false), (Lane::Members, false, true)]
        );
        // Its header button closes it again.
        l.toggle(Lane::Pins, narrow);
        assert!(!l.is_open(Lane::Pins));
        assert!(l.layout(narrow)[0].auto);
    }

    #[test]
    fn what_is_opened_with_room_folds_when_the_window_shrinks() {
        let mut l = Lanes::default();
        l.open(Lane::Members);
        l.settle_hand(room(1280.0));
        assert!(l.layout(room(600.0))[0].auto);
        // Nothing of this is saved: the user's own folding stays as it was.
        let mut saved = l.clone();
        saved.settle_hand(room(600.0));
        let json = serde_json::to_string(&saved).unwrap();
        assert!(!json.contains("over") && !json.contains("fresh"));
        assert!(json.contains("\"collapsed\":false"));
    }
    use Lane::*;

    fn lanes(open: &[Lane]) -> Lanes {
        let mut l = Lanes::default();
        l.close(Members);
        for &x in open {
            l.open(x);
        }
        l
    }
    fn shown(l: &Lanes, w: f32) -> Vec<(Lane, bool)> {
        l.layout(w).iter().map(|p| (p.lane, p.collapsed)).collect()
    }

    fn ex(n: u32) -> Lane {
        Lane::Extra(n)
    }

    #[test]
    fn extras_open_in_order_left_of_the_member_list() {
        let mut l = lanes(&[Pins, Members]);
        l.open(ex(1));
        l.open(ex(2));
        assert_eq!(l.open_lanes(), vec![Pins, ex(1), ex(2), Members]);
        l.open(Threads);
        assert_eq!(l.open_lanes(), vec![Pins, Threads, ex(1), ex(2), Members]);
        l.close(ex(1));
        assert_eq!(l.extras(), vec![(2, false)]);
    }

    #[test]
    fn opening_an_open_extra_unfolds_it_in_place() {
        let mut l = lanes(&[]);
        l.open(ex(1));
        l.open(ex(2));
        l.collapse(ex(1));
        assert_eq!(l.extras(), vec![(1, true), (2, false)]);
        l.open(ex(1));
        assert_eq!(l.extras(), vec![(1, false), (2, false)]);
    }

    #[test]
    fn the_least_recently_used_folds_first_extras_and_side_lanes_alike() {
        let mut l = lanes(&[Pins]);
        l.open(ex(1));
        l.open(ex(2));
        l.open(Pins); // now the newest
        let w = MIN_CHAT + 3.0 * STRIP + (EXTRA_WIDTH - STRIP) + (Pins.width() - STRIP);
        assert_eq!(
            shown(&l, w),
            vec![(Pins, false), (ex(1), true), (ex(2), false)]
        );
        // Room for everything.
        assert!(shown(&l, 3000.0).iter().all(|(_, c)| !c));
        // The newest too folds if the chat would get narrower than its least width.
        let w = LEAST_CHAT + EXTRA_WIDTH;
        assert_eq!(shown(&lanes(&[ex(1)]), w), vec![(ex(1), false)]);
        assert_eq!(shown(&lanes(&[ex(1)]), w - 1.0), vec![(ex(1), true)]);
    }

    #[test]
    fn an_extra_has_its_own_width_that_goes_with_it() {
        let mut l = lanes(&[]);
        l.open(ex(1));
        assert_eq!(l.width(ex(1)), EXTRA_WIDTH);
        l.resize(ex(1), 500.0, room(3000.0));
        assert_eq!(l.width(ex(1)), 500.0);
        assert_eq!(l.width(ex(2)), EXTRA_WIDTH);
        let json = serde_json::to_string(&l.widths).unwrap();
        assert_eq!(serde_json::from_str::<Widths>(&json).unwrap(), l.widths);
        l.close(ex(1));
        assert_eq!(l.widths.of(ex(1)), None);
    }

    #[test]
    fn extras_stay_when_the_channel_changes_and_are_not_kept_per_channel() {
        let a = ChannelId::new("a");
        let mut m = Memory::default();
        let mut in_a = lanes(&[Pins]);
        in_a.open(ex(1));
        m.remember(&a, &in_a);
        // Back in a, with other extras open now: those stay, the remembered ones are not brought back.
        let mut now = lanes(&[]);
        now.open(ex(7));
        now.collapse(ex(7));
        let r = m.restore(&a, &now);
        assert_eq!(r.open_lanes(), vec![Pins, ex(7)]);
        assert_eq!(r.extras(), vec![(7, true)]);
        // A channel never seen keeps them too.
        let r = m.restore(&ChannelId::new("b"), &now);
        assert_eq!(r.extras(), vec![(7, true)]);
        // Changing only the extras is not a change of the channel's memory.
        let mut more = in_a.clone();
        more.open(ex(2));
        assert!(!m.remember(&a, &more));
    }

    #[test]
    fn the_saved_extras_round_trip_and_old_files_load() {
        let m = Memory {
            extras: vec![SavedExtra {
                id: 3,
                community: Some("g".into()),
                channel: "c".into(),
                collapsed: true,
            }],
            ..Memory::default()
        };
        let json = serde_json::to_string(&m).unwrap();
        assert_eq!(serde_json::from_str::<Memory>(&json).unwrap(), m);
        assert!(
            serde_json::from_str::<Memory>(r#"{"by_channel":{}}"#)
                .unwrap()
                .extras
                .is_empty()
        );
    }

    #[test]
    fn the_plus_menu_lists_the_closed_lanes_of_the_channel_kind() {
        use Ctx::*;
        assert_eq!(addable(&lanes(&[]), Text), vec![Pins, Threads, Members]);
        assert_eq!(addable(&lanes(&[Threads]), Text), vec![Pins, Members]);
        assert_eq!(addable(&lanes(&[Pins, Members]), Text), vec![Threads]);
        // A collapsed lane is open: it has its strip.
        let mut l = lanes(&[Pins]);
        l.collapse(Pins);
        assert_eq!(addable(&l, Text), vec![Threads, Members]);
        assert_eq!(addable(&lanes(&[]), Forum), vec![Pins, Members]);
        assert_eq!(addable(&lanes(&[]), Dm), vec![Pins]);
    }

    #[test]
    fn with_every_lane_open_the_plus_is_hidden() {
        assert!(addable(&lanes(&[Pins, Threads, Members]), Ctx::Text).is_empty());
        assert!(addable(&lanes(&[Pins]), Ctx::Dm).is_empty());
        assert_eq!(addable(&lanes(&[]), Ctx::Group), [Pins, Members]);
        assert!(addable(&lanes(&[Pins, Members]), Ctx::Forum).is_empty());
    }

    #[test]
    fn the_plus_carries_the_threads_dot_only_while_the_lane_is_closed() {
        assert!(plus_dot(&lanes(&[]), Ctx::Text, 2));
        assert!(!plus_dot(&lanes(&[]), Ctx::Text, 0));
        assert!(!plus_dot(&lanes(&[Threads]), Ctx::Text, 2));
        assert!(!plus_dot(&lanes(&[]), Ctx::Forum, 2));
        assert!(!plus_dot(&lanes(&[]), Ctx::Dm, 2));
    }

    #[test]
    fn a_collapsed_lane_is_not_shown_so_its_button_offers_to_show_it() {
        let mut l = lanes(&[Members]);
        assert!(l.is_shown(Members, 2000.0));
        l.collapse(Members);
        assert!(l.is_open(Members));
        assert!(!l.is_shown(Members, 2000.0));
        // Folded for lack of room counts as not shown too.
        let l = lanes(&[Members, Pins, Threads]);
        assert!(!l.is_shown(Members, MIN_CHAT + Threads.width()));
        assert!(!lanes(&[]).is_shown(Members, 2000.0));
    }

    #[test]
    fn starts_with_only_the_members() {
        let l = Lanes::default();
        assert_eq!(l.open_lanes(), vec![Members]);
        assert!(l.is_open(Members) && !l.is_open(Pins));
    }

    #[test]
    fn lanes_open_in_order_with_members_last() {
        let mut l = Lanes::default();
        l.open(Pins);
        l.open(Threads);
        assert_eq!(l.open_lanes(), vec![Pins, Threads, Members]);
        l.close(Members);
        l.open(Members);
        assert_eq!(l.open_lanes(), vec![Pins, Threads, Members]);
        // Extra chats go left of the member list: it is always the rightmost lane.
        l.open(Extra(7));
        assert_eq!(l.open_lanes(), vec![Pins, Threads, Extra(7), Members]);
    }

    #[test]
    fn extras_carried_to_another_channel_stay_left_of_the_member_list() {
        let mut m = Memory::default();
        let a = ChannelId::new("a");
        let b = ChannelId::new("b");
        // Channel b was left with the member list open.
        m.remember(&b, &lanes(&[Members]));
        let mut now = lanes(&[Members]);
        now.open(Extra(1));
        now.open(Extra(2));
        m.remember(&a, &now);
        let there = m.restore(&b, &now);
        assert_eq!(there.open_lanes(), vec![Extra(1), Extra(2), Members]);
    }

    #[test]
    fn opening_twice_keeps_one_lane() {
        let mut l = lanes(&[Pins]);
        l.open(Pins);
        assert_eq!(l.open_lanes(), vec![Pins]);
    }

    #[test]
    fn close_removes_and_is_idempotent() {
        let mut l = lanes(&[Pins, Threads]);
        l.close(Pins);
        l.close(Pins);
        assert_eq!(l.open_lanes(), vec![Threads]);
    }

    #[test]
    fn toggle_opens_then_closes_when_there_is_room() {
        let mut l = lanes(&[]);
        l.toggle(Pins, 1600.0);
        assert!(l.is_open(Pins));
        l.toggle(Pins, 1600.0);
        assert!(!l.is_open(Pins));
    }

    #[test]
    fn toggle_expands_a_collapsed_lane_instead_of_closing_it() {
        let mut l = lanes(&[Pins]);
        l.collapse(Pins);
        l.toggle(Pins, 1600.0);
        assert_eq!(shown(&l, 1600.0), vec![(Pins, false)]);
    }

    #[test]
    fn toggle_expands_an_auto_collapsed_lane() {
        let mut l = lanes(&[Threads, Pins]);
        // Room for the chat and one lane: the older one (threads) is a strip.
        let w = MIN_CHAT + Pins.width() + STRIP;
        assert_eq!(shown(&l, w), vec![(Threads, true), (Pins, false)]);
        l.toggle(Threads, w);
        assert!(l.is_open(Threads));
        assert_eq!(shown(&l, w), vec![(Threads, false), (Pins, true)]);
    }

    #[test]
    fn everything_fits_in_a_wide_window() {
        let l = lanes(&[Threads, Pins, Members]);
        assert_eq!(
            shown(&l, 1600.0),
            vec![(Threads, false), (Pins, false), (Members, false)]
        );
    }

    #[test]
    fn the_least_recently_used_lane_collapses_first() {
        let l = lanes(&[Threads, Pins, Members]); // members used last
        let w = MIN_CHAT + Threads.width() + Pins.width() + Members.width() - 1.0;
        assert_eq!(
            shown(&l, w),
            vec![(Threads, true), (Pins, false), (Members, false)]
        );
    }

    #[test]
    fn members_go_before_others_when_tied() {
        let l = Lanes::default(); // members used = 0
        let mut l = l;
        l.open(Pins);
        l.open(Threads);
        let w = MIN_CHAT + Threads.width() + Pins.width() + STRIP;
        // Members were never touched after the start: they are the oldest.
        assert_eq!(
            shown(&l, w),
            vec![(Pins, false), (Threads, false), (Members, true)]
        );
    }

    #[test]
    fn manual_collapse_is_respected_and_never_re_expanded() {
        let mut l = lanes(&[Threads, Pins]);
        l.collapse(Threads);
        assert_eq!(shown(&l, 3000.0), vec![(Threads, true), (Pins, false)]);
        let p = l.layout(3000.0);
        assert!(!p[0].auto);
    }

    #[test]
    fn auto_collapsed_lanes_come_back_when_the_window_grows() {
        let l = lanes(&[Threads, Pins]);
        let narrow = MIN_CHAT + Pins.width() + STRIP;
        let p = l.layout(narrow);
        assert!(p[0].collapsed && p[0].auto);
        assert_eq!(shown(&l, 1600.0), vec![(Threads, false), (Pins, false)]);
    }

    #[test]
    fn a_manually_collapsed_lane_costs_only_a_strip() {
        let mut l = lanes(&[Threads, Pins]);
        l.collapse(Threads);
        let w = MIN_CHAT + Pins.width() + STRIP;
        assert_eq!(shown(&l, w), vec![(Threads, true), (Pins, false)]);
        assert!(!l.layout(w)[0].auto);
    }

    #[test]
    fn a_tiny_window_folds_even_the_newest_lane() {
        let l = lanes(&[Threads, Pins]);
        assert_eq!(shown(&l, 300.0), vec![(Threads, true), (Pins, true)]);
        let w = LEAST_CHAT + Pins.width() + STRIP;
        assert_eq!(shown(&l, w), vec![(Threads, true), (Pins, false)]);
    }

    #[test]
    fn opening_in_a_full_window_collapses_the_oldest_other_lane() {
        let mut l = lanes(&[Threads, Members]);
        let w = MIN_CHAT + Threads.width() + Members.width();
        assert_eq!(shown(&l, w), vec![(Threads, false), (Members, false)]);
        l.open(Pins);
        assert_eq!(
            shown(&l, w),
            vec![(Threads, true), (Pins, false), (Members, true)]
        );
    }

    #[test]
    fn a_forum_has_a_thread_lane_only_for_an_open_post() {
        let mut l = lanes(&[Threads, Pins]);
        l.settle(false, false);
        assert!(l.is_open(Threads));
        l.settle(true, true);
        assert!(l.is_open(Threads));
        l.settle(true, false);
        assert_eq!(l.open_lanes(), vec![Pins]);
    }

    #[test]
    fn the_window_minus_the_rail_and_list_is_the_room() {
        assert_eq!(room(1000.0), 1000.0 - CHROME);
    }

    #[test]
    fn collapse_of_a_closed_lane_does_nothing() {
        let mut l = lanes(&[]);
        l.collapse(Pins);
        assert!(!l.is_open(Pins));
    }

    #[test]
    fn memory_restores_what_was_left_in_a_channel() {
        let a = ChannelId::new("a");
        let b = ChannelId::new("b");
        let mut m = Memory::default();
        let mut in_a = lanes(&[Threads, Members]);
        in_a.collapse(Threads);
        m.remember(&a, &in_a);
        assert_eq!(m.restore(&a, &Lanes::default()), in_a);
        // A channel never seen: only the members, as they are now.
        let mut now = lanes(&[Pins, Threads]);
        now.close(Members);
        assert!(m.restore(&b, &now).open_lanes().is_empty());
        let mut now = lanes(&[Pins, Threads, Members]);
        now.collapse(Members);
        let r = m.restore(&b, &now);
        assert_eq!(r.open_lanes(), vec![Members]);
        assert_eq!(shown(&r, 3000.0), vec![(Members, true)]);
    }

    #[test]
    fn memory_round_trips_through_json_and_survives_garbage() {
        let a = ChannelId::new("a");
        let mut m = Memory::default();
        m.remember(&a, &lanes(&[Pins]));
        let json = serde_json::to_string(&m).unwrap();
        let back: Memory = serde_json::from_str(&json).unwrap();
        assert_eq!(back, m);
        assert_eq!(
            serde_json::from_str::<Memory>("{}").unwrap(),
            Memory::default()
        );
    }

    #[test]
    fn a_dragged_width_is_clamped_to_the_limits() {
        let mut l = lanes(&[Pins]);
        l.resize(Pins, 50.0, room(3000.0));
        assert_eq!(l.width(Pins), MIN_WIDTH);
        l.resize(Pins, 5000.0, room(3000.0));
        assert_eq!(l.width(Pins), MAX_WIDTH);
        l.resize(Pins, 350.0, room(3000.0));
        assert_eq!(l.width(Pins), 350.0);
        assert_eq!(l.width(Threads), 320.0);
    }

    #[test]
    fn a_lane_never_takes_the_chats_minimum() {
        let mut l = lanes(&[Pins]);
        // Pins and the strip of nothing else: the chat keeps MIN_CHAT.
        l.resize(Pins, 600.0, MIN_CHAT + 450.0);
        assert_eq!(l.width(Pins), 450.0);
        // Another lane's strip is taken into account.
        let mut l = lanes(&[Members, Pins]);
        l.collapse(Members);
        l.resize(Pins, 600.0, MIN_CHAT + 450.0);
        assert_eq!(l.width(Pins), 450.0 - STRIP);
    }

    #[test]
    fn layout_uses_the_custom_width() {
        let mut l = lanes(&[Members, Pins]);
        l.resize(Pins, 500.0, room(3000.0));
        let w = MIN_CHAT + Pins.width() + Members.width();
        assert_eq!(shown(&l, w), vec![(Pins, false), (Members, true)]);
        l.reset_width(Pins);
        assert_eq!(shown(&l, w), vec![(Pins, false), (Members, false)]);
    }

    #[test]
    fn reset_brings_back_the_default_width() {
        let mut l = lanes(&[Pins]);
        l.resize(Pins, 500.0, room(3000.0));
        l.reset_width(Pins);
        assert_eq!(l.width(Pins), Pins.width());
    }

    #[test]
    fn dragging_a_strips_edge_left_unfolds_the_lane_at_the_dragged_width() {
        let r = room(3000.0);
        let mut l = lanes(&[Threads, Pins]);
        l.collapse(Threads);
        let mut d = l.press(Threads, 800.0, r);
        // A small wobble is still a click: the lane stays folded.
        l.drag(&mut d, 795.0, r);
        assert!(!l.is_shown(Threads, r));
        // Pulled far enough, it unfolds; the edge follows the pointer from the strip's width.
        l.drag(&mut d, 500.0, r);
        assert!(l.is_shown(Threads, r));
        assert_eq!(l.width(Threads), STRIP + 300.0);
        // An open lane's edge resizes as before.
        let mut d = l.press(Pins, 900.0, r);
        l.drag(&mut d, 850.0, r);
        assert_eq!(l.width(Pins), 350.0);
    }

    #[test]
    fn unfolding_by_drag_keeps_the_edge_under_the_pointer_when_a_neighbour_folds() {
        // Room for one of Threads and Members: Members (newest) is open, Threads auto-folded.
        let r = MIN_CHAT + 400.0;
        let mut l = lanes(&[Threads, Members]);
        assert!(!l.is_shown(Threads, r) && l.is_shown(Members, r));
        // The strip's left edge is at 1000; the row ends at 1000 + strip + members.
        let mut d = l.press(Threads, 1000.0, r);
        l.drag(&mut d, 900.0, r);
        // Threads unfolds and Members folds to a strip; the edge stays at the pointer (900).
        assert!(l.is_shown(Threads, r) && !l.is_shown(Members, r));
        let end = 1000.0 + STRIP + 220.0;
        assert_eq!(end - STRIP - l.width(Threads), 900.0);
        // Further moves keep following the pointer.
        l.drag(&mut d, 880.0, r);
        assert_eq!(end - STRIP - l.width(Threads), 880.0);
    }

    #[test]
    fn dragging_the_left_edge_left_widens_the_lane() {
        let d = LaneDrag::press(Pins, 800.0, 300.0);
        assert_eq!(d.lane, Pins);
        assert_eq!(d.width_at(800.0), 300.0);
        assert_eq!(d.width_at(700.0), 400.0);
        assert_eq!(d.width_at(850.0), 250.0);
    }

    #[test]
    fn widths_are_kept_across_channels_and_round_trip() {
        let a = ChannelId::new("a");
        let b = ChannelId::new("b");
        let mut cur = lanes(&[Pins]);
        cur.resize(Pins, 420.0, room(3000.0));
        let mut m = Memory::default();
        m.remember(&a, &cur);
        m.widths = cur.widths.clone();
        // A channel with its own memory still gets the global width.
        let restored = m.restore(&a, &cur);
        assert_eq!(restored.width(Pins), 420.0);
        assert_eq!(m.restore(&b, &cur).width(Pins), 420.0);
        let json = serde_json::to_string(&m).unwrap();
        let back: Memory = serde_json::from_str(&json).unwrap();
        assert_eq!(back.widths, m.widths);
        assert_eq!(back.widths.of(Pins), Some(420.0));
        // Old files without widths still load.
        let old: Memory = serde_json::from_str(r#"{"by_channel":{}}"#).unwrap();
        assert_eq!(old.widths, Widths::default());
    }
}
