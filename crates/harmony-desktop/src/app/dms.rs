// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Direct messages: requests, personal invite links and who may write to you.

use iced::Task;

use super::*;

impl App {
    // The arms are as they were before the split; with the `_ => {}` fallthrough clippy would
    // like the inner `if` as a guard.
    #[allow(clippy::collapsible_match)]
    pub(super) fn update_dms(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::DmInvitesLoaded(result) => {
                if let Some(Dialog::DmInvites(links, error)) = &mut self.dialog {
                    match result {
                        Ok(list) => {
                            *links = Some(list);
                            *error = None;
                        }
                        Err(e) => {
                            links.get_or_insert_with(Vec::new);
                            *error = Some(e.0);
                        }
                    }
                }
            }
            Msg::RequestsLoaded(result) => {
                if let Ok(list) = result {
                    self.dm_requests = list;
                }
            }
            Msg::RequestAccept(id) => {
                return self.call(
                    move |b| Box::pin(async move { b.accept_dm_request(id).await }),
                    Msg::DmOpened,
                );
            }
            Msg::RequestIgnore(id, ignored) => {
                return self.call(
                    move |b| Box::pin(async move { b.ignore_dm_request(id, ignored).await }),
                    Msg::RequestDone,
                );
            }
            Msg::RequestBlock(id, report) => {
                return self.call(
                    move |b| Box::pin(async move { b.block_dm_request(id, report).await }),
                    Msg::RequestBlocked,
                );
            }
            Msg::RequestBlocked(result) => {
                // Also after a failure: the report may be what failed.
                if let Some(chat) = &mut self.chat {
                    chat.blocks_changed();
                }
                let blocks = self.load_blocks();
                return Task::batch([blocks, self.update(Msg::RequestDone(result))]);
            }
            Msg::RequestDone(result) => {
                if let Err(e) = result {
                    self.toast(e.0);
                }
                return self.call(
                    |b| Box::pin(async move { b.list_dm_requests().await }),
                    Msg::RequestsLoaded,
                );
            }
            Msg::PrivacyLoaded(result) => {
                if let Some(Dialog::DmPrivacy(p, error)) = &mut self.dialog {
                    match result {
                        Ok(v) => {
                            *p = Some(v);
                            *error = None;
                        }
                        Err(e) => {
                            p.get_or_insert_with(Default::default);
                            *error = Some(e.0);
                        }
                    }
                }
            }
            Msg::SetDmFrom(value) => {
                return self.call(
                    move |b| Box::pin(async move { b.set_dm_from(value).await }),
                    Msg::PrivacyLoaded,
                );
            }
            Msg::SetCommunityDms(id, allow) => {
                return self.call(
                    move |b| Box::pin(async move { b.set_community_dms(id, allow).await }),
                    Msg::PrivacyLoaded,
                );
            }
            Msg::DmInviteNew => {
                return self.call(
                    |b| {
                        Box::pin(async move {
                            b.create_dm_invite().await?;
                            b.list_dm_invites().await
                        })
                    },
                    Msg::DmInvitesLoaded,
                );
            }
            Msg::DmInviteRevoke(code) => {
                return self.call(
                    move |b| {
                        Box::pin(async move {
                            b.revoke_dm_invite(code).await?;
                            b.list_dm_invites().await
                        })
                    },
                    Msg::DmInvitesLoaded,
                );
            }
            _ => {}
        }
        Task::none()
    }
}
