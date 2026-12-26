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

/// What the pointer is over while something is dragged in the rail.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// Above the first item: Home, the line under it and the strip over it.
    Top,
    /// Below the last item of the rail.
    End,
    /// An icon, and the height of the pointer in it: 0 is its top and 1 its bottom (the space
    /// around the icon is outside that range).
    Item(RailItem, f32),
    /// The head of the open folder's column.
    FolderTop(FolderId),
    /// Below the last community of the open folder's column.
    FolderEnd(FolderId),
}

/// Where a drop lands. There is one way to say each place, so what is drawn for it is what the
/// drop does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// The drop would change nothing.
    Nothing,
    /// Before `before` (or last), in the rail or inside `folder`.
    At {
        folder: Option<FolderId>,
        before: Option<RailItem>,
    },
    /// A new folder with this community.
    Group(CommunityId),
    /// Into this folder, last.
    Into(FolderId),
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

    /// Whether the item is in the rail.
    pub fn holds(&self, item: &RailItem) -> bool {
        self.position(item).is_some()
    }

    /// Where `dragged` would land if it were let go over `target`.
    pub fn place(&self, dragged: &RailItem, target: &Target) -> Place {
        let place = self.aim(dragged, target);
        if self.arranged(dragged, &place).is_some() {
            place
        } else {
            Place::Nothing
        }
    }

    /// Does what [`Rail::place`] answered; false when nothing changes.
    pub fn drop_to(&mut self, dragged: &RailItem, place: &Place) -> bool {
        let Some(entries) = self.arranged(dragged, place) else {
            return false;
        };
        self.entries = entries;
        self.forget_closed();
        true
    }

    /// Moves an item first in the rail, or a community in a folder first in that folder.
    pub fn move_to_top(&mut self, item: &RailItem) -> bool {
        let folder = match item {
            RailItem::Community(c) => self.folder_of(c).map(|f| f.id.clone()),
            RailItem::Folder(_) => None,
        };
        let before = self.nth(folder.as_ref(), 0);
        self.drop_to(item, &Place::At { folder, before })
    }

    /// The `n`th item of the rail, or of a folder.
    fn nth(&self, folder: Option<&FolderId>, n: usize) -> Option<RailItem> {
        match folder {
            Some(f) => self
                .folder(f)
                .and_then(|f| f.communities.get(n))
                .map(|c| RailItem::Community(c.clone())),
            None => self.entries.get(n).map(item_of),
        }
    }

    /// The place the pointer means, whether or not a drop there would change anything.
    fn aim(&self, dragged: &RailItem, target: &Target) -> Place {
        let loose = |n| Place::At {
            folder: None,
            before: self.nth(None, n),
        };
        let community = matches!(dragged, RailItem::Community(_));
        match target {
            Target::Top => loose(0),
            Target::End => loose(self.entries.len()),
            Target::FolderTop(f) | Target::FolderEnd(f) => {
                if !community || self.folder(f).is_none() {
                    return Place::Nothing;
                }
                let before = match target {
                    Target::FolderTop(_) => self.nth(Some(f), 0),
                    _ => None,
                };
                Place::At {
                    folder: Some(f.clone()),
                    before,
                }
            }
            Target::Item(item, at) => {
                if item == dragged {
                    return Place::Nothing;
                }
                let upper = *at <= 0.5;
                if let RailItem::Community(t) = item
                    && let Some(f) = self.folder_of(t)
                {
                    if !community {
                        return Place::Nothing;
                    }
                    let n = f.communities.iter().position(|c| c == t).unwrap_or(0);
                    let folder = Some(f.id.clone());
                    let before = self.nth(folder.as_ref(), if upper { n } else { n + 1 });
                    return Place::At { folder, before };
                }
                let Some(n) = self.position(item) else {
                    return Place::Nothing;
                };
                if !community {
                    loose(if upper { n } else { n + 1 })
                } else if *at < 0.25 {
                    loose(n)
                } else if *at > 0.75 {
                    loose(n + 1)
                } else {
                    match item {
                        RailItem::Community(c) => Place::Group(c.clone()),
                        RailItem::Folder(f) => Place::Into(f.clone()),
                    }
                }
            }
        }
    }

    /// The arrangement after a drop, or `None` when it would be the same.
    fn arranged(&self, dragged: &RailItem, place: &Place) -> Option<Vec<RailEntry>> {
        self.position(dragged)?;
        let mut out = self.entries.clone();
        match (dragged, place) {
            (RailItem::Community(c), Place::Group(t)) => {
                if c == t || self.folder_count() >= MAX_FOLDERS {
                    return None;
                }
                take_out(&mut out, c);
                let at = out
                    .iter()
                    .position(|e| matches!(e, RailEntry::Community(x) if x == t))?;
                out[at] = RailEntry::Folder(Folder {
                    id: new_folder_id(),
                    name: None,
                    color: None,
                    communities: vec![t.clone(), c.clone()],
                });
            }
            (RailItem::Community(c), Place::Into(f)) => {
                if self.folder(f)?.communities.contains(c) {
                    return None;
                }
                take_out(&mut out, c);
                folder_in(&mut out, f)?.communities.push(c.clone());
            }
            (
                RailItem::Community(c),
                Place::At {
                    folder: Some(f),
                    before,
                },
            ) => {
                let inside = &self.folder(f)?.communities;
                let mut at = match before {
                    Some(RailItem::Community(b)) => inside.iter().position(|x| x == b)?,
                    Some(RailItem::Folder(_)) => return None,
                    None => inside.len(),
                };
                if let Some(from) = inside.iter().position(|x| x == c) {
                    folder_in(&mut out, f)?.communities.remove(from);
                    at -= usize::from(from < at);
                } else {
                    take_out(&mut out, c);
                }
                folder_in(&mut out, f)?.communities.insert(at, c.clone());
            }
            (
                _,
                Place::At {
                    folder: None,
                    before,
                },
            ) => {
                let mut at = match before {
                    Some(b) => self.entries.iter().position(|e| &item_of(e) == b)?,
                    None => self.entries.len(),
                };
                let from = self.position(dragged)?;
                let entry = match dragged {
                    RailItem::Community(c) => {
                        let gone = match &self.entries[from] {
                            RailEntry::Community(_) => true,
                            RailEntry::Folder(f) => f.communities.len() == 1,
                        };
                        take_out(&mut out, c);
                        at -= usize::from(gone && from < at);
                        RailEntry::Community(c.clone())
                    }
                    RailItem::Folder(_) => {
                        at -= usize::from(from < at);
                        out.remove(from)
                    }
                };
                out.insert(at.min(out.len()), entry);
            }
            _ => return None,
        }
        (out != self.entries).then_some(out)
    }
}

