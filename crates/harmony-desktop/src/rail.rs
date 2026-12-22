// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The arrangement of the server rail: communities and folders in order, and which folder is
//! open. Pure state; the backend only stores the result ([`Rail::layout`]).

use std::sync::atomic::{AtomicU64, Ordering};

use crate::backend::{CommunityId, Folder, FolderId, RailEntry};

/// Folders a user may have (the server enforces the same limit).
pub const MAX_FOLDERS: usize = 50;
/// Characters of a folder's name.
pub const MAX_FOLDER_NAME: usize = 32;
/// The colours offered for folders.
pub const FOLDER_COLORS: [[u8; 3]; 6] = [
    [0x5b, 0x8d, 0xef],
    [0x3b, 0xa5, 0x5d],
    [0xe0, 0x9f, 0x3e],
    [0xe0, 0x5d, 0x5d],
    [0x9b, 0x6b, 0xd6],
    [0x4f, 0xb5, 0xb5],
];

/// Something in the rail that can be dragged or have a menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailItem {
    Community(CommunityId),
    Folder(FolderId),
}

/// A fresh folder id: a ULID (26 Crockford characters), as the server's space list wants.
pub fn new_folder_id() -> FolderId {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let ms = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis()),
    )
    .unwrap_or(0);
    let mut random: u128 = 0;
    for round in 0..2u64 {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed) + round);
        random = (random << 40) | u128::from(h.finish() & 0xff_ffff_ffff);
    }
    let bits = (u128::from(ms) << 80) | (random & ((1u128 << 80) - 1));
    let id: String = (0..26)
        .rev()
        .map(|i| ALPHABET[usize::try_from((bits >> (i * 5)) & 31).unwrap_or(0)] as char)
        .collect();
    FolderId::new(id)
}

#[derive(Debug, Clone, Default)]
pub struct Rail {
    entries: Vec<RailEntry>,
    open: Option<FolderId>,
    /// The last arrangement taken over, with the communities not known here: those are not
    /// shown, but keep their place and are saved with the rest.
    kept: Vec<RailEntry>,
}

impl Rail {
    pub fn entries(&self) -> &[RailEntry] {
        &self.entries
    }

