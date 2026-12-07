// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Navigation: choosing a community, channel or conversation, and loading the first data.

use std::time::Duration;

use iced::Task;
use iced::widget::{operation, scrollable, text_editor};

use crate::backend::{Joined, User, UserId};
use crate::state::{Chat, Effect};

use super::*;

impl App {
    pub(super) fn after_navigation(&mut self, effects: Vec<Effect>) -> Task<Msg> {
        self.backend.focus(
            self.chat
                .as_ref()
                .and_then(|c| c.current_community().cloned()),
        );
        self.reply_to = None;
        self.editing = None;
        self.hovered = None;
        self.attachments.clear();
        self.composer = text_editor::Content::new();
        self.mention = None;
        Task::batch([
            self.run_effects(effects),
            self.fetch_previews(),
            operation::snap_to(TIMELINE, scrollable::RelativeOffset::START),
        ])
    }

    pub(super) fn start_main(&mut self, me: User) -> Task<Msg> {
        self.chat = Some(Chat::new(me));
        self.screen = Screen::Main;
        self.approval = crate::approval::ApprovalUi::default();
        let approval = self.load_approval();
        let lists = self.call(
            |b| {
                Box::pin(async move {
                    let communities = b.list_communities().await?;
                    let details = iced::futures::future::join_all(
                        communities.iter().map(|c| b.community_detail(c.id.clone())),
                    )
                    .await
                    .into_iter()
                    .collect::<Res<Vec<_>>>()?;
                    let dms = b.list_dms().await?;
                    // The arrangement is a nicety: the rail works without it.
                    let rail = b.load_rail().await.unwrap_or_default();
                    Ok(Initial {
                        communities,
                        details,
                        dms,
                        rail,
                    })
                })
            },
            Msg::Initial,
        );
        let requests = self.call(
            |b| Box::pin(async move { b.list_dm_requests().await }),
            Msg::RequestsLoaded,
        );
        Task::batch([lists, approval, requests])
    }

    pub(super) fn update_navigation(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::InviteJoined(Ok(joined)) => match joined {
                Joined::Community(c) => {
                    let id = c.id;
                    return self.call(
                        move |b| Box::pin(async move { b.community_detail(id).await }),
                        |r| Msg::DetailLoaded(r, true),
                    );
                }
                Joined::Dm(dm) => return self.update(Msg::DmOpened(Ok(dm))),
            },
            Msg::Initial(Ok(init)) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                chat.set_communities(init.communities);
                for d in init.details {
                    chat.set_detail(d);
                }
                chat.set_dms(init.dms);
                chat.set_rail_layout(init.rail);
                let shot = self.profile_shot.is_some().then(|| {
                    Task::perform(tokio::time::sleep(Duration::from_secs(2)), |()| {
                        Msg::Shot(0)
                    })
                });
                let first = chat.communities.first().map(|c| c.id.clone());
                let fx = first.map_or_else(Vec::new, |id| chat.select_community(&id));
                let navigation = self.after_navigation(fx);
                // Test hooks for screenshots of the mock: `HARMONY_MOCK_OPEN=requests`, `mention`,
                // `create-community`, `security` or `settings`.
                let mut hook = Task::none();
                match std::env::var("HARMONY_MOCK_OPEN").as_deref() {
                    Ok("requests") => self.dialog = Some(Dialog::DmRequests),
                    Ok("create-community") => {
                        hook = self.update(Msg::OpenDialog(Dialog::Create(Form::default())));
                    }
                    Ok("security") => {
                        // The mock has a key backup once a recovery code was made.
                        hook = self
                            .call(
                                |b| Box::pin(async move { b.create_recovery_code().await }),
                                |_| Msg::OpenSettings,
                            )
                            .chain(Task::done(Msg::SettingsTab(SettingsTab::Security)));
                    }
                    Ok("bio") => {
                        hook = Task::done(Msg::BioLoaded(Ok(crate::backend::MyProfile {
                            bio: Some("Line one\n\n**bold** and *italic*".into()),
                            ..Default::default()
                        })));
                    }
                    Ok("profile") => hook = self.update(Msg::OpenProfile(UserId::new("u-ada"))),
                    Ok("me") => {
                        let me = self.chat.as_ref().map(|c| c.me.id.clone());
                        if let Some(me) = me {
                            hook = self.update(Msg::OpenProfile(me));
                        }
                    }
                    Ok("toast") => self.toast_as(
                        crate::theme::ToastKind::Warning,
                        "Slow mode: you can send again in 12 s.",
                    ),
                    Ok("mention") => {
                        self.composer = text_editor::Content::with_text("@");
                        self.composer
                            .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                        self.refresh_mention();
                    }
                    Ok(
                        name @ ("emoji" | "stickers" | "react" | "pins" | "expressions" | "jump"),
                    ) => {
                        if let Some(t) = self.open_expression_demo(name) {
                            hook = t;
                        }
                    }
                    Ok("settings") => {
                        self.settings = Some(Settings {
                            tab: SettingsTab::Account,
                            sessions: None,
                            security: None,
                        });
                    }
                    Ok("appearance") => {
                        self.settings = Some(Settings {
                            tab: SettingsTab::Appearance,
                            sessions: None,
                            security: None,
                        });
                    }
                    _ => {}
                }
                // The invite that was pasted before signing in is joined once the lists are in.
                if let Some(code) = self.pending_join.take() {
                    let join = self.call(
                        move |b| Box::pin(async move { b.join_invite(code).await }),
                        Msg::InviteJoined,
                    );
                    return Task::batch([navigation, join, hook]);
                }
                return Task::batch([navigation, hook].into_iter().chain(shot));
            }
            Msg::Initial(Err(e)) => self.toast(format!("Could not load your communities: {e}")),

