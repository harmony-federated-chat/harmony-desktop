// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Channel management (harmony-chat §5.5): moving channels and categories around. Pure
//! functions on the list the sidebar shows; they return the new list and the positions to send
//! to the host.
//!
//! The list has an optional first group with the id [`NO_CATEGORY`] for channels without a
//! category, then the real categories in order.

use crate::backend::{Category, CategoryId, Channel, ChannelId, NO_CATEGORY};

/// Where one channel or category goes: its sort position among its siblings and its category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub id: String,
    pub position: i32,
    /// The category of a channel; always `None` for a category.
    pub parent: Option<String>,
}

fn is_loose(c: &Category) -> bool {
    c.id.0 == NO_CATEGORY
}

/// The channel or category whose menu is open in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuTarget {
    Channel(ChannelId),
    Category(CategoryId),
    /// A channel's row in the "Pinned" section (its menu has Move up/down and Unpin).
    Pinned(ChannelId),
    /// A direct message's row (its menu has "Open beside").
    Dm(ChannelId),
}

/// Whether a row's buttons show: under the pointer, on the chosen row, and while its menu is open.
pub fn row_actions_shown(
    target: &MenuTarget,
    hovered: Option<&MenuTarget>,
    chosen: bool,
    menu: Option<&MenuTarget>,
) -> bool {
    chosen || hovered == Some(target) || menu == Some(target)
}

/// Which way a channel or category moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Up,
    Down,
}

/// Swaps `i` with its neighbour; `None` at the edge.
fn step_index(i: usize, len: usize, step: Step) -> Option<usize> {
    match step {
        Step::Up => i.checked_sub(1),
        Step::Down => (i + 1 < len).then_some(i + 1),
    }
}

/// Moves a channel one place up or down inside its category. `None` if it is at the edge or
/// unknown.
pub fn move_channel(cats: &[Category], id: &ChannelId, step: Step) -> Option<Vec<Category>> {
    let mut out = cats.to_vec();
    let cat = out
        .iter_mut()
        .find(|c| c.channels.iter().any(|ch| &ch.id == id))?;
    let i = cat.channels.iter().position(|ch| &ch.id == id)?;
    let j = step_index(i, cat.channels.len(), step)?;
    cat.channels.swap(i, j);
    Some(out)
}

/// Moves a channel to the end of another category (`NO_CATEGORY` for none). `None` if it is
/// already there or unknown.
pub fn move_channel_to(
    cats: &[Category],
    id: &ChannelId,
    target: &CategoryId,
) -> Option<Vec<Category>> {
    let from = cats
        .iter()
        .position(|c| c.channels.iter().any(|ch| &ch.id == id))?;
    if &cats[from].id == target {
        return None;
    }
    if target.0 != NO_CATEGORY && !cats.iter().any(|c| &c.id == target) {
        return None;
    }
    let mut out = cats.to_vec();
    let i = out[from].channels.iter().position(|ch| &ch.id == id)?;
    let ch: Channel = out[from].channels.remove(i);
    if let Some(t) = out.iter_mut().find(|c| &c.id == target) {
        t.channels.push(ch);
    } else {
        out.insert(
            0,
            Category {
                id: target.clone(),
                name: "Channels".to_owned(),
                channels: vec![ch],
            },
        );
    }
    out.retain(|c| !is_loose(c) || !c.channels.is_empty());
    Some(out)
}

/// Moves a category one place up or down among the categories. `None` at the edge or for the
/// group without a category.
pub fn move_category(cats: &[Category], id: &CategoryId, step: Step) -> Option<Vec<Category>> {
    if id.0 == NO_CATEGORY {
        return None;
    }
    let mut out = cats.to_vec();
    let real: Vec<usize> = (0..out.len()).filter(|&i| !is_loose(&out[i])).collect();
    let k = real.iter().position(|&i| &out[i].id == id)?;
    let j = step_index(k, real.len(), step)?;
    out.swap(real[k], real[j]);
    Some(out)
}

/// Which half of a row the pointer is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Half {
    Upper,
    Lower,
}

/// What is being dragged in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DragItem {
    Channel(ChannelId),
    Category(CategoryId),
    Voice(ChannelId),
}