    /// The arrangement to hand to the backend: what is shown, with what is hidden put back.
    pub fn layout(&self) -> Vec<RailEntry> {
        let shown: Vec<&CommunityId> = self
            .entries
            .iter()
            .flat_map(|e| match e {
                RailEntry::Community(c) => std::slice::from_ref(c),
                RailEntry::Folder(f) => &f.communities,
            })
            .collect();
        let mut out = self.entries.clone();
        for (at, entry) in self.kept.iter().enumerate() {
            match entry {
                RailEntry::Community(c) => {
                    if !shown.contains(&c) {
                        out.insert(at.min(out.len()), entry.clone());
                    }
                }
                RailEntry::Folder(f) => {
                    let hidden: Vec<(usize, &CommunityId)> = f
                        .communities
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| !shown.contains(c))
                        .collect();
                    if hidden.is_empty() {
                        continue;
                    }
                    let visible = out.iter_mut().find_map(|e| match e {
                        RailEntry::Folder(x) if x.id == f.id => Some(x),
                        _ => None,
                    });
                    if let Some(folder) = visible {
                        for (i, c) in hidden {
                            let i = i.min(folder.communities.len());
                            folder.communities.insert(i, c.clone());
                        }
                    } else {
                        let folder = Folder {
                            communities: hidden.into_iter().map(|(_, c)| c.clone()).collect(),
                            ..f.clone()
                        };
                        out.insert(at.min(out.len()), RailEntry::Folder(folder));
                    }
                }
            }
        }
        out
    }

    pub fn folder(&self, id: &FolderId) -> Option<&Folder> {
        self.entries.iter().find_map(|e| match e {
            RailEntry::Folder(f) if &f.id == id => Some(f),
            _ => None,
        })
    }

    pub fn folder_of(&self, c: &CommunityId) -> Option<&Folder> {
        self.entries.iter().find_map(|e| match e {
            RailEntry::Folder(f) if f.communities.contains(c) => Some(f),
            _ => None,
        })
    }

    pub fn folder_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e, RailEntry::Folder(_)))
            .count()
    }

    pub fn open_folder(&self) -> Option<&Folder> {
        self.open.as_ref().and_then(|id| self.folder(id))
    }

    /// Takes the arrangement the backend remembers and fits it to the communities the user is
    /// in: unknown ones are hidden, missing ones are added at the end, empty folders vanish.
    pub fn set_layout(&mut self, layout: Vec<RailEntry>, communities: &[CommunityId]) {
        self.fit(layout, communities);
    }

    /// Fits the arrangement to the communities the user is in.
    pub fn sync(&mut self, communities: &[CommunityId]) {
        self.fit(self.layout(), communities);
    }

    fn fit(&mut self, full: Vec<RailEntry>, communities: &[CommunityId]) {
        self.kept.clone_from(&full);
        let mut seen: Vec<CommunityId> = vec![];
        let keep = |c: &CommunityId, seen: &mut Vec<CommunityId>| {
            let ok = communities.contains(c) && !seen.contains(c);
            if ok {
                seen.push(c.clone());
            }
            ok
        };
        let mut out: Vec<RailEntry> = vec![];
        for e in full {
            match e {
                RailEntry::Community(c) => {
                    if keep(&c, &mut seen) {
                        out.push(RailEntry::Community(c));
                    }
                }
                RailEntry::Folder(mut f) => {
                    f.communities.retain(|c| keep(c, &mut seen));
                    if !f.communities.is_empty() {
                        out.push(RailEntry::Folder(f));
                    }
                }
            }
        }
        for c in communities {
            if !seen.contains(c) {
                out.push(RailEntry::Community(c.clone()));
            }
        }
        self.entries = out;
        self.forget_closed();
    }

    fn forget_closed(&mut self) {
        if self.open_folder().is_none() {
            self.open = None;
        }
    }

    // -- opening --

    /// Opens the folder, or closes it if it is the open one.
    pub fn toggle_open(&mut self, id: &FolderId) {
        if self.open.as_ref() == Some(id) {
            self.open = None;
        } else if self.folder(id).is_some() {
            self.open = Some(id.clone());
        }
    }

    /// Closes the open folder; returns whether one was open.
    pub fn close(&mut self) -> bool {
        self.open.take().is_some()
    }

    // -- changing --

    fn position(&self, item: &RailItem) -> Option<usize> {
        self.entries.iter().position(|e| match (e, item) {
            (RailEntry::Community(c), RailItem::Community(x)) => c == x,
            (RailEntry::Folder(f), RailItem::Folder(x)) => &f.id == x,
            (RailEntry::Folder(f), RailItem::Community(x)) => f.communities.contains(x),
            _ => false,
        })
    }

    /// Takes a community out of wherever it is. Folders that become empty are removed.
    fn detach(&mut self, c: &CommunityId) {
        take_out(&mut self.entries, c);
        self.forget_closed();
    }

    /// The user is no longer in `c`: it leaves the arrangement for good.
    pub fn forget(&mut self, c: &CommunityId) {
        take_out(&mut self.kept, c);
        self.detach(c);
    }

    /// Makes a folder of `first` and `second` where `first` is. Returns its id.
    pub fn group(&mut self, first: &CommunityId, second: &CommunityId) -> Option<FolderId> {
        let known =
            |r: &Self, c: &CommunityId| r.position(&RailItem::Community(c.clone())).is_some();
        if first == second
            || self.folder_count() >= MAX_FOLDERS
            || !known(self, first)
            || !known(self, second)
        {
            return None;
        }
        let folder = Folder {
            id: new_folder_id(),
            name: None,
            color: None,
            communities: vec![first.clone(), second.clone()],
        };
        let id = folder.id.clone();
        self.detach(second);
        // The folder takes the place of `first`, or comes right after the folder it is in.
        let at = self.position(&RailItem::Community(first.clone()))?;
        if matches!(self.entries[at], RailEntry::Community(_)) {
            self.entries[at] = RailEntry::Folder(folder);
        } else {
            let alone =
                matches!(&self.entries[at], RailEntry::Folder(f) if f.communities.len() == 1);
            self.detach(first);
            let at = if alone { at } else { at + 1 };
            self.entries
                .insert(at.min(self.entries.len()), RailEntry::Folder(folder));
        }
        Some(id)
    }

    /// A folder of one community.
    pub fn new_folder(&mut self, c: &CommunityId) -> Option<FolderId> {
        if self.folder_count() >= MAX_FOLDERS {
            return None;
        }
        let at = self.position(&RailItem::Community(c.clone()))?;
        let was_in_folder = self.folder_of(c).is_some();
        self.detach(c);
        let id = new_folder_id();
        let folder = Folder {
            id: id.clone(),
            name: None,
            color: None,
            communities: vec![c.clone()],
        };
        let at = if was_in_folder { at + 1 } else { at };
        self.entries
            .insert(at.min(self.entries.len()), RailEntry::Folder(folder));
        Some(id)
    }

    /// Puts a community into a folder, before `before` (or at the end).
    pub fn add_to_folder(
        &mut self,
        c: &CommunityId,
        folder: &FolderId,
        before: Option<&CommunityId>,
    ) -> bool {
        if self.folder(folder).is_none() || self.position(&RailItem::Community(c.clone())).is_none()
        {
            return false;
        }
        if self
            .folder(folder)
            .is_some_and(|f| f.communities.contains(c))
        {
            // Already inside: only the place changes.
            let Some(f) = self.folder_mut(folder) else {
                return false;
            };
            f.communities.retain(|x| x != c);
            let at = before
                .and_then(|b| f.communities.iter().position(|x| x == b))
                .unwrap_or(f.communities.len());
            f.communities.insert(at, c.clone());
            return true;
        }
        self.detach(c);
        let Some(f) = self.folder_mut(folder) else {
            return false;
        };
        let at = before
            .and_then(|b| f.communities.iter().position(|x| x == b))
            .unwrap_or(f.communities.len());
        f.communities.insert(at, c.clone());
        true
    }

    /// Takes a community out of its folder; it lands right after the folder.
    pub fn remove_from_folder(&mut self, c: &CommunityId) -> bool {
        let Some(folder) = self.folder_of(c).map(|f| f.id.clone()) else {
            return false;
        };
        let at = self
            .position(&RailItem::Folder(folder.clone()))
            .unwrap_or(0);
        let alone = self
            .folder(&folder)
            .is_some_and(|f| f.communities.len() == 1);
        self.detach(c);
        let at = if alone { at } else { at + 1 };
        self.entries
            .insert(at.min(self.entries.len()), RailEntry::Community(c.clone()));
        true
    }

    fn folder_mut(&mut self, id: &FolderId) -> Option<&mut Folder> {
        self.entries.iter_mut().find_map(|e| match e {
            RailEntry::Folder(f) if &f.id == id => Some(f),
            _ => None,
        })
    }

    /// Renames a folder; blank or `None` clears the name.
    pub fn rename(&mut self, id: &FolderId, name: Option<&str>) -> bool {
        let name = name
            .map(|n| n.trim().chars().take(MAX_FOLDER_NAME).collect::<String>())
            .filter(|n| !n.is_empty());
        match self.folder_mut(id) {
            Some(f) if f.name != name => {
                f.name = name;
                true
            }
            _ => false,
        }
    }

    pub fn recolor(&mut self, id: &FolderId, color: Option<[u8; 3]>) -> bool {
        match self.folder_mut(id) {
            Some(f) if f.color != color => {
                f.color = color;
                true
            }
            _ => false,
        }
    }

    /// Dissolves a folder: its communities take its place in the rail.
    pub fn dissolve(&mut self, id: &FolderId) -> bool {
        let Some(at) = self.position(&RailItem::Folder(id.clone())) else {
            return false;
        };
        let RailEntry::Folder(f) = self.entries.remove(at) else {
            return false;
        };
        for (i, c) in f.communities.into_iter().enumerate() {
            self.entries.insert(at + i, RailEntry::Community(c));
        }
        // Those hidden in it are freed too.
        self.kept = std::mem::take(&mut self.kept)
            .into_iter()
            .flat_map(|e| match e {
                RailEntry::Folder(f) if &f.id == id => f
                    .communities
                    .into_iter()
                    .map(RailEntry::Community)
                    .collect(),
                e => vec![e],
            })
            .collect();
        self.forget_closed();
        true
    }

    /// Moves a rail entry (or a community inside its folder) up (`-1`) or down (`1`).
    pub fn move_item(&mut self, item: &RailItem, delta: i32) -> bool {
        let step = |len: usize, at: usize| -> Option<usize> {
            let to = i64::try_from(at).ok()? + i64::from(delta);
            usize::try_from(to).ok().filter(|t| *t < len && *t != at)
        };
        if let RailItem::Community(c) = item
            && let Some(f) = self.folder_of(c).map(|f| f.id.clone())
            && let Some(folder) = self.folder_mut(&f)
        {
            let at = folder.communities.iter().position(|x| x == c).unwrap_or(0);
            let Some(to) = step(folder.communities.len(), at) else {
                return false;
            };
            folder.communities.swap(at, to);
            return true;
        }
        let Some(at) = self.position(item) else {
            return false;
        };
        let Some(to) = step(self.entries.len(), at) else {
            return false;
        };
        self.entries.swap(at, to);
        true
    }

    /// Moves a community out of its folder (if any) to a place of its own in the rail, before
    /// the rail entry `before` (a community outside folders), or at the end.
    fn place_in_rail(&mut self, c: &CommunityId, before: Option<&CommunityId>) {
        self.detach(c);
        let at = before
            .and_then(|b| self.position(&RailItem::Community(b.clone())))
            .unwrap_or(self.entries.len());
        self.entries.insert(at, RailEntry::Community(c.clone()));
    }

    /// What dropping `dragged` on the empty space of the rail does: a community leaves its
    /// folder and goes last; a folder goes last. False when nothing changes.
    pub fn drop_at_end(&mut self, dragged: &RailItem) -> bool {
        let Some(at) = self.position(dragged) else {
            return false;
        };
        match dragged {
            RailItem::Community(c) => {
                let loose_and_last = at + 1 == self.entries.len() && self.folder_of(c).is_none();
                if loose_and_last {
                    return false;
                }
                self.place_in_rail(c, None);
            }
            RailItem::Folder(_) => {
                if at + 1 == self.entries.len() {
                    return false;
                }
                let entry = self.entries.remove(at);
                self.entries.push(entry);
            }
        }
        true
    }

    /// What dropping `dragged` onto `target` does:
    /// - a community in a folder onto its own folder: nothing;
    /// - a community in a folder onto a community outside folders: out of the folder, before it;
    /// - a community onto a community in a folder: into that folder, before it;
    /// - a community onto another community: a new folder of both;
    /// - a community onto a folder: into the folder, at the end;
    /// - a folder onto anything in the rail: the folder moves before it.
    pub fn drop_on(&mut self, dragged: &RailItem, target: &RailItem) -> bool {
        if dragged == target {
            return false;
        }
        match (dragged, target) {
            (RailItem::Community(c), RailItem::Community(t)) => {
                if self.folder_of(c).is_some() && self.folder_of(t).is_none() {
                    self.place_in_rail(c, Some(t));
                    true
                } else if let Some(f) = self.folder_of(t).map(|f| f.id.clone()) {
                    self.add_to_folder(c, &f, Some(t))
                } else {
                    self.group(t, c).is_some()
                }
            }
            (RailItem::Community(c), RailItem::Folder(f)) => {
                if self.folder(f).is_some_and(|f| f.communities.contains(c)) {
                    return false;
                }
                self.add_to_folder(c, f, None)
            }
            (RailItem::Folder(_), t) => {
                if let RailItem::Community(c) = t
                    && self.folder_of(c).is_some()
                {
                    return false;
                }
                let (Some(from), Some(to)) = (self.position(dragged), self.position(t)) else {
                    return false;
                };
                let entry = self.entries.remove(from);
                let to = if from < to { to - 1 } else { to };
                self.entries.insert(to, entry);
                true
            }
        }
    }
}