            Msg::GoHome => {
                if let Some(chat) = &mut self.chat {
                    chat.go_home();
                    // Open the most recent conversation, like a chat list would.
                    let fx = chat
                        .dms
                        .first()
                        .map(|d| d.id.clone())
                        .map_or_else(Vec::new, |id| chat.select_dm(&id));
                    return self.after_navigation(fx);
                }
            }
            Msg::SelectCommunity(id) => {
                if let Some(chat) = &mut self.chat {
                    let fx = chat.select_community(&id);
                    return self.after_navigation(fx);
                }
            }
            Msg::SelectChannel(g, c) => {
                if let Some(chat) = &mut self.chat {
                    let fx = chat.select_channel(&g, &c);
                    return self.after_navigation(fx);
                }
            }
            Msg::SelectDm(c) => {
                if let Some(chat) = &mut self.chat {
                    let fx = chat.select_dm(&c);
                    return self.after_navigation(fx);
                }
            }
            Msg::ToggleCategory(id) => {
                if let Some(chat) = &mut self.chat {
                    chat.toggle_category(&id);
                }
            }
            Msg::ToggleMembers => self.show_members = !self.show_members,
            Msg::DetailLoaded(Ok(detail), select) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let id = detail.community.id.clone();
                chat.add_community(detail.community.clone());
                chat.set_detail(detail);
                if select {
                    let fx = chat.select_community(&id);
                    return self.after_navigation(fx);
                }
            }
            Msg::DetailLoaded(Err(e), _) => self.toast(format!("Could not load community: {e}")),
            Msg::DmsLoaded(Ok(dms)) => {
                if let Some(chat) = &mut self.chat {
                    chat.set_dms(dms);
                }
            }
            Msg::DmsLoaded(Err(e)) => self.toast(format!("Could not load conversations: {e}")),
            Msg::Jump(target) => {
                self.dialog = None;
                if let Some(chat) = &mut self.chat {
                    let fx = chat.navigate(&target);
                    return self.after_navigation(fx);
                }
            }
            Msg::OpenDm(user) => {
                if self.chat.as_ref().is_some_and(|c| c.me.id == user) {
                    return Task::none();
                }
                return self.update(Msg::AskPersona(PersonaFor::OpenDm(vec![user])));
            }
            Msg::DmOpened(Ok(dm)) => {
                if let Some(chat) = &mut self.chat {
                    let id = dm.id.clone();
                    chat.add_dm(dm);
                    let fx = chat.select_dm(&id);
                    return self.after_navigation(fx);
                }
            }
            Msg::DmOpened(Err(e)) | Msg::InviteJoined(Err(e)) => self.toast(e.0),
            _ => {}
        }
        Task::none()
    }
}