/// A row of the sidebar the pointer can be over while dragging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DragRow {
    /// A channel row, with the category it is shown in.
    Channel(ChannelId, CategoryId),
    /// A category's header.
    Header(CategoryId),
    /// A voice channel, with the people in it.
    Voice(ChannelId),
}

/// Where a drop would land.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropAt {
    /// Before (upper half) or after (lower half) a channel.
    Channel(ChannelId, Half),
    /// At the top of a category's channels (`NO_CATEGORY` for none).
    CategoryTop(CategoryId),
    /// Before or after a whole category.
    Category(CategoryId, Half),
}

/// Where a drop of `item` would land with the pointer in `half` of `row`; `None` if nowhere.
pub fn drop_at(cats: &[Category], item: &DragItem, row: &DragRow, half: Half) -> Option<DropAt> {
    match (item, row) {
        // The voice channels are a list of their own: they move among themselves, nothing
        // else does.
        (DragItem::Channel(_), DragRow::Channel(id, _))
        | (DragItem::Voice(_), DragRow::Voice(id)) => Some(DropAt::Channel(id.clone(), half)),
        (DragItem::Voice(_), _) | (_, DragRow::Voice(_)) => None,
        (DragItem::Category(k), _) if k.0 == NO_CATEGORY => None,
        (DragItem::Channel(_), DragRow::Header(c)) => {
            let first_real = cats.iter().find(|c| !is_loose(c));
            let no_group = !cats.iter().any(is_loose);
            if half == Half::Upper && no_group && first_real.is_some_and(|f| &f.id == c) {
                Some(DropAt::CategoryTop(CategoryId::new(NO_CATEGORY)))
            } else {
                Some(DropAt::CategoryTop(c.clone()))
            }
        }
        (DragItem::Category(_), DragRow::Channel(_, c) | DragRow::Header(c)) => {
            (c.0 != NO_CATEGORY).then(|| DropAt::Category(c.clone(), half))
        }
    }
}

/// The list after a channel is dropped at `at`; `None` if nothing changes.
pub fn drop_channel(cats: &[Category], id: &ChannelId, at: &DropAt) -> Option<Vec<Category>> {
    let from = cats
        .iter()
        .position(|c| c.channels.iter().any(|ch| &ch.id == id))?;
    let mut out = cats.to_vec();
    let i = out[from].channels.iter().position(|ch| &ch.id == id)?;
    let ch = out[from].channels.remove(i);
    let (to, index) = match at {
        DropAt::Channel(t, half) => {
            if t == id {
                return None;
            }
            let to = out
                .iter()
                .position(|c| c.channels.iter().any(|x| &x.id == t))?;
            let k = out[to].channels.iter().position(|x| &x.id == t)?;
            (to, k + usize::from(*half == Half::Lower))
        }
        DropAt::CategoryTop(c) => match out.iter().position(|x| &x.id == c) {
            Some(to) => (to, 0),
            None if c.0 == NO_CATEGORY => {
                out.insert(
                    0,
                    Category {
                        id: c.clone(),
                        name: "Channels".to_owned(),
                        channels: Vec::new(),
                    },
                );
                (0, 0)
            }
            None => return None,
        },
        DropAt::Category(..) => return None,
    };
    out[to].channels.insert(index, ch);
    out.retain(|c| !is_loose(c) || !c.channels.is_empty());
    (out != cats).then_some(out)
}

/// The voice list after `id` is dropped at `at`; `None` if nothing changes.
pub fn drop_voice(voice: &[Channel], id: &ChannelId, at: &DropAt) -> Option<Vec<Channel>> {
    let list = [Category {
        id: CategoryId::new(NO_CATEGORY),
        name: String::new(),
        channels: voice.to_vec(),
    }];
    drop_channel(&list, id, at)?.pop().map(|c| c.channels)
}

