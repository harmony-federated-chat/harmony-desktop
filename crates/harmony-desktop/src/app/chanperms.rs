// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The Permissions dialog of a channel or category: opening it and its messages. The editing
//! itself is in [`crate::chanperms`], the widgets in [`crate::view_chanperms`].

use iced::Task;

use super::*;
use crate::chanperms::{ChanPermsMsg as C, Editor, Kind, Pick, Rights};
use crate::state::Effect;

impl App {
    /// Opens the dialog; the roles and members come from the community, the overwrites from the
    /// host.
    pub(super) fn open_chan_perms(
        &mut self,
        community: CommunityId,
        id: String,
        name: String,
        category: bool,
    ) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        let Some(d) = chat.detail(&community) else {
            return Task::none();
        };
        let roles = d
            .roles
            .iter()
            .filter(|r| r.id.0 != community.0)
            .map(|r| (r.id.0.clone(), r.name.clone()))
            .collect();
        let members = d
            .members
            .iter()
            .map(|m| (m.user.0.clone(), chat.user_name(&m.user)))
            .collect();
        let editor = Editor::new(
            community.clone(),
            id.clone(),
            name,
            category,
            roles,
            members,
        );
        self.dialog = Some(Dialog::ChannelPerms(Box::new(editor)));
        let g = community.clone();
        Task::batch([
            self.call(
                move |b| Box::pin(async move { b.channel_perms(community, id).await }),
                |r| Msg::ChanPerms(C::Loaded(r)),
            ),
            self.call(
                move |b| Box::pin(async move { b.roles(g).await }),
                |r| Msg::ChanPerms(C::Rights(r)),
            ),
        ])
    }

    pub(super) fn update_chan_perms(&mut self, msg: C) -> Task<Msg> {
        let Some(Dialog::ChannelPerms(e)) = &mut self.dialog else {
            return Task::none();
        };
        match msg {
            C::Loaded(Ok(p)) => e.load(p),
            C::Loaded(Err(err)) => e.error = Some(format!("Could not load the permissions: {err}")),
            // Without the roles nothing is locked, and the host refuses what it must.
            C::Rights(Err(_)) => {}
            C::Rights(Ok(set)) => {
                if let Some(chat) = &self.chat
                    && set.community == e.community
                    && let Some(d) = chat.detail(&e.community)
                {
                    e.rights = Some(Rights {
                        owner: set.owner,
                        me: chat.me.id.0.clone(),
                        owner_id: d.owner.as_ref().map(|o| o.0.clone()).unwrap_or_default(),
                        base: set.permissions,
                        position: set.position,
                        role_positions: (set.roles.iter())
                            .map(|r| (r.id.0.clone(), r.position))
                            .collect(),
                        member_roles: (d.members.iter())
                            .map(|m| {
                                let roles = m.roles.iter().map(|r| r.0.clone()).collect();
                                (m.user.0.clone(), roles)
                            })
                            .collect(),
                    });
                }
            }
            C::Private(on) => e.set_private(on),
            C::RoleView(role, on) => e.set_role_view(&role, on),
            C::RemoveMember(fid) => e.set_member_view(&fid, false),
            C::Synced(on) => e.set_synced(on),
            C::Advanced(on) => e.advanced = on,
            C::Subject(kind, id) => {
                e.subject = Some((kind, id));
                e.picking = None;
            }
            C::SetPerm(bit, to) => {
                if let Some((kind, id)) = e.subject.clone() {
                    e.set_perm(kind, &id, bit, to);
                }
            }
            C::ClearSubject => {
                if let Some((kind, id)) = e.subject.clone() {
                    e.clear(kind, &id);
                }
            }
            C::Picking(p) => {
                e.picking = p;
                e.filter.clear();
            }
            C::Filter(f) => e.filter = f,
            C::Picked(fid) => {
                match e.picking.take() {
                    Some(Pick::Viewer) => e.set_member_view(&fid, true),
                    Some(Pick::Subject) => e.subject = Some((Kind::Member, fid)),
                    None => {}
                }
                e.filter.clear();
            }
            C::Save => return self.save_chan_perms(),
            C::Saved(Ok(())) => {
                let g = e.community.clone();
                self.dialog = None;
                return self.run_effects(vec![Effect::LoadCommunity(g)]);
            }
            C::Saved(Err(err)) => {
                e.busy = false;
                e.error = Some(err.0);
            }
        }
        Task::none()
    }

    fn save_chan_perms(&mut self) -> Task<Msg> {
        let Some(Dialog::ChannelPerms(e)) = &mut self.dialog else {
            return Task::none();
        };
        if e.busy {
            return Task::none();
        }
        let Some(patch) = e.patch() else {
            self.dialog = None;
            return Task::none();
        };
        e.busy = true;
        e.error = None;
        let id = e.id.clone();
        self.call(
            move |b| Box::pin(async move { b.set_channel_perms(id, patch).await }),
            |r| Msg::ChanPerms(C::Saved(r)),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::backend::{Backend, ChannelId, LoginStatus};
    use crate::chanperms::ChannelPerms;
    use crate::mock::MockBackend;

    async fn signed_in() -> (App, CommunityId, ChannelId) {
        let backend = Arc::new(MockBackend::new());
        let (mut app, _) = App::boot(
            backend.clone(),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let user = backend.start_login(None).await.unwrap();
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedIn(user))));
        let list = backend.list_communities().await.unwrap();
        let g = list[0].id.clone();
        let detail = backend.community_detail(g.clone()).await.unwrap();
        let ch = detail.categories[0].channels[0].id.clone();
        app.chat.as_mut().unwrap().set_communities(list);
        app.chat.as_mut().unwrap().set_detail(detail);
        (app, g, ch)
    }

    fn editor(app: &App) -> &Editor {
        match &app.dialog {
            Some(Dialog::ChannelPerms(e)) => e,
            other => panic!("no permissions dialog: {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_dialog_opens_loads_edits_and_closes_on_save() {
        let (mut app, g, ch) = signed_in().await;
        let _ = app.update(Msg::OpenChanPerms(
            g.clone(),
            ch.0.clone(),
            "x".into(),
            false,
        ));
        let e = editor(&app);
        assert!(e.loaded.is_none());
        assert!(!e.roles.is_empty() && e.roles.iter().all(|(id, _)| *id != g.0));
        assert!(!e.members.is_empty());
        let role = e.roles[0].0.clone();

        let _ = app.update(Msg::ChanPerms(C::Loaded(Ok(ChannelPerms::default()))));
        // Nothing changed: saving just closes it.
        let _ = app.update(Msg::ChanPerms(C::Save));
        assert!(app.dialog.is_none());

        let _ = app.update(Msg::OpenChanPerms(g, ch.0, "x".into(), false));
        let _ = app.update(Msg::ChanPerms(C::Loaded(Ok(ChannelPerms::default()))));
        let _ = app.update(Msg::ChanPerms(C::Private(true)));
        let _ = app.update(Msg::ChanPerms(C::RoleView(role, true)));
        assert!(editor(&app).private());
        let _ = app.update(Msg::ChanPerms(C::Save));
        assert!(editor(&app).busy, "saving waits for the host");
        let _ = app.update(Msg::ChanPerms(C::Saved(Err(crate::backend::BackendError(
            "no".into(),
        )))));
        assert!(!editor(&app).busy && editor(&app).error.as_deref() == Some("no"));
        let _ = app.update(Msg::ChanPerms(C::Saved(Ok(()))));
        assert!(app.dialog.is_none());
    }

    #[tokio::test]
    async fn the_dialog_learns_where_the_user_stands() {
        let (mut app, g, ch) = signed_in().await;
        let set = app.backend.roles(g.clone()).await.unwrap();
        let _ = app.update(Msg::OpenChanPerms(g, ch.0, "x".into(), false));
        let _ = app.update(Msg::ChanPerms(C::Rights(Ok(set.clone()))));
        let rights = editor(&app).rights.clone().expect("rights");
        assert_eq!(
            (rights.owner, rights.position, rights.base),
            (set.owner, set.position, set.permissions)
        );
        assert!(!rights.member_roles.is_empty());
    }

    #[tokio::test]
    async fn the_member_picker_lets_someone_in_or_picks_a_subject() {
        let (mut app, g, ch) = signed_in().await;
        let _ = app.update(Msg::OpenChanPerms(g, ch.0, "x".into(), false));
        let _ = app.update(Msg::ChanPerms(C::Loaded(Ok(ChannelPerms::default()))));
        let fid = editor(&app).members[0].0.clone();
        let _ = app.update(Msg::ChanPerms(C::Picking(Some(Pick::Viewer))));
        let _ = app.update(Msg::ChanPerms(C::Picked(fid.clone())));
        assert!(editor(&app).picking.is_none());
        assert_eq!(
            crate::chanperms::member_viewers(editor(&app).effective()),
            [fid.as_str()]
        );
        let _ = app.update(Msg::ChanPerms(C::Picking(Some(Pick::Subject))));
        let _ = app.update(Msg::ChanPerms(C::Picked(fid.clone())));
        assert_eq!(editor(&app).subject, Some((Kind::Member, fid)));
    }
}