/// The item a rail entry is.
pub fn item_of(e: &RailEntry) -> RailItem {
    match e {
        RailEntry::Community(c) => RailItem::Community(c.clone()),
        RailEntry::Folder(f) => RailItem::Folder(f.id.clone()),
    }
}

fn folder_in<'a>(entries: &'a mut [RailEntry], id: &FolderId) -> Option<&'a mut Folder> {
    entries.iter_mut().find_map(|e| match e {
        RailEntry::Folder(f) if &f.id == id => Some(f),
        _ => None,
    })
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

    #[allow(clippy::needless_pass_by_value)]
    fn let_go(r: &mut Rail, dragged: &RailItem, target: Target) -> bool {
        let place = r.place(dragged, &target);
        r.drop_to(dragged, &place)
    }

    /// The middle of an icon.
    fn on(item: RailItem) -> Target {
        Target::Item(item, 0.5)
    }

    /// An item in a case: `a` is a community, `F` the folder.
    fn named(s: &str) -> RailItem {
        if s == "F" {
            RailItem::Folder(FolderId::new("F"))
        } else {
            RailItem::Community(c(s))
        }
    }

    fn told(place: &Place) -> String {
        let name = |i: &RailItem| match i {
            RailItem::Community(c) => c.0.clone(),
            RailItem::Folder(f) => f.0.clone(),
        };
        match place {
            Place::Nothing => "nothing".into(),
            Place::Group(c) => format!("folder with {}", c.0),
            Place::Into(f) => format!("into {}", f.0),
            Place::At { folder, before } => {
                let at = before
                    .as_ref()
                    .map_or_else(|| "last".into(), |b| format!("before {}", name(b)));
                folder
                    .as_ref()
                    .map_or_else(|| at.clone(), |f| format!("in {} {at}", f.0))
            }
        }
    }

    /// The web has the same table (`rail.spec.ts`).
    #[test]
    fn places_of_a_drop() {
        // The rail is `a b [c d] e`; the folder is F.
        let start = || {
            let ids: Vec<CommunityId> = ["a", "b", "c", "d", "e"].iter().map(|i| c(i)).collect();
            let mut r = Rail::default();
            r.set_layout(
                vec![
                    RailEntry::Community(c("a")),
                    RailEntry::Community(c("b")),
                    RailEntry::Folder(Folder {
                        id: FolderId::new("F"),
                        name: None,
                        color: None,
                        communities: vec![c("c"), c("d")],
                    }),
                    RailEntry::Community(c("e")),
                ],
                &ids,
            );
            r
        };
        let item = |s: &str, at: f32| Target::Item(named(s), at);
        let f = || FolderId::new("F");
        let cases: Vec<(&str, Target, &str, &str)> = vec![
            ("e", Target::Top, "before a", "e a b [c d]"),
            ("a", Target::Top, "nothing", ""),
            ("a", Target::End, "last", "b [c d] e a"),
            ("e", Target::End, "nothing", ""),
            ("e", item("a", 0.1), "before a", "e a b [c d]"),
            ("e", item("a", -0.05), "before a", "e a b [c d]"),
            ("e", item("a", 0.9), "before b", "a e b [c d]"),
            ("a", item("b", 0.9), "before F", "b a [c d] e"),
            ("a", item("b", 0.1), "nothing", ""),
            ("b", item("a", 0.9), "nothing", ""),
            ("e", item("a", 0.25), "folder with a", "[a e] b [c d]"),
            ("e", item("a", 0.75), "folder with a", "[a e] b [c d]"),
            ("a", item("a", 0.5), "nothing", ""),
            ("c", item("a", 0.5), "folder with a", "[a c] b [d] e"),
            ("a", item("F", 0.5), "into F", "b [c d a] e"),
            ("c", item("F", 0.5), "nothing", ""),
            ("a", item("F", 0.1), "before F", "b a [c d] e"),
            ("a", item("F", 0.9), "before e", "b [c d] a e"),
            ("c", item("F", 0.1), "before F", "a b c [d] e"),
            ("c", item("a", 0.1), "before a", "c a b [d] e"),
            ("d", Target::Top, "before a", "d a b [c] e"),
            ("c", item("d", 0.9), "in F last", "a b [d c] e"),
            ("d", item("c", 0.1), "in F before c", "a b [d c] e"),
            ("c", item("d", 0.1), "nothing", ""),
            ("a", item("d", 0.3), "in F before d", "b [c a d] e"),
            ("a", Target::FolderTop(f()), "in F before c", "b [a c d] e"),
            ("a", Target::FolderEnd(f()), "in F last", "b [c d a] e"),
            ("d", Target::FolderEnd(f()), "nothing", ""),
            ("F", Target::Top, "before a", "[c d] a b e"),
            ("F", Target::End, "last", "a b e [c d]"),
            ("F", item("b", 0.4), "before b", "a [c d] b e"),
            ("F", item("b", 0.6), "nothing", ""),
            ("F", item("e", 0.6), "last", "a b e [c d]"),
            ("F", item("c", 0.5), "nothing", ""),
            ("F", Target::FolderEnd(f()), "nothing", ""),
        ];
        for (dragged, target, place, after) in cases {
            let mut r = start();
            let answer = r.place(&named(dragged), &target);
            assert_eq!(told(&answer), place, "{dragged} on {target:?}");
            let changed = r.drop_to(&named(dragged), &answer);
            assert_eq!(changed, place != "nothing", "{dragged} on {target:?}");
            let want = if changed { after } else { "a b [c d] e" };
            assert_eq!(show(&r), want, "{dragged} on {target:?}");
        }
    }

    #[test]
    fn an_emptied_folder_goes_and_the_place_stays() {
        let mut r = rail(&["a", "b", "c"]);
        let f = r.new_folder(&c("a")).unwrap();
        r.toggle_open(&f);
        assert!(let_go(&mut r, &named("a"), Target::Item(named("b"), 0.9)));
        assert_eq!(show(&r), "b a c");
        assert!(r.open_folder().is_none());
    }

    #[test]
    fn move_to_top() {
        let mut r = rail(&["a", "b", "c", "d"]);
        r.group(&c("c"), &c("d"));
        assert!(r.move_to_top(&named("d")));
        assert_eq!(show(&r), "a b [d c]");
        assert!(!r.move_to_top(&named("a")));
        let f = r.folder_of(&c("c")).unwrap().id.clone();
        assert!(r.move_to_top(&RailItem::Folder(f)));
        assert_eq!(show(&r), "[d c] a b");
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
        assert!(let_go(
            &mut r,
            &RailItem::Community(c("c")),
            on(RailItem::Community(c("a")))
        ));
        assert_eq!(show(&r), "[a c] b");
        assert!(r.folder_of(&c("c")).is_some());
    }

    #[test]
    fn grouping_keeps_the_place_of_the_target() {
        let mut r = rail(&["a", "b", "c", "d"]);
        // Dragging an earlier one onto a later one: the folder sits where the target was.
        assert!(let_go(
            &mut r,
            &RailItem::Community(c("a")),
            on(RailItem::Community(c("c")))
        ));
        assert_eq!(show(&r), "b [c a] d");
    }

    #[test]
    fn dropping_on_a_folder_or_a_member_adds_to_it() {
        let mut r = rail(&["a", "b", "c", "d"]);
        let f = r.group(&c("a"), &c("b")).unwrap();
        assert!(let_go(
            &mut r,
            &RailItem::Community(c("c")),
            on(RailItem::Folder(f.clone()))
        ));
        assert_eq!(show(&r), "[a b c] d");
        assert!(let_go(
            &mut r,
            &RailItem::Community(c("d")),
            on(RailItem::Community(c("b")))
        ));
        assert_eq!(show(&r), "[a d b c]");
        // The last community leaving a folder removes it (a member dropped between icons leaves).
        let mut r = rail(&["a", "b", "c"]);
        let f = r.new_folder(&c("a")).unwrap();
        assert_eq!(show(&r), "[a] b c");
        assert!(let_go(
            &mut r,
            &RailItem::Community(c("a")),
            Target::Item(named("c"), 0.1)
        ));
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
        assert!(let_go(
            &mut r,
            &RailItem::Folder(f.clone()),
            on(RailItem::Community(c("d")))
        ));
        assert_eq!(show(&r), "c [a b] d");
        // A member of a folder is not a place in the rail.
        r.group(&c("c"), &c("d")).unwrap();
        assert_eq!(show(&r), "[c d] [a b]");
        assert!(!let_go(
            &mut r,
            &RailItem::Folder(f),
            on(RailItem::Community(c("d")))
        ));
    }

    #[test]
    fn dragging_a_member_onto_the_rail_takes_it_out_before_the_target() {
        let mut r = rail(&["a", "b", "c", "d"]);
        r.group(&c("b"), &c("c")).unwrap();
        assert_eq!(show(&r), "a [b c] d");
        assert!(let_go(
            &mut r,
            &RailItem::Community(c("c")),
            Target::Item(named("a"), 0.1)
        ));
        assert_eq!(show(&r), "c a [b] d");
        assert!(let_go(
            &mut r,
            &RailItem::Community(c("b")),
            Target::Item(named("d"), 0.1)
        ));
        assert_eq!(show(&r), "c a b d", "the emptied folder is gone");
        // Dropped on a folder in the rail: it moves into that folder.
        let mut r = rail(&["a", "b", "c", "d"]);
        let f = r.group(&c("c"), &c("d")).unwrap();
        r.group(&c("a"), &c("b")).unwrap();
        assert_eq!(show(&r), "[a b] [c d]");
        assert!(let_go(
            &mut r,
            &RailItem::Community(c("b")),
            on(RailItem::Folder(f))
        ));
        assert_eq!(show(&r), "[a] [c d b]");
    }

    #[test]
    fn dragging_a_member_to_empty_rail_space_puts_it_last() {
        let mut r = rail(&["a", "b", "c"]);
        r.group(&c("a"), &c("b")).unwrap();
        assert!(let_go(&mut r, &RailItem::Community(c("a")), Target::End));
        assert_eq!(show(&r), "[b] c a");
        assert!(let_go(&mut r, &RailItem::Community(c("b")), Target::End));
        assert_eq!(show(&r), "c a b");
        // Already last, and not in a folder: nothing to do.
        assert!(!let_go(&mut r, &RailItem::Community(c("b")), Target::End));
        assert!(!let_go(
            &mut r,
            &RailItem::Community(c("nope")),
            Target::End
        ));
    }

    #[test]
    fn dragging_a_member_between_folders() {
        let mut r = rail(&["a", "b", "c", "d"]);
        let f1 = r.group(&c("a"), &c("b")).unwrap();
        let f2 = r.group(&c("c"), &c("d")).unwrap();
        assert_eq!(show(&r), "[a b] [c d]");
        assert!(let_go(
            &mut r,
            &RailItem::Community(c("a")),
            on(RailItem::Folder(f2.clone()))
        ));
        assert_eq!(show(&r), "[b] [c d a]");
        assert!(let_go(
            &mut r,
            &RailItem::Community(c("d")),
            on(RailItem::Community(c("b")))
        ));
        assert_eq!(show(&r), "[d b] [c a]");
        assert!(r.folder(&f1).is_some());
    }

    #[test]
    fn dropping_a_member_on_its_own_folder_or_place_changes_nothing() {
        let mut r = rail(&["a", "b", "c"]);
        let f = r.group(&c("a"), &c("b")).unwrap();
        assert!(!let_go(
            &mut r,
            &RailItem::Community(c("b")),
            on(RailItem::Folder(f))
        ));
        assert!(!let_go(
            &mut r,
            &RailItem::Community(c("b")),
            on(RailItem::Community(c("b")))
        ));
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