/// The list after a category is dropped at `at`; `None` if nothing changes.
pub fn drop_category(cats: &[Category], id: &CategoryId, at: &DropAt) -> Option<Vec<Category>> {
    let DropAt::Category(over, half) = at else {
        return None;
    };
    if id.0 == NO_CATEGORY || over == id {
        return None;
    }
    let mut out = cats.to_vec();
    let from = out.iter().position(|c| &c.id == id)?;
    let moved = out.remove(from);
    let to = out.iter().position(|c| &c.id == over)?;
    out.insert(to + usize::from(*half == Half::Lower), moved);
    (out != cats).then_some(out)
}

/// How far (in pixels) the pointer must move after a press before it is a drag, not a click.
pub const DRAG_THRESHOLD: f32 = 5.0;

/// What a release does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Release {
    /// The press never became a drag: a click on the item.
    Click,
    Drop(DragItem, DropAt),
    Cancel,
}

/// A press on a channel or category that may turn into a drag.
#[derive(Debug, Clone, PartialEq)]
pub struct ChanDrag {
    pub item: DragItem,
    pub origin: (f32, f32),
    pub active: bool,
    pub at: Option<DropAt>,
}

impl ChanDrag {
    pub fn press(item: DragItem, origin: (f32, f32)) -> Self {
        Self {
            item,
            origin,
            active: false,
            at: None,
        }
    }

    /// The pointer moved: it becomes a drag once it is further than [`DRAG_THRESHOLD`].
    pub fn moved(&mut self, pos: (f32, f32)) {
        let (dx, dy) = (pos.0 - self.origin.0, pos.1 - self.origin.1);
        if dx.hypot(dy) > DRAG_THRESHOLD {
            self.active = true;
        }
    }

    /// The drop target under the pointer; ignored until it is a drag.
    pub fn hover(&mut self, at: Option<DropAt>) {
        if self.active {
            self.at = at;
        }
    }

    /// The pointer was released over `over`.
    pub fn release(self, over: &DragItem) -> Release {
        if !self.active {
            return if over == &self.item {
                Release::Click
            } else {
                Release::Cancel
            };
        }
        match self.at {
            Some(at) => Release::Drop(self.item, at),
            None => Release::Cancel,
        }
    }
}

/// The list after a category was deleted: its channels move to the front group without a
/// category. `None` if unknown.
pub fn remove_category(cats: &[Category], id: &CategoryId) -> Option<Vec<Category>> {
    let i = cats.iter().position(|c| &c.id == id && !is_loose(c))?;
    let mut out = cats.to_vec();
    let gone = out.remove(i);
    if !gone.channels.is_empty() {
        match out.iter_mut().find(|c| is_loose(c)) {
            Some(l) => l.channels.extend(gone.channels),
            None => out.insert(
                0,
                Category {
                    id: CategoryId::new(NO_CATEGORY),
                    name: "Channels".to_owned(),
                    channels: gone.channels,
                },
            ),
        }
    }
    Some(out)
}

/// The list after a channel was deleted.
pub fn remove_channel(cats: &[Category], id: &ChannelId) -> Vec<Category> {
    let mut out = cats.to_vec();
    for c in &mut out {
        c.channels.retain(|ch| &ch.id != id);
    }
    out.retain(|c| !is_loose(c) || !c.channels.is_empty());
    out
}

/// The positions that give the list its order. Channels without a category come first
/// (0, 1, ...), the categories follow after them, and the channels of a category count from 0
/// inside it. Categories and loose channels share their position space on the host.
pub fn layout(cats: &[Category]) -> Vec<Placement> {
    let mut out = Vec::new();
    let mut next = 0;
    for c in cats.iter().filter(|c| is_loose(c)) {
        for ch in &c.channels {
            out.push(Placement {
                id: ch.id.0.clone(),
                position: next,
                parent: None,
            });
            next += 1;
        }
    }
    for c in cats.iter().filter(|c| !is_loose(c)) {
        out.push(Placement {
            id: c.id.0.clone(),
            position: next,
            parent: None,
        });
        next += 1;
        for (i, ch) in (0..).zip(&c.channels) {
            out.push(Placement {
                id: ch.id.0.clone(),
                position: i,
                parent: Some(c.id.0.clone()),
            });
        }
    }
    out
}

