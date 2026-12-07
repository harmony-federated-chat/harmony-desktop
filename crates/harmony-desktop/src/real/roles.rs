// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Roles on the real backend (harmony-chat §2.3, §5.5): the roles with the user's place among
//! them, and the changes. The host enforces the hierarchy; its refusals reach the user as they
//! are.

use harmony_client::chat::{self as sdk, NewRole};
use serde_json::json;

use super::live::Live;
use super::{fail, sdk as call};
use crate::backend::{
    ADMINISTRATOR, CommunityId, Result, RoleId, RoleInfo, RolePatch, RoleSet, UserId,
};
use crate::chanperms::ChannelPerms;

fn color_bits([r, g, b]: [u8; 3]) -> u32 {
    u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)
}

pub fn info(r: &sdk::Role) -> RoleInfo {
    let [_, cr, cg, cb] = r.color.unwrap_or(0).to_be_bytes();
    RoleInfo {
        id: RoleId::new(&r.id),
        name: r.name.clone(),
        color: r.color.filter(|c| *c != 0).map(|_| [cr, cg, cb]),
        position: r.position,
        permissions: r.permissions.parse().unwrap_or(0),
        hoist: r.hoist,
        mentionable: r.mentionable,
    }
}

/// The roles, highest first, and where `me` (a member of `owner`'s community) stands.
pub fn role_set(community: &str, owner: &str, me: &sdk::Member, roles: &[sdk::Role]) -> RoleSet {
    let mut list: Vec<RoleInfo> = roles.iter().map(info).collect();
    list.sort_by_key(|r| std::cmp::Reverse(r.position));
    let is_owner = me.fid == owner;
    let mine = list
        .iter()
        .filter(|r| r.id.0 == community || me.roles.contains(&r.id.0));
    let bits = mine.clone().fold(0, |a, r| a | r.permissions);
    RoleSet {
        community: CommunityId::new(community),
        owner: is_owner,
        position: if is_owner {
            i32::MAX
        } else {
            mine.map(|r| r.position).max().unwrap_or(0)
        },
        permissions: if is_owner || bits & ADMINISTRATOR != 0 {
            u64::MAX
        } else {
            bits
        },
        roles: list,
    }
}

impl Live {
    pub async fn roles(&self, community: &str) -> Result<RoleSet> {
        let view = call(self.client.get_community(community).await)?;
        self.remember_view(view.clone());
        let Some(me) = &view.me else {
            return fail("You are not a member of this community.");
        };
        let roles = call(self.client.list_roles(community).await)?;
        Ok(role_set(community, &view.community.owner, me, &roles))
    }

    pub async fn create_role(&self, community: &str, name: &str) -> Result<RoleId> {
        let role = call(
            self.client
                .create_role(
                    community,
                    &NewRole {
                        name: name.to_owned(),
                        ..NewRole::default()
                    },
                )
                .await,
        )?;
        Ok(RoleId::new(role.id))
    }

    pub async fn save_role(&self, community: &str, role: &str, patch: &RolePatch) -> Result<()> {
        let mut body = json!({
            "permissions": patch.permissions.to_string(),
            "color": patch.color.map(color_bits),
            "hoist": patch.hoist,
            "mentionable": patch.mentionable,
        });
        // The host refuses any name for @everyone.
        if role != community {
            body["name"] = json!(patch.name);
        }
        call(self.client.update_role(role, &body).await).map(drop)
    }

    pub async fn move_roles(&self, community: &str, positions: &[(RoleId, i32)]) -> Result<()> {
        let list: Vec<(String, i32)> = positions.iter().map(|(r, p)| (r.0.clone(), *p)).collect();
        call(self.client.reposition_roles(community, &list).await).map(drop)
    }

    pub async fn set_member_roles(
        &self,
        community: &str,
        user: &UserId,
        roles: &[RoleId],
    ) -> Result<()> {
        let ids: Vec<String> = roles.iter().map(|r| r.0.clone()).collect();
        call(
            self.client
                .update_member(community, &user.0, None, Some(&ids))
                .await,
        )
        .map(drop)
    }

    /// The overwrites of a channel or category, with its category's.
    pub async fn channel_perms(&self, community: &str, id: &str) -> Result<ChannelPerms> {
        let view = call(self.client.get_community(community).await)?;
        self.remember_view(view.clone());
        let Some(ch) = view.channels.iter().find(|c| c.id == id) else {
            return fail("The channel is gone.");
        };
        let parent = ch.parent_id.as_deref().and_then(|p| {
            view.channels
                .iter()
                .find(|c| c.id == p && c.kind == "category")
        });
        Ok(ChannelPerms {
            overwrites: super::map::overwrites(&ch.overwrites),
            inherit: ch.inherit_overwrites,
            has_parent: parent.is_some(),
            parent_name: parent.and_then(|p| p.name.clone()).unwrap_or_default(),
            parent: parent.map_or_else(Vec::new, |p| super::map::overwrites(&p.overwrites)),
        })
    }
}
