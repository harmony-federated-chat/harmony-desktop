// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The rail arrangement as the provider's space list stores it (spec §5.2): a `folder` space
//! per folder, and a `folder` field on the community spaces inside it. Pure mappings.

use harmony_client::chat as sdk;

use std::collections::HashMap;

use crate::backend::{ChannelId, CommunityId, Folder, FolderId, RailEntry};

/// `#rrggbb` for a colour.
pub fn hex(color: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2])
}

/// The colour of a `#rrggbb` string.
pub fn parse_hex(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#').filter(|d| d.len() == 6)?;
    let n = u32::from_str_radix(digits, 16).ok()?;
    let [_, red, green, blue] = n.to_be_bytes();
    Some([red, green, blue])
}

/// The arrangement a space list describes. Communities that have no space are not in it.
pub fn layout(spaces: &[sdk::Space]) -> Vec<RailEntry> {
    let mut folders: Vec<&sdk::Space> = spaces.iter().filter(|s| s.kind == "folder").collect();
    folders.sort_by(|a, b| (a.position, &a.key).cmp(&(b.position, &b.key)));
    let mut communities: Vec<&sdk::Space> =
        spaces.iter().filter(|s| s.kind == "community").collect();
    communities.sort_by(|a, b| (a.position, &a.key).cmp(&(b.position, &b.key)));
    let known = |f: &str| folders.iter().any(|s| s.id == f);
    // Top level: folders and loose communities, by position.
    let mut top: Vec<(i64, String, RailEntry)> = vec![];
    for f in &folders {
        let inside: Vec<CommunityId> = communities
            .iter()
            .filter(|c| c.folder.as_deref() == Some(f.id.as_str()))
            .map(|c| CommunityId::new(&c.id))
            .collect();
        top.push((
            f.position,
            f.key.clone(),
            RailEntry::Folder(Folder {
                id: FolderId::new(&f.id),
                name: f.name.clone(),
                color: f.color.as_deref().and_then(parse_hex),
                communities: inside,
            }),
        ));
    }
    for c in &communities {
        if c.folder.as_deref().is_none_or(|f| !known(f)) {
            top.push((
                c.position,
                c.key.clone(),
                RailEntry::Community(CommunityId::new(&c.id)),
            ));
        }
    }
    top.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    top.into_iter().map(|(_, _, e)| e).collect()
}

/// The spaces for an arrangement. `host_of` says which host keeps a community.
pub fn spaces(entries: &[RailEntry], host_of: impl Fn(&CommunityId) -> String) -> Vec<sdk::Space> {
    let community = |c: &CommunityId, position: usize, folder: Option<&FolderId>| {
        let host = host_of(c);
        sdk::Space {
            key: format!("{host}/{c}"),
            host,
            kind: "community".to_owned(),
            id: c.0.clone(),
            position: i64::try_from(position).unwrap_or(0),
            name: None,
            color: None,
            folder: folder.map(|f| f.0.clone()),
            pinned: vec![],
        }
    };
    let mut out = vec![];
    for (i, e) in entries.iter().enumerate() {
        match e {
            RailEntry::Community(c) => out.push(community(c, i, None)),
            RailEntry::Folder(f) => {
                out.push(sdk::Space {
                    key: format!("folder/{}", f.id),
                    host: String::new(),
                    kind: "folder".to_owned(),
                    id: f.id.0.clone(),
                    position: i64::try_from(i).unwrap_or(0),
                    name: f.name.clone(),
                    color: f.color.map(hex),
                    folder: None,
                    pinned: vec![],
                });
                for (j, c) in f.communities.iter().enumerate() {
                    out.push(community(c, j, Some(&f.id)));
                }
            }
        }
    }
    out
}

/// The pinned channels of each community (v0.2), as the space list has them.
pub fn pins(spaces: &[sdk::Space]) -> HashMap<CommunityId, Vec<ChannelId>> {
    spaces
        .iter()
        .filter(|s| s.kind == "community" && !s.pinned.is_empty())
        .map(|s| {
            let ids = s.pinned.iter().map(|c| ChannelId::new(c)).collect();
            (CommunityId::new(&s.id), ids)
        })
        .collect()
}

/// Gives the spaces of a new arrangement the pins the current list has: the arrangement does
/// not know them, and `PUT` replaces the whole space.
pub fn keep_pins(wanted: &mut [sdk::Space], current: &[sdk::Space]) {
    for space in wanted.iter_mut().filter(|s| s.kind == "community") {
        if let Some(old) = current.iter().find(|c| c.key == space.key) {
            space.pinned.clone_from(&old.pinned);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: &str) -> CommunityId {
        CommunityId::new(id)
    }

    #[test]
    fn colours_round_trip() {
        assert_eq!(hex([0x5b, 0x8d, 0xef]), "#5b8def");
        assert_eq!(parse_hex("#5b8def"), Some([0x5b, 0x8d, 0xef]));
        assert_eq!(parse_hex("5b8def"), None);
        assert_eq!(parse_hex("#5b8de"), None);
    }

    #[test]
    fn an_arrangement_survives_the_space_list() {
        let entries = vec![
            RailEntry::Community(c("a")),
            RailEntry::Folder(Folder {
                id: FolderId::new("f1"),
                name: Some("Games".into()),
                color: Some([1, 2, 3]),
                communities: vec![c("c"), c("b")],
            }),
            RailEntry::Community(c("d")),
        ];
        let list = spaces(&entries, |_| "example.org".to_owned());
        assert_eq!(list.len(), 5);
        assert_eq!(layout(&list), entries);
        // The order the server returns them in does not matter.
        let mut shuffled = list.clone();
        shuffled.reverse();
        assert_eq!(layout(&shuffled), entries);
    }

    #[test]
    fn dms_and_dangling_folders_are_ignored() {
        let list = vec![
            sdk::Space {
                key: "h/d1".into(),
                host: "h".into(),
                kind: "dm".into(),
                id: "d1".into(),
                ..sdk::Space::default()
            },
            sdk::Space {
                key: "h/a".into(),
                host: "h".into(),
                kind: "community".into(),
                id: "a".into(),
                folder: Some("missing".into()),
                ..sdk::Space::default()
            },
        ];
        assert_eq!(layout(&list), vec![RailEntry::Community(c("a"))]);
    }

    #[test]
    fn pins_come_from_the_community_spaces_and_survive_a_rearrangement() {
        let entries = vec![RailEntry::Community(c("a")), RailEntry::Community(c("b"))];
        let mut current = spaces(&entries, |_| "example.org".to_owned());
        current[0].pinned = vec!["x".into(), "y".into()];
        let found = pins(&current);
        assert_eq!(found.len(), 1);
        assert_eq!(found[&c("a")], [ChannelId::new("x"), ChannelId::new("y")]);
        // The same arrangement in another order: the pins stay with their community.
        let mut wanted = spaces(&[entries[1].clone(), entries[0].clone()], |_| {
            "example.org".to_owned()
        });
        assert!(pins(&wanted).is_empty());
        keep_pins(&mut wanted, &current);
        assert_eq!(pins(&wanted), found);
    }
}