/// Rebuilds the list from placements (the mock host does this). Unknown ids are ignored; a
/// channel or category that is not mentioned keeps its place at the end.
pub fn apply(cats: &[Category], placements: &[Placement]) -> Vec<Category> {
    let all: Vec<&Channel> = cats.iter().flat_map(|c| &c.channels).collect();
    let pos = |id: &str| placements.iter().find(|p| p.id == id);
    let mut real: Vec<&Category> = cats.iter().filter(|c| !is_loose(c)).collect();
    real.sort_by_key(|c| pos(&c.id.0).map_or(i32::MAX, |p| p.position));
    let members = |parent: Option<&str>| {
        let mut v: Vec<&&Channel> = all
            .iter()
            .filter(|ch| {
                let p = pos(&ch.id.0);
                match (p, parent) {
                    (Some(p), _) => p.parent.as_deref() == parent,
                    // Not mentioned: stays where it was.
                    (None, _) => cats.iter().any(|c| {
                        c.channels.iter().any(|x| x.id == ch.id)
                            && (if is_loose(c) {
                                parent.is_none()
                            } else {
                                parent == Some(c.id.0.as_str())
                            })
                    }),
                }
            })
            .collect();
        v.sort_by_key(|ch| pos(&ch.id.0).map_or(i32::MAX, |p| p.position));
        v.into_iter().map(|ch| (*ch).clone()).collect::<Vec<_>>()
    };
    let mut out = Vec::new();
    let loose = members(None);
    if !loose.is_empty() {
        out.push(Category {
            id: CategoryId::new(NO_CATEGORY),
            name: "Channels".to_owned(),
            channels: loose,
        });
    }
    for c in real {
        out.push(Category {
            id: c.id.clone(),
            name: c.name.clone(),
            channels: members(Some(&c.id.0)),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rows_buttons_show_on_hover_on_the_chosen_row_and_while_its_menu_is_open() {
        let a = MenuTarget::Channel(ChannelId::new("a"));
        let b = MenuTarget::Channel(ChannelId::new("b"));
        assert!(!row_actions_shown(&a, None, false, None));
        assert!(!row_actions_shown(&a, Some(&b), false, Some(&b)));
        assert!(row_actions_shown(&a, Some(&a), false, None));
        assert!(row_actions_shown(&a, None, true, None));
        assert!(row_actions_shown(&a, None, false, Some(&a)));
    }

    fn ch(id: &str) -> Channel {
        Channel {
            id: ChannelId::new(id),
            name: id.to_owned(),
            topic: String::new(),
            unread: 0,
            mentions: 0,
            slowmode: 0,
            kind: crate::backend::ChannelKind::Text,
            private: false,
        }
    }

    fn cat(id: &str, channels: &[&str]) -> Category {
        Category {
            id: CategoryId::new(id),
            name: id.to_owned(),
            channels: channels.iter().map(|c| ch(c)).collect(),
        }
    }

    fn ids(cats: &[Category]) -> Vec<(String, Vec<String>)> {
        cats.iter()
            .map(|c| {
                (
                    c.id.0.clone(),
                    c.channels.iter().map(|x| x.id.0.clone()).collect(),
                )
            })
            .collect()
    }

    fn sample() -> Vec<Category> {
        vec![
            cat("-", &["lost"]),
            cat("k1", &["a", "b", "c"]),
            cat("k2", &["d"]),
        ]
    }

    #[test]
    fn channel_moves_inside_its_category() {
        let up = move_channel(&sample(), &ChannelId::new("b"), Step::Up).unwrap();
        assert_eq!(ids(&up)[1].1, ["b", "a", "c"]);
        let down = move_channel(&sample(), &ChannelId::new("b"), Step::Down).unwrap();
        assert_eq!(ids(&down)[1].1, ["a", "c", "b"]);
    }

    #[test]
    fn channel_at_the_edge_or_unknown_stays() {
        assert!(move_channel(&sample(), &ChannelId::new("a"), Step::Up).is_none());
        assert!(move_channel(&sample(), &ChannelId::new("c"), Step::Down).is_none());
        assert!(move_channel(&sample(), &ChannelId::new("zz"), Step::Down).is_none());
    }

    #[test]
    fn channel_goes_to_the_end_of_another_category() {
        let out = move_channel_to(&sample(), &ChannelId::new("a"), &CategoryId::new("k2")).unwrap();
        assert_eq!(ids(&out)[1].1, ["b", "c"]);
        assert_eq!(ids(&out)[2].1, ["d", "a"]);
        assert!(move_channel_to(&sample(), &ChannelId::new("a"), &CategoryId::new("k1")).is_none());
        assert!(
            move_channel_to(&sample(), &ChannelId::new("a"), &CategoryId::new("nope")).is_none()
        );
    }

    #[test]
    fn channel_leaves_for_no_category_and_the_group_appears() {
        let cats = vec![cat("k1", &["a", "b"])];
        let out =
            move_channel_to(&cats, &ChannelId::new("a"), &CategoryId::new(NO_CATEGORY)).unwrap();
        assert_eq!(
            ids(&out),
            [
                ("-".into(), vec!["a".into()]),
                ("k1".into(), vec!["b".into()])
            ]
        );
    }

    #[test]
    fn emptied_loose_group_disappears() {
        let out =
            move_channel_to(&sample(), &ChannelId::new("lost"), &CategoryId::new("k2")).unwrap();
        assert_eq!(
            ids(&out).iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
            ["k1", "k2"]
        );
    }

    #[test]
    fn categories_move_among_themselves() {
        let out = move_category(&sample(), &CategoryId::new("k2"), Step::Up).unwrap();
        assert_eq!(
            ids(&out).iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
            ["-", "k2", "k1"]
        );
        assert!(move_category(&sample(), &CategoryId::new("k1"), Step::Up).is_none());
        assert!(move_category(&sample(), &CategoryId::new("k2"), Step::Down).is_none());
        assert!(move_category(&sample(), &CategoryId::new("-"), Step::Down).is_none());
    }

    #[test]
    fn deleting_a_category_frees_its_channels() {
        let out = remove_category(&sample(), &CategoryId::new("k1")).unwrap();
        assert_eq!(
            ids(&out)[0],
            (
                "-".into(),
                vec!["lost".into(), "a".into(), "b".into(), "c".into()]
            )
        );
        let out = remove_category(&[cat("k1", &["a"])], &CategoryId::new("k1")).unwrap();
        assert_eq!(ids(&out), [("-".into(), vec!["a".into()])]);
        assert!(remove_category(&sample(), &CategoryId::new("-")).is_none());
    }

    #[test]
    fn deleting_a_channel_removes_it() {
        let out = remove_channel(&sample(), &ChannelId::new("lost"));
        assert_eq!(ids(&out).len(), 2);
        assert_eq!(
            ids(&remove_channel(&sample(), &ChannelId::new("b")))[1].1,
            ["a", "c"]
        );
    }

    #[test]
    fn layout_numbers_loose_channels_then_categories() {
        let l = layout(&sample());
        let get = |id: &str| l.iter().find(|p| p.id == id).unwrap().clone();
        assert_eq!((get("lost").position, get("lost").parent), (0, None));
        assert_eq!((get("k1").position, get("k1").parent), (1, None));
        assert_eq!((get("k2").position, get("k2").parent), (2, None));
        assert_eq!((get("b").position, get("b").parent), (1, Some("k1".into())));
        assert_eq!(l.len(), 7);
    }

    #[test]
    fn apply_inverts_layout() {
        let moved =
            move_channel_to(&sample(), &ChannelId::new("a"), &CategoryId::new("k2")).unwrap();
        let moved = move_category(&moved, &CategoryId::new("k2"), Step::Up).unwrap();
        assert_eq!(ids(&apply(&sample(), &layout(&moved))), ids(&moved));
    }

    fn cid(s: &str) -> ChannelId {
        ChannelId::new(s)
    }

    fn kid(s: &str) -> CategoryId {
        CategoryId::new(s)
    }

    fn order(cats: &[Category]) -> Vec<&str> {
        cats.iter().map(|c| c.id.0.as_str()).collect()
    }

    #[test]
    fn a_channel_drops_before_or_after_another_in_its_category() {
        let before = drop_channel(
            &sample(),
            &cid("c"),
            &DropAt::Channel(cid("a"), Half::Upper),
        );
        assert_eq!(ids(&before.unwrap())[1].1, ["c", "a", "b"]);
        let after = drop_channel(
            &sample(),
            &cid("a"),
            &DropAt::Channel(cid("b"), Half::Lower),
        );
        assert_eq!(ids(&after.unwrap())[1].1, ["b", "a", "c"]);
    }

    #[test]
    fn a_drop_that_changes_nothing_is_none() {
        // Right where it is: after the one above, before the one below, on itself.
        for at in [
            DropAt::Channel(cid("a"), Half::Lower),
            DropAt::Channel(cid("c"), Half::Upper),
            DropAt::Channel(cid("b"), Half::Upper),
            DropAt::Channel(cid("b"), Half::Lower),
        ] {
            assert!(drop_channel(&sample(), &cid("b"), &at).is_none(), "{at:?}");
        }
        assert!(drop_channel(&sample(), &cid("zz"), &DropAt::CategoryTop(kid("k1"))).is_none());
    }

    #[test]
    fn a_channel_drops_into_another_category() {
        let out = drop_channel(
            &sample(),
            &cid("b"),
            &DropAt::Channel(cid("d"), Half::Upper),
        );
        assert_eq!(ids(&out.unwrap())[2].1, ["b", "d"]);
        let top = drop_channel(&sample(), &cid("b"), &DropAt::CategoryTop(kid("k2"))).unwrap();
        assert_eq!(ids(&top)[1].1, ["a", "c"]);
        assert_eq!(ids(&top)[2].1, ["b", "d"]);
    }

    #[test]
    fn the_top_of_its_own_category_moves_a_channel_first() {
        let out = drop_channel(&sample(), &cid("c"), &DropAt::CategoryTop(kid("k1"))).unwrap();
        assert_eq!(ids(&out)[1].1, ["c", "a", "b"]);
        assert!(drop_channel(&sample(), &cid("a"), &DropAt::CategoryTop(kid("k1"))).is_none());
    }

    #[test]
    fn a_channel_drops_into_no_category_and_the_group_appears_or_vanishes() {
        let cats = vec![cat("k1", &["a", "b"])];
        let out = drop_channel(&cats, &cid("b"), &DropAt::CategoryTop(kid(NO_CATEGORY))).unwrap();
        assert_eq!(order(&out), ["-", "k1"]);
        assert_eq!(ids(&out)[0].1, ["b"]);
        assert_eq!(ids(&out)[1].1, ["a"]);
        // The last channel of the group leaves: the group goes.
        let out = drop_channel(&sample(), &cid("lost"), &DropAt::CategoryTop(kid("k2"))).unwrap();
        assert_eq!(order(&out), ["k1", "k2"]);
        assert_eq!(ids(&out)[1].1, ["lost", "d"]);
    }

    #[test]
    fn a_category_drops_before_or_after_another() {
        let out = drop_category(
            &sample(),
            &kid("k2"),
            &DropAt::Category(kid("k1"), Half::Upper),
        );
        assert_eq!(order(&out.unwrap()), ["-", "k2", "k1"]);
        let out = drop_category(
            &sample(),
            &kid("k1"),
            &DropAt::Category(kid("k2"), Half::Lower),
        );
        assert_eq!(order(&out.unwrap()), ["-", "k2", "k1"]);
        assert!(
            drop_category(
                &sample(),
                &kid("k1"),
                &DropAt::Category(kid("k2"), Half::Upper)
            )
            .is_none()
        );
        assert!(
            drop_category(
                &sample(),
                &kid("k1"),
                &DropAt::Category(kid("k1"), Half::Lower)
            )
            .is_none()
        );
        assert!(
            drop_category(
                &sample(),
                &kid("-"),
                &DropAt::Category(kid("k2"), Half::Lower)
            )
            .is_none()
        );
    }

    #[test]
    fn the_drop_target_follows_the_row_and_the_half() {
        let chan = DragItem::Channel(cid("a"));
        let on_d = DragRow::Channel(cid("d"), kid("k2"));
        assert_eq!(
            drop_at(&sample(), &chan, &on_d, Half::Lower),
            Some(DropAt::Channel(cid("d"), Half::Lower))
        );
        // A header: the top of its list.
        assert_eq!(
            drop_at(&sample(), &chan, &DragRow::Header(kid("k2")), Half::Upper),
            Some(DropAt::CategoryTop(kid("k2")))
        );
        // The upper half of the first category's header, with no group yet: no category.
        let cats = vec![cat("k1", &["a"]), cat("k2", &["b"])];
        assert_eq!(
            drop_at(&cats, &chan, &DragRow::Header(kid("k1")), Half::Upper),
            Some(DropAt::CategoryTop(kid(NO_CATEGORY)))
        );
        assert_eq!(
            drop_at(&cats, &chan, &DragRow::Header(kid("k1")), Half::Lower),
            Some(DropAt::CategoryTop(kid("k1")))
        );
        // A category over a channel row counts as that row's category.
        let cat_item = DragItem::Category(kid("k2"));
        assert_eq!(
            drop_at(
                &sample(),
                &cat_item,
                &DragRow::Channel(cid("a"), kid("k1")),
                Half::Upper
            ),
            Some(DropAt::Category(kid("k1"), Half::Upper))
        );
        // Never over the group without a category.
        assert_eq!(
            drop_at(
                &sample(),
                &cat_item,
                &DragRow::Header(kid("-")),
                Half::Upper
            ),
            None
        );
    }

    #[test]
    fn a_short_press_is_a_click_and_a_far_one_a_drag() {
        let item = DragItem::Channel(cid("a"));
        let mut d = ChanDrag::press(item.clone(), (10.0, 10.0));
        d.hover(Some(DropAt::CategoryTop(kid("k1"))));
        assert_eq!(d.at, None, "no drop target before it is a drag");
        d.moved((12.0, 12.0));
        assert!(!d.active);
        assert_eq!(d.clone().release(&item), Release::Click);
        assert_eq!(d.release(&DragItem::Channel(cid("b"))), Release::Cancel);
        let mut d = ChanDrag::press(item.clone(), (10.0, 10.0));
        d.moved((10.0, 16.0));
        assert!(d.active);
        assert_eq!(d.clone().release(&item), Release::Cancel, "no target");
        d.hover(Some(DropAt::CategoryTop(kid("k2"))));
        assert_eq!(
            d.release(&item),
            Release::Drop(item, DropAt::CategoryTop(kid("k2")))
        );
    }

    #[test]
    fn a_dragged_voice_channel_stays_in_the_voice_list() {
        let cats = sample();
        let voice = DragItem::Voice(cid("v2"));
        let v1 = DragRow::Voice(cid("v1"));
        let at = DropAt::Channel(cid("v1"), Half::Upper);
        assert_eq!(drop_at(&cats, &voice, &v1, Half::Upper), Some(at));
        for row in [
            DragRow::Channel(cid("a"), kid("k1")),
            DragRow::Header(kid("k1")),
        ] {
            assert_eq!(drop_at(&cats, &voice, &row, Half::Upper), None);
        }
        for item in [DragItem::Channel(cid("a")), DragItem::Category(kid("k1"))] {
            assert_eq!(drop_at(&cats, &item, &v1, Half::Upper), None);
        }
    }

    #[test]
    fn a_voice_channel_drops_before_or_after_another() {
        let voice = sample()[1].channels.clone();
        let order = |v: Option<Vec<Channel>>| v.map(|v| v.into_iter().map(|c| c.id).collect());
        let drop = |id: &str, over: &str, half| {
            let at = DropAt::Channel(cid(over), half);
            order(drop_voice(&voice, &cid(id), &at))
        };
        let ids = |v: [&str; 3]| Some(v.map(cid).to_vec());
        assert_eq!(drop("c", "a", Half::Upper), ids(["c", "a", "b"]));
        assert_eq!(drop("a", "b", Half::Lower), ids(["b", "a", "c"]));
        assert_eq!(drop("a", "b", Half::Upper), None::<Vec<_>>);
        assert_eq!(drop("a", "a", Half::Lower), None);
        assert_eq!(drop("a", "zz", Half::Lower), None);
    }
}
