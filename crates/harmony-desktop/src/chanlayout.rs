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
}