/// Removes `c` from an arrangement, and folders that become empty by it.
fn take_out(entries: &mut Vec<RailEntry>, c: &CommunityId) {
    for e in entries.iter_mut() {
        if let RailEntry::Folder(f) = e {
            f.communities.retain(|x| x != c);
        }
    }
    entries.retain(|e| match e {
        RailEntry::Community(x) => x != c,
        RailEntry::Folder(f) => !f.communities.is_empty(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: &str) -> CommunityId {
        CommunityId::new(id)
    }

    fn rail(ids: &[&str]) -> Rail {
        let ids: Vec<CommunityId> = ids.iter().map(|i| c(i)).collect();
        let mut r = Rail::default();
        r.set_layout(vec![], &ids);
        r
    }

    /// The rail as text: `a [b c] d`.
    fn show(r: &Rail) -> String {
        r.entries()
            .iter()
            .map(|e| match e {
                RailEntry::Community(c) => c.0.clone(),
                RailEntry::Folder(f) => format!(
                    "[{}]",
                    f.communities
                        .iter()
                        .map(|c| c.0.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                ),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn folder_ids_are_ulids() {
        let id = new_folder_id();
        assert_eq!(id.0.len(), 26);
        assert!(
            id.0.bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
        );
        assert_ne!(id, new_folder_id());
    }

    #[test]
    fn communities_without_a_layout_stay_in_order() {
        assert_eq!(show(&rail(&["a", "b", "c"])), "a b c");
    }

    #[test]
    fn a_layout_is_fitted_to_the_communities() {
        let mut r = rail(&[]);
        let f = Folder {
            id: FolderId::new("f"),
            name: None,
            color: None,
            communities: vec![c("b"), c("gone")],
        };
        r.set_layout(
            vec![
                RailEntry::Community(c("a")),
                RailEntry::Folder(f),
                RailEntry::Folder(Folder {
                    id: FolderId::new("empty"),
                    name: None,
                    color: None,
                    communities: vec![c("gone")],
                }),
            ],
            &[c("a"), c("b"), c("new")],
        );
        assert_eq!(show(&r), "a [b] new");
    }

    #[test]
    fn dragging_a_community_onto_another_makes_a_folder() {
        let mut r = rail(&["a", "b", "c"]);
        assert!(r.drop_on(&RailItem::Community(c("c")), &RailItem::Community(c("a"))));
        assert_eq!(show(&r), "[a c] b");
        assert!(r.folder_of(&c("c")).is_some());
    }

    #[test]
    fn grouping_keeps_the_place_of_the_target() {
        let mut r = rail(&["a", "b", "c", "d"]);
        // Dragging an earlier one onto a later one: the folder sits where the target was.
        assert!(r.drop_on(&RailItem::Community(c("a")), &RailItem::Community(c("c"))));
        assert_eq!(show(&r), "b [c a] d");
    }

    #[test]
    fn dropping_on_a_folder_or_a_member_adds_to_it() {
        let mut r = rail(&["a", "b", "c", "d"]);
        let f = r.group(&c("a"), &c("b")).unwrap();
        assert!(r.drop_on(&RailItem::Community(c("c")), &RailItem::Folder(f.clone())));
        assert_eq!(show(&r), "[a b c] d");
        assert!(r.drop_on(&RailItem::Community(c("d")), &RailItem::Community(c("b"))));
        assert_eq!(show(&r), "[a d b c]");
        // The last community leaving a folder removes it (a member dropped on the rail leaves).
        let mut r = rail(&["a", "b", "c"]);
        let f = r.new_folder(&c("a")).unwrap();
        assert_eq!(show(&r), "[a] b c");
        assert!(r.drop_on(&RailItem::Community(c("a")), &RailItem::Community(c("c"))));
        assert_eq!(show(&r), "b a c");
        assert!(r.folder(&f).is_none());
    }

    #[test]
    fn moving_in_and_out_of_folders() {
        let mut r = rail(&["a", "b", "c"]);
        let f = r.group(&c("a"), &c("b")).unwrap();
        assert!(r.remove_from_folder(&c("a")));
        assert_eq!(show(&r), "[b] a c");
        assert!(r.add_to_folder(&c("c"), &f, None));
        assert_eq!(show(&r), "[b c] a");
        assert!(!r.remove_from_folder(&c("a")), "not in a folder");
        // Taking the only member out leaves it where the folder was.
        let mut r = rail(&["a", "b"]);
        r.new_folder(&c("b")).unwrap();
        assert!(r.remove_from_folder(&c("b")));
        assert_eq!(show(&r), "a b");
    }

    #[test]
    fn dissolving_puts_the_communities_back_in_place() {
        let mut r = rail(&["a", "b", "c", "d"]);
        let f = r.group(&c("b"), &c("c")).unwrap();
        r.toggle_open(&f);
        assert!(r.dissolve(&f));
        assert_eq!(show(&r), "a b c d");
        assert!(r.open_folder().is_none());
        assert!(!r.dissolve(&f));
    }

    #[test]
    fn open_and_close() {
        let mut r = rail(&["a", "b"]);
        let f = r.group(&c("a"), &c("b")).unwrap();
        assert!(r.open_folder().is_none());
        r.toggle_open(&f);
        assert_eq!(r.open_folder().map(|f| f.communities.len()), Some(2));
        r.toggle_open(&f);
        assert!(r.open_folder().is_none(), "clicking again closes it");
        r.toggle_open(&f);
        assert!(r.close());
        assert!(!r.close(), "Esc with nothing open does nothing");
        r.toggle_open(&f);
        r.sync(&[c("a")]);
        assert_eq!(show(&r), "[a]");
        r.sync(&[]);
        assert!(
            r.open_folder().is_none(),
            "an open folder that is gone closes"
        );
    }

    #[test]
    fn rename_and_recolor() {
        let mut r = rail(&["a"]);
        let f = r.new_folder(&c("a")).unwrap();
        assert!(r.rename(&f, Some("  Games  ")));
        assert_eq!(r.folder(&f).unwrap().name.as_deref(), Some("Games"));
        assert!(!r.rename(&f, Some("Games")));
        assert!(r.rename(&f, Some("   ")));
        assert_eq!(r.folder(&f).unwrap().name, None);
        assert!(r.rename(&f, Some(&"x".repeat(40))));
        assert_eq!(
            r.folder(&f)
                .unwrap()
                .name
                .as_ref()
                .map(|n| n.chars().count()),
            Some(32)
        );
        assert!(r.recolor(&f, Some(FOLDER_COLORS[0])));
        assert!(!r.recolor(&f, Some(FOLDER_COLORS[0])));
    }

    #[test]
    fn move_up_and_down() {
        let mut r = rail(&["a", "b", "c"]);
        assert!(r.move_item(&RailItem::Community(c("a")), 1));
        assert_eq!(show(&r), "b a c");
        assert!(!r.move_item(&RailItem::Community(c("c")), 1));
        assert!(!r.move_item(&RailItem::Community(c("b")), -1));
        let f = r.group(&c("a"), &c("c")).unwrap();
        assert_eq!(show(&r), "b [a c]");
        // Inside a folder the community moves among its neighbours.
        assert!(r.move_item(&RailItem::Community(c("c")), -1));
        assert_eq!(show(&r), "b [c a]");
        assert!(r.move_item(&RailItem::Folder(f), -1));
        assert_eq!(show(&r), "[c a] b");
    }

    #[test]
    fn dragging_a_folder_reorders_the_rail() {
        let mut r = rail(&["a", "b", "c", "d"]);
        let f = r.group(&c("a"), &c("b")).unwrap();
        assert_eq!(show(&r), "[a b] c d");
        assert!(r.drop_on(&RailItem::Folder(f.clone()), &RailItem::Community(c("d"))));
        assert_eq!(show(&r), "c [a b] d");
        // A member of a folder is not a place in the rail.
        r.group(&c("c"), &c("d")).unwrap();
        assert_eq!(show(&r), "[c d] [a b]");
        assert!(!r.drop_on(&RailItem::Folder(f), &RailItem::Community(c("d"))));
    }

    #[test]
    fn dragging_a_member_onto_the_rail_takes_it_out_before_the_target() {
        let mut r = rail(&["a", "b", "c", "d"]);
        r.group(&c("b"), &c("c")).unwrap();
        assert_eq!(show(&r), "a [b c] d");
        assert!(r.drop_on(&RailItem::Community(c("c")), &RailItem::Community(c("a"))));
        assert_eq!(show(&r), "c a [b] d");
        assert!(r.drop_on(&RailItem::Community(c("b")), &RailItem::Community(c("d"))));
        assert_eq!(show(&r), "c a b d", "the emptied folder is gone");
        // Dropped on a folder in the rail: it moves into that folder.
        let mut r = rail(&["a", "b", "c", "d"]);
        let f = r.group(&c("c"), &c("d")).unwrap();
        r.group(&c("a"), &c("b")).unwrap();
        assert_eq!(show(&r), "[a b] [c d]");
        assert!(r.drop_on(&RailItem::Community(c("b")), &RailItem::Folder(f)));
        assert_eq!(show(&r), "[a] [c d b]");
    }

    #[test]
    fn dragging_a_member_to_empty_rail_space_puts_it_last() {
        let mut r = rail(&["a", "b", "c"]);
        r.group(&c("a"), &c("b")).unwrap();
        assert!(r.drop_at_end(&RailItem::Community(c("a"))));
        assert_eq!(show(&r), "[b] c a");
        assert!(r.drop_at_end(&RailItem::Community(c("b"))));
        assert_eq!(show(&r), "c a b");
        // Already last, and not in a folder: nothing to do.
        assert!(!r.drop_at_end(&RailItem::Community(c("b"))));
        assert!(!r.drop_at_end(&RailItem::Community(c("nope"))));
    }

    #[test]
    fn dragging_a_member_between_folders() {
        let mut r = rail(&["a", "b", "c", "d"]);
        let f1 = r.group(&c("a"), &c("b")).unwrap();
        let f2 = r.group(&c("c"), &c("d")).unwrap();
        assert_eq!(show(&r), "[a b] [c d]");
        assert!(r.drop_on(&RailItem::Community(c("a")), &RailItem::Folder(f2.clone())));
        assert_eq!(show(&r), "[b] [c d a]");
        assert!(r.drop_on(&RailItem::Community(c("d")), &RailItem::Community(c("b"))));
        assert_eq!(show(&r), "[d b] [c a]");
        assert!(r.folder(&f1).is_some());
    }

    #[test]
    fn dropping_a_member_on_its_own_folder_or_place_changes_nothing() {
        let mut r = rail(&["a", "b", "c"]);
        let f = r.group(&c("a"), &c("b")).unwrap();
        assert!(!r.drop_on(&RailItem::Community(c("b")), &RailItem::Folder(f)));
        assert!(!r.drop_on(&RailItem::Community(c("b")), &RailItem::Community(c("b"))));
        assert_eq!(show(&r), "[a b] c");
    }

    #[test]
    fn at_most_fifty_folders() {
        let ids: Vec<String> = (0..120).map(|i| format!("c{i}")).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let mut r = rail(&refs);
        for i in 0..MAX_FOLDERS {
            assert!(r.new_folder(&c(&format!("c{i}"))).is_some());
        }
        assert!(r.new_folder(&c("c60")).is_none());
        assert!(r.group(&c("c60"), &c("c61")).is_none());
    }
}
