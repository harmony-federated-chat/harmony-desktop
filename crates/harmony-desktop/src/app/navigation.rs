// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Navigation: choosing a community, channel or conversation, and loading the first data.

use std::time::Duration;

use iced::Task;
use iced::widget::{operation, scrollable, text_editor};

use crate::backend::{
    Category, CategoryId, Channel, CommunityDetail, Joined, NO_CATEGORY, User, UserId,
};
use crate::chanlayout::{
    ChanDrag, DragItem, DropAt, Half, MenuTarget, Release, Step, drop_at, drop_category,
    drop_channel, drop_voice, layout, move_category, move_channel, move_channel_to,
};
use crate::state::{Chat, Effect};
use crate::voice::VoiceMsg;

use super::*;
use crate::refresh::Part;

impl App {
    pub(crate) fn after_navigation(&mut self, effects: Vec<Effect>) -> Task<Msg> {
        self.backend.focus(
            self.chat
                .as_ref()
                .and_then(|c| c.current_community().cloned()),
        );
        self.reply_to = None;
        self.editing = None;
        self.hovered = None;
        self.message_menu = None;
        for dropped in std::mem::take(&mut self.attachments) {
            self.backend.forget_upload(&dropped);
        }
        self.composer = text_editor::Content::new();
        self.uploading = 0;
        self.mention = None;
        self.conv_menu = None;
        self.take_from_beside();
        let personas = match self.chat.as_ref().map(|c| &c.nav) {
            Some(crate::state::Nav::Dm(_)) => self.call(
                |b| Box::pin(async move { b.personas().await }),
                Msg::MyPersonas,
            ),
            _ => Task::none(),
        };
        Task::batch([
            personas,
            self.run_effects(effects),
            self.fetch_previews(),
            operation::snap_to(TIMELINE, scrollable::RelativeOffset::START),
        ])
    }

    pub(super) fn start_main(&mut self, me: User) -> Task<Msg> {
        self.sign_ins += 1;
        self.reset_session();
        let mut chat = Chat::new(me);
        if let Some(chosen) = self.backend.chosen_presence() {
            chat.choice = chosen;
        }
        self.chat = Some(chat);
        self.retries = crate::refresh::Retries::default();
        self.pins_loaded = false;
        self.screen = Screen::Main;
        self.approval = crate::approval::ApprovalUi::default();
        self.devices = crate::devices::DevicesUi::default();
        self.passkey = crate::passkey_gate::PasskeyGate::default();
        // Also what is still pending: signing out warns of it.
        let backup = Task::batch([self.load_backup_info(), self.load_pending_sign_outs()]);
        let approval = self.load_approval();
        let own = self.load_own();
        let lists = self.call(
            |b| {
                Box::pin(async move {
                    // Without the whole list, what was read still shows.
                    let (communities, unlisted) = match b.list_communities().await {
                        Ok(list) => (list, None),
                        Err(e) => (b.communities_read(), Some(e)),
                    };
                    // One that cannot be loaded does not hold up the rest: its server may
                    // not answer.
                    let details = iced::futures::future::join_all(
                        communities.iter().map(|c| b.community_detail(c.id.clone())),
                    )
                    .await
                    .into_iter()
                    .filter_map(Result::ok)
                    .collect();
                    let dms = b.list_dms().await?;
                    // The arrangement is a nicety: the rail works without it.
                    let rail = b.load_rail().await.ok();
                    let pins = b.load_pinned_channels().await.ok();
                    Ok(Initial {
                        communities,
                        unlisted,
                        details,
                        dms,
                        rail,
                        pins,
                        down: b.unavailable_hosts(),
                    })
                })
            },
            Msg::Initial,
        );
        let requests = self.call(
            |b| Box::pin(async move { b.list_dm_requests().await }),
            Msg::RequestsLoaded,
        );
        let status = self.call(
            |b| Box::pin(async move { b.load_status().await }),
            |r| Msg::Status(crate::status::StatusMsg::Loaded(r)),
        );
        Task::batch([
            lists,
            approval,
            own,
            backup,
            requests,
            status,
            self.load_notifications(),
            self.load_blocks(),
        ])
    }

    /// Changes the pins of a community with `edit`, shows the result right away and sends it
    /// to the home server.
    fn edit_pins(
        &mut self,
        g: &CommunityId,
        edit: impl FnOnce(&mut Chat, &CommunityId) -> Option<Vec<ChannelId>>,
    ) -> Task<Msg> {
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        chat.channel_menu = None;
        // Saving writes the whole list of the community: what was not loaded would be lost.
        if !self.pins_loaded {
            self.toast("Your pinned channels are not loaded yet, so this change was not saved. Try again in a moment.");
            return self.call(
                |b| Box::pin(async move { b.load_pinned_channels().await }),
                Msg::PinnedChannelsLoaded,
            );
        }
        let Some(pins) = edit(chat, g) else {
            return Task::none();
        };
        let g = g.clone();
        self.call(
            move |b| Box::pin(async move { b.save_pinned_channels(g, pins).await }),
            Msg::PinnedChannelsSaved,
        )
    }

    /// Shows a new channel order right away and sends it to the host.
    fn save_channel_layout(
        &mut self,
        g: CommunityId,
        cats: Vec<crate::backend::Category>,
    ) -> Task<Msg> {
        let items = layout(&cats);
        if let Some(chat) = &mut self.chat {
            chat.set_categories(&g, cats);
        }
        let g2 = g.clone();
        self.call(
            move |b| Box::pin(async move { b.set_channel_layout(g, items).await }),
            move |r| Msg::ChannelOpDone(g2.clone(), r),
        )
    }

    /// As `save_channel_layout`, for the voice list: saved apart from the text channels.
    fn save_voice_order(
        &mut self,
        g: CommunityId,
        voice: Vec<crate::backend::Channel>,
    ) -> Task<Msg> {
        let ids = voice.iter().map(|c| c.id.clone()).collect();
        let mut old = Vec::new();
        if let Some(chat) = &mut self.chat {
            old = chat.detail(&g).map_or_else(Vec::new, |d| d.voice.clone());
            chat.set_voice(&g, voice);
        }
        let g2 = g.clone();
        self.call(
            move |b| Box::pin(async move { b.set_voice_order(g, ids).await }),
            move |r| Msg::VoiceOrderDone(g2.clone(), old.clone(), r),
        )
    }

    pub(super) fn update_navigation(&mut self, msg: Msg) -> Task<Msg> {
        // Opening any other conversation shows its chat; the call goes on with the floating
        // preview. Only the voice channel (or the preview, "Open") brings the call view back.
        // Back from the view only closes it: the chat behind it is the place to go back to.
        match msg {
            Msg::NavBack if self.voice.view => {
                self.voice.view = false;
                return Task::none();
            }
            Msg::GoHome
            | Msg::SelectCommunity(..)
            | Msg::SelectChannel(..)
            | Msg::SelectDm(..)
            | Msg::Jump(..)
            | Msg::OpenDm(..)
            | Msg::NavBack
            | Msg::NavForward => self.voice.view = false,
            _ => {}
        }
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
                chat.set_down(init.down);
                chat.set_communities(init.communities);
                for d in init.details {
                    chat.set_detail(d);
                }
                chat.set_dms(init.dms);
                self.close_blocked_lanes();
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                self.rail_fresh = init.rail.is_some();
                if init.rail.is_none() {
                    self.retries.failed(Part::Rail, crate::backend::now_ms());
                }
                for c in &chat.communities {
                    if chat.detail(&c.id).is_none() && chat.unavailable(&c.id).is_none() {
                        self.retries
                            .failed(Part::Community(c.id.clone()), crate::backend::now_ms());
                    }
                }
                if let Some(rail) = init.rail {
                    chat.set_rail_layout(rail);
                }
                let unlisted = init.unlisted;
                self.pins_loaded = init.pins.is_some();
                if init.pins.is_none() {
                    self.retries.failed(Part::Pins, crate::backend::now_ms());
                }
                chat.set_pinned_channels(init.pins.unwrap_or_default());
                let shot = self.profile_shot.is_some().then(|| {
                    Task::perform(tokio::time::sleep(Duration::from_secs(2)), |()| {
                        Msg::Shot(0)
                    })
                });
                let first = chat.communities.first().map(|c| c.id.clone());
                let fx = first.map_or_else(Vec::new, |id| chat.select_community(&id));
                let navigation = self.after_navigation(fx);
                if let Some(e) = unlisted {
                    self.load_failed(
                        Part::Communities,
                        Some(format!("Could not load all your communities: {e}")),
                    );
                }
                // Test hooks for screenshots of the mock: `HARMONY_MOCK_OPEN=requests`, `mention`, `thread`, `forum`, `lane-add`, `chat-lanes`,
                // `create-community`, `security`, `settings`, `channel-menu`, `category-menu`, `community-menu`, `status`,
                // `first-screen`, `write` or `move-3`.
                let mut hook = Task::none();
                match std::env::var("HARMONY_MOCK_OPEN").as_deref() {
                    Ok("requests") => self.dialog = Some(Dialog::DmRequests),
                    // The picture viewer: `image-viewer` fitted, `image-zoomed` at real size.
                    Ok(v @ ("image-viewer" | "image-zoomed")) => {
                        let a = crate::backend::Attachment {
                            id: "large".to_owned(),
                            name: "large-board.png".to_owned(),
                            size: 400_000,
                            mime: "image/png".to_owned(),
                        };
                        hook = self.update(Msg::ViewImage(a));
                        if v == "image-zoomed" {
                            let at = iced::Point::new(120.0, 80.0);
                            hook = Task::batch([
                                hook,
                                Task::perform(
                                    tokio::time::sleep(Duration::from_secs(4)),
                                    move |()| Msg::Viewer(crate::zoom::ViewerMsg::Toggle(at)),
                                ),
                            ]);
                        }
                    }
                    // A drag in the rail: `rail-drag-between`, `-top`, `-folder` or `-inside`.
                    Ok(h) if h.starts_with("rail-drag-") => self.rail_mock_drag(h),
                    // An account without conversations and communities.
                    Ok("first-screen") => {
                        self.dm_requests.clear();
                        if let Some(chat) = &mut self.chat {
                            chat.set_communities(vec![]);
                            chat.set_dms(vec![]);
                            let _ = chat.navigate(&Nav::Home);
                        }
                    }
                    // What is left after starting a move, with the link to the new server.
                    Ok("move-3") => {
                        self.account.mv = crate::account::MoveState {
                            step: 3,
                            input: "mira@new.example".into(),
                            link: Some("https://chat.new.example/settings".into()),
                            ..Default::default()
                        };
                        self.dialog = Some(Dialog::MoveAccount(false));
                    }
                    // A finished move, with what came along.
                    Ok("move-done") => {
                        self.account.mv = crate::account::MoveState {
                            finish: true,
                            step: 2,
                            input: "mira@old.example".into(),
                            active: true,
                            brought: Some(crate::backend::Brought {
                                moved: 3,
                                failed: vec!["old.example".into()],
                                ..Default::default()
                            }),
                            ..Default::default()
                        };
                        self.dialog = Some(Dialog::MoveAccount(true));
                    }
                    Ok("write") => {
                        let mut form = crate::write::WriteForm::new("zed@harmony.example");
                        form.chosen = vec![UserId::new("u-farid")];
                        form.error = Some("There is no account zed@harmony.example.".into());
                        self.dialog = Some(Dialog::Write(form));
                    }
                    // The session ended with a message not sent.
                    Ok("signed-out") => {
                        hook = Task::done(Msg::Event(crate::backend::Event::SessionEnded(
                            "Your certificate expired and could not be renewed. Sign in again to continue."
                                .into(),
                        )));
                        if let Some(chat) = &mut self.chat {
                            let _ = chat.send("Not sent yet", None, vec![], now_ms());
                        }
                    }
                    // Signed-out and lost devices, and the backup after a loss.
                    Ok(
                        what @ ("devices-ask" | "devices-yours" | "devices-result" | "new-way"
                        | "new-way-code" | "old-backup" | "signed-out-by"
                        | "devices-pending" | "backup-reminder" | "fresh-ask"
                        | "remake-backup" | "sessions-fresh" | "devices-result-old"
                        | "logged-out-key"),
                    ) => hook = self.demo_devices(what),
                    Ok(
                        what @ ("add-choose" | "add-phone" | "add-computer" | "add-code"
                        | "add-compare" | "add-done"),
                    ) => hook = self.demo_add_device(what),
                    // The second community's server does not answer.
                    Ok("unreachable") => {
                        if let Some(chat) = &mut self.chat
                            && let Some(g) = chat.communities.get(1).map(|c| c.id.clone())
                        {
                            let mut list = chat.communities.clone();
                            list[1].host = "other.example".into();
                            chat.set_communities(list);
                            chat.set_down(vec!["other.example".into()]);
                            hook = Task::done(Msg::SelectCommunity(g));
                        }
                    }
                    Ok("notifications") => {
                        hook = self.open_notifications_hook();
                    }
                    Ok("status") => {
                        hook = self.update(Msg::OpenStatus);
                        if let Some(Dialog::Status(f)) = &mut self.dialog {
                            use crate::status::{ActivityKind, Expiry, StatusEmoji};
                            f.emoji = Some(StatusEmoji::Unicode("🎧".into()));
                            f.expiry = Expiry::Hour4;
                            f.kind = Some(ActivityKind::Listening);
                            f.activity_text = "lo-fi beats".into();
                        }
                    }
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
                        hook = Task::done(
                            crate::own_profile::OwnMsg::BioLoaded(
                                self.own.run,
                                Ok(crate::backend::OwnProfile {
                                    address: self
                                        .chat
                                        .as_ref()
                                        .map(|c| c.me.id.0.clone())
                                        .unwrap_or_default(),
                                    fields: crate::backend::ProfileValues {
                                        bio: Some("Line one\n\n**bold** and *italic*".into()),
                                        ..Default::default()
                                    },
                                    ..Default::default()
                                }),
                            )
                            .into(),
                        );
                    }
                    Ok(
                        "profile" | "card-doubt" | "card-invalid" | "card-signed-before"
                        | "card-unchecked",
                    ) => {
                        hook = self.update(Msg::OpenProfile(UserId::new("u-ada")));
                    }
                    // The mock asks about the own profile (`HARMONY_MOCK_OPEN=confirm`).
                    Ok("confirm" | "confirm-cleared") => {
                        hook = self.update(Msg::OpenDialog(Dialog::ConfirmProfile));
                    }
                    Ok("own-settings") => hook = self.update(Msg::OpenSettings),
                    Ok("me") => {
                        let me = self.chat.as_ref().map(|c| c.me.id.clone());
                        if let Some(me) = me {
                            hook = self.update(Msg::OpenProfile(me));
                        }
                    }
                    Ok(name @ ("thread" | "forum")) => {
                        let g = CommunityId::new("g-hq");
                        let forum = name == "forum";
                        let c = ChannelId::new(if forum {
                            crate::mock_threads::FORUM
                        } else {
                            crate::mock_threads::GENERAL
                        });
                        hook = self.update(Msg::SelectChannel(g, c.clone()));
                        if !forum {
                            // The second message shows its reactions and the hover toolbar.
                            self.hovered = Some(crate::backend::MessageId::new("th-1-m2"));
                            hook = Task::batch([
                                hook,
                                self.update_thread(crate::threads::ThreadMsg::Open(
                                    c,
                                    crate::backend::ThreadId::new("th-1"),
                                )),
                            ]);
                            self.thread_ui.attachments = vec![crate::backend::Attachment {
                                id: String::new(),
                                name: "agenda.pdf".into(),
                                size: 48_213,
                                mime: "application/pdf".into(),
                            }];
                        }
                    }
                    // Three lanes at once: the open thread, the pins and the members.
                    Ok("lanes") => {
                        self.lanes.widths.set(crate::lanes::Lane::Pins, Some(420.0));
                        let c = ChannelId::new(crate::mock_threads::GENERAL);
                        hook = self.update(Msg::SelectChannel(CommunityId::new("g-hq"), c.clone()));
                        self.hovered = Some(crate::backend::MessageId::new("th-1-m2"));
                        hook = Task::batch([
                            hook,
                            self.update_thread(crate::threads::ThreadMsg::Open(
                                c.clone(),
                                crate::backend::ThreadId::new("th-1"),
                            )),
                            self.update_expr(crate::expressions::ExprMsg::TogglePins),
                        ]);
                    }
                    // #general with an extra chat for #random and one for a DM beside it.
                    Ok("chat-lanes") => {
                        let g = CommunityId::new("g-hq");
                        let c = ChannelId::new(crate::mock_threads::GENERAL);
                        hook = self.update(Msg::SelectChannel(g.clone(), c));
                        let random = Nav::Channel(g, ChannelId::new("g-hq-random"));
                        let dm = Nav::Dm(ChannelId::new("dm-ada"));
                        hook = Task::batch([hook, self.open_beside(random), self.open_beside(dm)]);
                    }
                    // #general, then a DM with someone new from the profile card's route: it opens beside.
                    Ok("dm-beside") => {
                        let c = ChannelId::new(crate::mock_threads::GENERAL);
                        hook = self.update(Msg::SelectChannel(CommunityId::new("g-hq"), c));
                        hook =
                            Task::batch([hook, self.update(Msg::OpenDm(UserId::new("u-farid")))]);
                    }
                    // Only the open thread, with the "+" menu offering the rest.
                    Ok("lane-add") => {
                        let c = ChannelId::new(crate::mock_threads::GENERAL);
                        hook = self.update(Msg::SelectChannel(CommunityId::new("g-hq"), c.clone()));
                        self.lanes.close(crate::lanes::Lane::Members);
                        self.lane_menu = true;
                        hook = Task::batch([
                            hook,
                            self.update_thread(crate::threads::ThreadMsg::Open(
                                c.clone(),
                                crate::backend::ThreadId::new("th-1"),
                            )),
                        ]);
                    }
                    // The question before deleting a message (with the Shift hint).
                    // A header with more to say than there is room for.
                    Ok("long-header") => {
                        hook = self.update(Msg::SelectChannel(
                            CommunityId::new("g-hq"),
                            ChannelId::new(crate::mock_threads::GENERAL),
                        ));
                    }
                    Ok("long-group") => {
                        let c = ChannelId::new("dm-trip");
                        if let Some(chat) = &mut self.chat {
                            for d in chat.dms.iter_mut().filter(|d| d.id == c) {
                                d.name = Some("Summer trip to the mountains ".repeat(4));
                            }
                        }
                        hook = self.update(Msg::SelectDm(c));
                    }
                    // A "more" menu, once the messages are there.
                    Ok("more-menu") => {
                        hook = Task::perform(tokio::time::sleep(Duration::from_secs(2)), |()| {
                            Msg::DemoMoreMenu
                        });
                    }
                    // The member list unfolded by hand (in a narrow window: over the chat).
                    Ok("by-hand") => self.lanes.open(crate::lanes::Lane::Members),
                    Ok("delete-message") => {
                        hook = self.update(Msg::Delete(MessageId::new("m-1")));
                    }
                    Ok("toast") => self.toast_as(
                        crate::theme::ToastKind::Warning,
                        "Slow mode: you can send again in 12 s.",
                    ),
                    Ok("commands") => {
                        self.composer = text_editor::Content::with_text("/");
                        self.composer
                            .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                        self.refresh_mention();
                    }
                    Ok("webhooks") => {
                        self.demo_moderation = Some(crate::moderation::ModTab::Webhooks);
                    }
                    // `:pa` typed in the main, the thread or a lane's composer: the emoji suggestions.
                    Ok(name @ ("colon-main" | "colon-thread" | "colon-lane")) => {
                        let g = CommunityId::new("g-hq");
                        let c = ChannelId::new(crate::mock_threads::GENERAL);
                        hook = self.update(Msg::SelectChannel(g.clone(), c.clone()));
                        let typed = |draft: &mut text_editor::Content| {
                            draft.perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                                std::sync::Arc::new("nice :pa".to_owned()),
                            )));
                        };
                        match name {
                            "colon-main" => {
                                // (A replaced Content shows in the main box, a pasted one in the others.)
                                self.composer = text_editor::Content::with_text("nice :pa");
                                self.composer.perform(text_editor::Action::Move(
                                    text_editor::Motion::DocumentEnd,
                                ));
                                self.refresh_mention();
                                hook = Task::batch([hook, operation::focus("composer")]);
                            }
                            "colon-thread" => {
                                hook = Task::batch([
                                    hook,
                                    self.update_thread(crate::threads::ThreadMsg::Open(
                                        c,
                                        crate::backend::ThreadId::new("th-1"),
                                    )),
                                ]);
                                typed(&mut self.thread_ui.draft);
                                hook = Task::batch([hook, operation::focus("thread-composer")]);
                                if let Some(chat) = &self.chat {
                                    self.thread_ui.mention = crate::compose_keys::mention_popup(
                                        chat,
                                        &self.thread_ui.draft,
                                    );
                                }
                            }
                            _ => {
                                let random = Nav::Channel(g, ChannelId::new("g-hq-random"));
                                hook = Task::batch([hook, self.open_beside(random.clone())]);
                                if let (Some(chat), Some(id)) =
                                    (&self.chat, self.extras.find(&random))
                                    && let Some(x) = self.extras.get_mut(id)
                                {
                                    typed(&mut x.ui.draft);
                                    hook = Task::batch([
                                        hook,
                                        operation::focus(crate::extras::composer_id(id)),
                                    ]);
                                    x.ui.mention = crate::compose_keys::mention_popup_in(
                                        chat,
                                        &x.nav,
                                        &x.ui.draft,
                                    );
                                }
                            }
                        }
                    }
                    Ok(name @ ("mention" | "channel-link")) => {
                        let sign = if name == "mention" { "@" } else { "see #" };
                        self.composer = text_editor::Content::with_text(sign);
                        self.composer
                            .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                        self.refresh_mention();
                    }
                    Ok(
                        name @ ("emoji" | "stickers" | "react" | "pins" | "expressions" | "jump"
                        | "select"),
                    ) => {
                        if let Some(t) = self.open_expression_demo(name) {
                            hook = t;
                        }
                    }
                    Ok(name @ ("channel-menu" | "category-menu")) => {
                        if let Some(chat) = &mut self.chat
                            && let Some(g) = chat.current_community().cloned()
                            && let Some(d) = chat.detail(&g)
                        {
                            let first = d.categories.iter().find(|c| c.id.0 != NO_CATEGORY);
                            let target = if name == "channel-menu" {
                                first
                                    .and_then(|c| c.channels.get(1).or(c.channels.first()))
                                    .map(|c| MenuTarget::Channel(c.id.clone()))
                            } else {
                                first.map(|c| MenuTarget::Category(c.id.clone()))
                            };
                            chat.channel_menu = target;
                            chat.channel_menu_at = iced::Point::new(150.0, 260.0);
                        }
                    }
                    Ok("community-menu") => {
                        self.community_menu = self
                            .chat
                            .as_ref()
                            .and_then(|c| c.current_community().cloned())
                            .map(|community| crate::communitymenu::Open {
                                community,
                                y: 138.0,
                            });
                    }
                    Ok(name @ ("community-settings" | "moderation")) => {
                        self.demo_moderation = Some(if name == "moderation" {
                            crate::moderation::ModTab::Reports
                        } else {
                            crate::moderation::ModTab::Overview
                        });
                    }
                    Ok("pinned-channels") => {
                        // Two pinned channels, and the menu of the first one.
                        if let Some(chat) = &mut self.chat
                            && let Some(g) = chat.current_community().cloned()
                            && let Some(d) = chat.detail(&g)
                        {
                            let ids: Vec<ChannelId> = d
                                .categories
                                .iter()
                                .flat_map(|c| c.channels.iter().map(|ch| ch.id.clone()))
                                .collect();
                            for id in ids.iter().rev().take(2).rev() {
                                chat.pin_channel(&g, id);
                            }
                            chat.channel_menu = ids
                                .iter()
                                .rev()
                                .nth(1)
                                .map(|id| MenuTarget::Pinned(id.clone()));
                            chat.channel_menu_at = iced::Point::new(150.0, 180.0);
                        }
                    }
                    Ok("recent") => {
                        // The empty search, after a few visits.
                        if let Some(chat) = &mut self.chat {
                            let ids: Vec<_> = chat
                                .communities
                                .iter()
                                .filter_map(|c| chat.detail(&c.id).map(|d| (c.id.clone(), d)))
                                .flat_map(|(g, d)| {
                                    d.categories
                                        .iter()
                                        .flat_map(|k| k.channels.iter().map(|c| c.id.clone()))
                                        .map(move |c| (g.clone(), c))
                                        .collect::<Vec<_>>()
                                })
                                .take(3)
                                .collect();
                            for (g, c) in ids {
                                chat.visit(|chat| chat.select_channel(&g, &c));
                            }
                        }
                        self.dialog = Some(Dialog::Switcher {
                            query: String::new(),
                            selected: 0,
                        });
                    }
                    // Voice: join the Lounge (`voice`), with the camera on (`voice-grid`), or
                    // also sharing the screen (`voice-screen`: the voice view; `-closed`: looking at
                    // a text channel, so the preview floats).
                    Ok(
                        v @ ("voice"
                        | "voice-grid"
                        | "voice-screen"
                        | "voice-screen-closed"
                        | "voice-devices"
                        | "voice-menu"),
                    ) => {
                        // `voice-devices` also opens the device popover, `voice-menu` the member
                        // menu of a person in the room, over the call view.
                        let (v, joined) = (v.to_owned(), ChannelId::new(crate::mock_voice::LOUNGE));
                        let b = Arc::clone(&self.backend);
                        let then = match v.as_str() {
                            "voice-devices" => Some(Msg::Voice(crate::voice::VoiceMsg::Devices)),
                            "voice-menu" => Some(Msg::Voice(crate::voice::VoiceMsg::Menu(Some((
                                ChannelId::new(crate::mock_voice::LOUNGE),
                                crate::backend::UserId::new("u-ada"),
                            ))))),
                            "voice-screen-closed" => Some(Msg::SelectChannel(
                                CommunityId::new("g-hq"),
                                ChannelId::new("g-hq-general"),
                            )),
                            _ => None,
                        };
                        hook = Task::perform(
                            async move {
                                let _ = b.voice_join(joined).await;
                                if v != "voice" {
                                    let _ = b.voice_camera(true).await;
                                }
                                if v.starts_with("voice-screen") {
                                    let _ = b.voice_screen(true, false).await;
                                }
                            },
                            |()| Msg::Voice(crate::voice::VoiceMsg::OpenView),
                        )
                        .chain(then.map_or_else(Task::none, Task::done));
                    }
                    // An incoming call from Ada (the ringing card), or her DM with ended calls in it.
                    Ok(v @ ("call-ring" | "call-record")) => {
                        self.backend.call_hook(v);
                        hook = Task::batch([
                            self.update(Msg::SelectDm(ChannelId::new("dm-ada"))),
                            Task::done(Msg::Event(crate::backend::Event::VoiceChanged)),
                        ]);
                    }
                    Ok("user-menu") => {
                        // The menu on a member below the signed-in user, with mod items.
                        if let Some(chat) = &self.chat
                            && let Some(g) = chat.current_community()
                            && let Some(d) = chat.detail(g)
                            && let Some(m) = d.members.iter().find(|m| m.user != chat.me.id)
                        {
                            let user = m.user.clone();
                            hook = self
                                .update(Msg::UserMenu(crate::usermenu::UserMenuMsg::Open(user)));
                        }
                    }
                    Ok("channel-drag") => {
                        // The first channel dragged to just above the last one, in the last
                        // category.
                        if let Some(chat) = &mut self.chat
                            && let Some(g) = chat.current_community().cloned()
                            && let Some(d) = chat.detail(&g)
                            && let Some(first) =
                                d.categories.iter().find_map(|c| c.channels.first())
                            && let Some(last) =
                                d.categories.iter().rev().find(|c| !c.channels.is_empty())
                            && let Some(target) = last.channels.last()
                        {
                            let mut drag =
                                ChanDrag::press(DragItem::Channel(first.id.clone()), (0.0, 0.0));
                            drag.moved((0.0, 20.0));
                            drag.hover(Some(DropAt::Channel(target.id.clone(), Half::Upper)));
                            chat.chan_drag = Some(drag);
                        }
                    }
                    Ok("community-delete") => {
                        if let Some(chat) = &self.chat
                            && let Some(g) = chat.current_community().cloned()
                            && let Some(d) = chat.detail(&g)
                        {
                            let name = d.community.name.clone();
                            self.dialog = Some(Dialog::DeleteCommunity(
                                g,
                                name.clone(),
                                Form {
                                    a: name,
                                    ..Form::default()
                                },
                            ));
                        }
                    }
                    Ok("channel-perms") => {
                        // A private channel for the lock, and its dialog on top.
                        if let Some(chat) = &self.chat
                            && let Some(g) = chat.current_community().cloned()
                            && let Some(d) = chat.detail(&g)
                            && let Some(cat) = d.categories.iter().find(|c| c.id.0 != NO_CATEGORY)
                            && let Some(ch) = cat.channels.get(1).or(cat.channels.first())
                        {
                            use crate::chanperms::{Kind, Overwrite, Patch};
                            let (id, name) = (ch.id.0.clone(), ch.name.clone());
                            let role = d
                                .roles
                                .iter()
                                .find(|r| r.id.0 != g.0)
                                .map(|r| r.id.0.clone());
                            let mut list = vec![Overwrite {
                                kind: Kind::Role,
                                id: g.0.clone(),
                                allow: 0,
                                deny: 1,
                            }];
                            list.extend(role.map(|id| Overwrite {
                                kind: Kind::Role,
                                id,
                                allow: 1,
                                deny: 0,
                            }));
                            let (g2, id2) = (g.clone(), id.clone());
                            let set = self.call(
                                move |b| {
                                    Box::pin(async move {
                                        let patch = Patch {
                                            overwrites: Some(list),
                                            inherit: Some(false),
                                        };
                                        b.set_channel_perms(id2, patch).await
                                    })
                                },
                                move |r| Msg::ChannelOpDone(g2.clone(), r),
                            );
                            hook = set.chain(self.open_chan_perms(g, id, name, false));
                        }
                    }
                    Ok("admin-user") => {
                        self.settings = Some(Settings {
                            tab: SettingsTab::Admin,
                            sessions: None,
                            security: None,
                        });
                        hook = self.load_admin().chain(Task::done(Msg::Account(
                            crate::account::AccountMsg::Select("u1".into()),
                        )));
                    }
                    Ok(name @ ("admin-servers" | "admin-block" | "admin-detail")) => {
                        self.settings = Some(Settings {
                            tab: SettingsTab::Admin,
                            sessions: None,
                            security: None,
                        });
                        // The entry in the list shows to administrators.
                        let page = Task::batch([
                            self.load_account(),
                            self.update_operator(crate::operator::OperatorMsg::Tab(
                                crate::operator::AdminTab::Servers,
                            )),
                        ]);
                        hook = match name {
                            "admin-block" => {
                                page.chain(Task::done(crate::servers::ServersMsg::Ask(None).into()))
                            }
                            "admin-detail" => page.chain(self.call(
                                |b| {
                                    Box::pin(
                                        async move { b.admin_servers("cdn.spam".into(), 1).await },
                                    )
                                },
                                |r| {
                                    let server = r.ok().and_then(|l| l.servers.into_iter().next());
                                    crate::servers::ServersMsg::Open(server).into()
                                },
                            )),
                            _ => page,
                        };
                    }
                    Ok(
                        name @ ("admin-reports" | "admin-report" | "admin-communities"
                        | "report-server"),
                    ) => {
                        use crate::operator::{AdminTab, OperatorMsg as O};
                        if name == "report-server" {
                            hook =
                                self.update_operator(O::ReportServer("elsewhere.example".into()));
                        } else {
                            self.settings = Some(Settings {
                                tab: SettingsTab::Admin,
                                sessions: None,
                                security: None,
                            });
                            let tab = if name == "admin-communities" {
                                AdminTab::Communities
                            } else {
                                AdminTab::Reports
                            };
                            let page = Task::batch([
                                self.load_account(),
                                self.update_operator(O::Tab(tab)),
                            ]);
                            hook = if name == "admin-report" {
                                let kind = crate::backend::ReportKind::Message;
                                page.chain(Task::done(O::Show(kind, "or-1".into()).into()))
                            } else {
                                page
                            };
                        }
                    }
                    Ok("community-servers") => {
                        self.demo_moderation = Some(crate::moderation::ModTab::Servers);
                    }
                    Ok(
                        name @ ("update" | "update-busy" | "update-progress" | "update-failed"
                        | "update-page"),
                    ) => self.demo_update(name),
                    Ok("update-settings") => {
                        self.demo_update("update-settings");
                        hook = Task::done(Msg::OpenSettings);
                    }
                    Ok("settings") => hook = Task::done(Msg::OpenSettings),
                    Ok("personas") => {
                        hook = Task::done(Msg::OpenSettings)
                            .chain(Task::done(Msg::SettingsTab(SettingsTab::Personas)));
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
                    let fx = chat.visit(|chat| {
                        chat.go_home();
                        // Open the most recent conversation, like a chat list would.
                        let first = chat.listed_dms().next().map(|d| d.id.clone());
                        first.map_or_else(Vec::new, |id| chat.select_dm(&id))
                    });
                    return self.after_navigation(fx);
                }
            }
            Msg::SelectCommunity(id) => {
                if let Some(chat) = &mut self.chat {
                    let fx = chat.visit(|chat| chat.select_community(&id));
                    return self.after_navigation(fx);
                }
            }
            Msg::SelectChannel(g, c) => {
                let nav = Nav::Channel(g.clone(), c.clone());
                if self.ctrl {
                    return self.open_beside(nav);
                }
                if let Some(id) = self.extras.find(&nav) {
                    return self.make_main(id);
                }
                if let Some(chat) = &mut self.chat {
                    let fx = chat.visit(|chat| chat.select_channel(&g, &c));
                    return self.after_navigation(fx);
                }
            }
            Msg::SelectDm(c) => {
                let nav = Nav::Dm(c.clone());
                if self.ctrl {
                    return self.open_beside(nav);
                }
                if let Some(id) = self.extras.find(&nav) {
                    return self.make_main(id);
                }
                if let Some(chat) = &mut self.chat {
                    let fx = chat.visit(|chat| chat.select_dm(&c));
                    return self.after_navigation(fx);
                }
            }
            Msg::OpenChannelLink(channel) => return self.open_channel_link(channel),
            Msg::ToggleCategory(id) => {
                if let Some(chat) = &mut self.chat {
                    chat.toggle_category(&id);
                }
            }
            Msg::ToggleMembers => self.toggle_lane(crate::lanes::Lane::Members),
            Msg::ChannelMenu(target) => {
                if let Some(chat) = &mut self.chat {
                    chat.toggle_channel_menu(target);
                    chat.channel_menu_at = crate::pointer::position();
                }
                // Nothing to offer: no menu (and it does not count as an open one).
                let empty = self
                    .chat
                    .as_ref()
                    .and_then(|c| c.channel_menu.as_ref())
                    .is_some_and(|t| self.channel_menu_entries(t).is_empty());
                if let (true, Some(chat)) = (empty, &mut self.chat) {
                    chat.channel_menu = None;
                }
            }
            Msg::ChannelMenuClose => {
                if let Some(chat) = &mut self.chat {
                    chat.channel_menu = None;
                }
            }
            Msg::ChannelMenuPick(msg) => {
                if let Some(chat) = &mut self.chat {
                    chat.channel_menu = None;
                }
                return self.update(*msg);
            }
            Msg::ChannelMove(g, target, step) => {
                let Some(cats) = self.chat.as_ref().and_then(|c| {
                    let cats = &c.detail(&g)?.categories;
                    match &target {
                        MenuTarget::Channel(id) => move_channel(cats, id, step),
                        MenuTarget::Category(id) => move_category(cats, id, step),
                        MenuTarget::Pinned(_) | MenuTarget::Dm(_) => None,
                    }
                }) else {
                    return Task::none();
                };
                return self.save_channel_layout(g, cats);
            }
            Msg::PinChannel(g, id) => return self.edit_pins(&g, |c, g| c.pin_channel(g, &id)),
            Msg::UnpinChannel(g, id) => return self.edit_pins(&g, |c, g| c.unpin_channel(g, &id)),
            Msg::MovePinned(g, id, step) => {
                return self.edit_pins(&g, |c, g| c.move_pinned(g, &id, step));
            }
            Msg::PinnedChannelsLoaded(Err(_)) => self.load_failed(Part::Pins, None),
            Msg::PinnedChannelsLoaded(Ok(pins)) => {
                self.retries.ok(&Part::Pins);
                self.pins_loaded = true;
                if let Some(chat) = &mut self.chat {
                    chat.set_pinned_channels(pins);
                }
            }
            Msg::PinnedChannelsSaved(Err(e)) => {
                self.toast(format!("Could not save the pinned channels: {e}"));
            }
            Msg::ChannelMoveTo(g, channel, category) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                chat.channel_menu = None;
                let Some(cats) = chat
                    .detail(&g)
                    .and_then(|d| move_channel_to(&d.categories, &channel, &category))
                else {
                    return Task::none();
                };
                return self.save_channel_layout(g, cats);
            }
            Msg::ChanDragPress(item) => {
                if let Some(chat) = &mut self.chat {
                    chat.channel_menu = None;
                    let p = crate::pointer::position();
                    chat.chan_drag = Some(ChanDrag::press(item, (p.x, p.y)));
                }
            }
            Msg::ChanDragHover(row, upper) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let p = crate::pointer::position();
                let Some(drag) = chat.chan_drag.as_mut() else {
                    return Task::none();
                };
                drag.moved((p.x, p.y));
                let item = drag.item.clone();
                let half = if upper { Half::Upper } else { Half::Lower };
                let at = chat
                    .current_community()
                    .and_then(|g| chat.detail(g))
                    .and_then(|d| drop_at(&d.categories, &item, &row, half));
                if let Some(drag) = chat.chan_drag.as_mut() {
                    drag.hover(at);
                }
            }
            Msg::ChanDragRelease(over) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let Some(drag) = chat.chan_drag.take() else {
                    return Task::none();
                };
                let Some(g) = chat.current_community().cloned() else {
                    return Task::none();
                };
                match drag.release(&over) {
                    Release::Click => match over {
                        DragItem::Channel(c) => return self.update_msg(Msg::SelectChannel(g, c)),
                        DragItem::Category(k) => chat.toggle_category(&k),
                        DragItem::Voice(c) => {
                            let inside = self.voice.snap.channel.as_ref() == Some(&c);
                            let msg = if inside {
                                VoiceMsg::OpenView
                            } else {
                                VoiceMsg::Join(c)
                            };
                            return self.update_msg(Msg::Voice(msg));
                        }
                    },
                    Release::Cancel => {}
                    Release::Drop(DragItem::Voice(id), at) => {
                        let voice = chat.detail(&g).and_then(|d| drop_voice(&d.voice, &id, &at));
                        if let Some(voice) = voice {
                            return self.save_voice_order(g, voice);
                        }
                    }
                    Release::Drop(item, at) => {
                        let cats = chat.detail(&g).and_then(|d| match &item {
                            DragItem::Channel(id) => drop_channel(&d.categories, id, &at),
                            DragItem::Category(id) => drop_category(&d.categories, id, &at),
                            DragItem::Voice(_) => None,
                        });
                        if let Some(cats) = cats {
                            return self.save_channel_layout(g, cats);
                        }
                    }
                }
            }
            Msg::VoiceOrderDone(g, old, r) => {
                if r.is_err()
                    && let Some(chat) = &mut self.chat
                {
                    chat.set_voice(&g, old);
                }
                return self.update_msg(Msg::ChannelOpDone(g, r));
            }
            Msg::ChannelOpDone(g, r) => {
                if let Err(e) = r {
                    self.toast(format!("Could not change the channels: {e}"));
                }
                return self.run_effects(vec![Effect::LoadCommunity(g)]);
            }
            Msg::DetailFailed(g, e) => {
                // Of a server that does not answer, the rail says so already.
                if self
                    .chat
                    .as_ref()
                    .is_some_and(|c| c.unavailable(&g).is_none())
                {
                    self.load_failed(
                        Part::Community(g),
                        Some(format!("Could not load community: {e}")),
                    );
                }
            }
            Msg::Listed(Ok((list, down))) => {
                self.retries.ok(&Part::Communities);
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                chat.set_down(down);
                let (gone, fx) = chat.take_communities(list);
                if let Some(name) = gone {
                    self.toast(crate::wayout::gone_text(&name));
                    self.leave_dialog();
                    return self.after_navigation(fx);
                }
                return self.run_effects(fx);
            }
            Msg::Listed(Err(e)) => {
                self.load_failed(
                    Part::Communities,
                    Some(format!("Could not load your communities: {e}")),
                );
                // What was read still shows; nothing goes for a list that is not whole.
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                chat.set_down(self.backend.unavailable_hosts());
                let mut fx = vec![];
                for c in self.backend.communities_read() {
                    if !chat.communities.iter().any(|x| x.id == c.id) {
                        fx.push(Effect::LoadCommunity(c.id.clone()));
                    }
                    chat.add_community(c);
                }
                return self.run_effects(fx);
            }
            Msg::DetailLoaded(Ok(detail), select) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let id = detail.community.id.clone();
                self.retries.ok(&Part::Community(id.clone()));
                chat.add_community(detail.community.clone());
                chat.set_detail(detail);
                // The open channel was deleted (here or by someone else): open another one.
                if let Some(fx) = chat.reselect_if_gone(&id) {
                    return self.after_navigation(fx);
                }
                if select {
                    let fx = chat.visit(|chat| chat.select_community(&id));
                    return self.after_navigation(fx);
                }
            }
            Msg::DetailLoaded(Err(e), _) => self.toast(format!("Could not load community: {e}")),
            Msg::DmsLoaded(Ok(dms)) => {
                self.retries.ok(&Part::Dms);
                // Opened another way (a reading of the inbox): nothing is left to answer.
                self.dm_requests
                    .retain(|r| dms.iter().all(|d| d.id != r.channel));
                if let Some(chat) = &mut self.chat {
                    let was = chat.nav.clone();
                    chat.set_dms(dms);
                    // The list of blocks may have been read first.
                    // The start page offers "Create a community" only where that is allowed.
                    let ask = chat.nothing_yet() && self.account.home_creation.is_none();
                    let blocks = self.after_blocks(Some(&was));
                    if ask {
                        let check = self.call(
                            |b| Box::pin(async move { b.creation_check(None).await }),
                            |r| crate::account::AccountMsg::HomeCreation(r).into(),
                        );
                        return Task::batch([blocks, check]);
                    }
                    return blocks;
                }
            }
            Msg::DmsLoaded(Err(e)) => self.load_failed(
                Part::Dms,
                Some(format!("Could not load conversations: {e}")),
            ),
            Msg::Jump(target) => {
                self.dialog = None;
                if self.dm_beside(&target) {
                    return self.open_beside(target);
                }
                if let Some(chat) = &mut self.chat {
                    let fx = chat.visit(|chat| chat.navigate(&target));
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
                    if self.dm_beside(&Nav::Dm(id.clone())) {
                        return self.open_beside(Nav::Dm(id));
                    }
                    let chat = self.chat.as_mut().expect("chat");
                    let fx = chat.visit(|chat| chat.select_dm(&id));
                    return self.after_navigation(fx);
                }
            }
            Msg::FirstMessageSent(Ok(dm)) => {
                if let Some(chat) = &mut self.chat {
                    let id = dm.id.clone();
                    chat.add_dm(dm);
                    let fx = chat.visit(|chat| chat.select_dm(&id));
                    return self.after_navigation(fx);
                }
            }
            Msg::NavBack => {
                if let Some(fx) = self.chat.as_mut().and_then(Chat::go_back) {
                    return self.after_navigation(fx);
                }
            }
            Msg::NavForward => {
                if let Some(fx) = self.chat.as_mut().and_then(Chat::go_forward) {
                    return self.after_navigation(fx);
                }
            }
            Msg::DmOpened(Err(e)) if e.0 == crate::backend::THEY_ASKED => {
                return self.show_requests();
            }
            Msg::DmOpened(Err(e)) | Msg::FirstMessageSent(Err(e)) | Msg::InviteJoined(Err(e)) => {
                self.toast(e.0);
            }
            _ => {}
        }
        Task::none()
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use crate::backend::{DmChannel, DmStatus};
    use crate::mock::MockBackend;
    use crate::state::Nav;

    fn dm(id: &str) -> DmChannel {
        DmChannel {
            host: None,
            id: ChannelId::new(id),
            participants: vec![],
            group: false,
            name: Some(id.into()),
            unread: 0,
            last_activity: 0,
            status: DmStatus::Open,
            pending: vec![],
            my_persona: None,
        }
    }

    fn app() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let mut chat = Chat::new(crate::mock::seed_user());
        chat.set_dms(vec![dm("a"), dm("b"), dm("c")]);
        app.chat = Some(chat);
        app
    }

    fn nav(app: &App) -> Nav {
        app.chat.as_ref().unwrap().nav.clone()
    }

    fn at(id: &str) -> Nav {
        Nav::Dm(ChannelId::new(id))
    }

    fn go(app: &mut App, id: &str) {
        let _ = app.update(Msg::SelectDm(ChannelId::new(id)));
    }

    #[test]
    fn back_goes_to_the_previous_place_and_forward_returns() {
        let mut app = app();
        go(&mut app, "a");
        go(&mut app, "b");
        let _ = app.update(Msg::NavBack);
        assert_eq!(nav(&app), at("a"));
        let _ = app.update(Msg::NavForward);
        assert_eq!(nav(&app), at("b"));
    }

    #[test]
    fn a_new_place_after_back_clears_forward() {
        let mut app = app();
        go(&mut app, "a");
        go(&mut app, "b");
        let _ = app.update(Msg::NavBack);
        go(&mut app, "c");
        let _ = app.update(Msg::NavForward);
        assert_eq!(nav(&app), at("c"));
    }

    #[test]
    fn a_deleted_conversation_is_skipped() {
        let mut app = app();
        go(&mut app, "a");
        go(&mut app, "b");
        go(&mut app, "c");
        app.chat.as_mut().unwrap().set_dms(vec![dm("a"), dm("c")]);
        let _ = app.update(Msg::NavBack);
        assert_eq!(nav(&app), at("a"));
    }

    #[test]
    fn with_no_history_back_does_nothing() {
        let mut app = app();
        let _ = app.update(Msg::NavBack);
        assert_eq!(nav(&app), Nav::Home);
    }
}

impl App {
    /// What the sidebar's menu of `target` offers, with what each entry does. Empty when the
    /// target is gone.
    pub(crate) fn channel_menu_entries(&self, target: &MenuTarget) -> Vec<(String, Msg)> {
        let Some(chat) = &self.chat else {
            return Vec::new();
        };
        // Offered only for what is not on the screen already, as the main chat or a lane.
        let beside = |nav: Nav| {
            let shown = chat.nav == nav || self.extras.find(&nav).is_some();
            (!shown).then(|| entry("Open beside", Msg::OpenBeside(nav)))
        };
        if let MenuTarget::Dm(d) = target {
            return beside(Nav::Dm(d.clone())).into_iter().collect();
        }
        let Some((g, detail)) = chat
            .current_community()
            .and_then(|g| Some((g, chat.detail(g)?)))
        else {
            return Vec::new();
        };
        match target {
            MenuTarget::Category(id) => detail
                .categories
                .iter()
                .find(|c| &c.id == id)
                .map(|cat| category_entries(g, detail, cat))
                .unwrap_or_default(),
            MenuTarget::Channel(id) | MenuTarget::Pinned(id) => detail
                .categories
                .iter()
                .find_map(|c| Some((c, c.channels.iter().find(|ch| &ch.id == id)?)))
                .map(|(cat, ch)| {
                    let is_pinned = chat.pinned_channels(g).iter().any(|c| c.id == ch.id);
                    let mut items = channel_entries(g, detail, cat, ch, target, is_pinned);
                    if let Some(open) = beside(Nav::Channel(g.clone(), ch.id.clone())) {
                        items.insert(0, open);
                    }
                    items
                })
                .or_else(|| {
                    // A voice channel has no notifications, pins or place in a category.
                    let ch = detail.voice.iter().find(|ch| &ch.id == id)?;
                    let may = detail.perms.manage_channels;
                    Some(if may {
                        edit_entries(g, detail, ch, true)
                    } else {
                        Vec::new()
                    })
                })
                .unwrap_or_default(),
            MenuTarget::Dm(_) => Vec::new(),
        }
    }
}

impl App {
    /// A press on a `#channel` link: what a press in the channel list does.
    fn open_channel_link(&mut self, channel: ChannelId) -> Task<Msg> {
        // A link in a profile: the channel must not open behind it.
        if matches!(self.dialog, Some(Dialog::Profile(_))) {
            self.dialog = None;
        }
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        let text = chat.communities.iter().find_map(|g| {
            let d = chat.detail(&g.id)?;
            d.categories
                .iter()
                .any(|c| c.channels.iter().any(|c| c.id == channel))
                .then(|| g.id.clone())
        });
        if let Some(g) = text {
            return self.update(Msg::SelectChannel(g, channel));
        }
        let voice = chat.communities.iter().any(|g| {
            chat.detail(&g.id)
                .is_some_and(|d| d.voice.iter().any(|c| c.id == channel))
        });
        if !voice || !self.backend.voice_available() {
            return Task::none();
        }
        let msg = if self.voice.snap.channel.as_ref() == Some(&channel) {
            crate::voice::VoiceMsg::OpenView
        } else {
            crate::voice::VoiceMsg::Join(channel)
        };
        self.update(Msg::Voice(msg))
    }
}

fn entry(label: impl Into<String>, msg: Msg) -> (String, Msg) {
    (label.into(), msg)
}

fn channel_entries(
    g: &CommunityId,
    detail: &CommunityDetail,
    category: &Category,
    ch: &Channel,
    menu: &MenuTarget,
    is_pinned: bool,
) -> Vec<(String, Msg)> {
    let unpin = || entry("Unpin", Msg::UnpinChannel(g.clone(), ch.id.clone()));
    let mut items = vec![entry(
        "Notifications...",
        Msg::OpenNotifications(crate::notif::Scope::Channel, ch.id.0.clone()),
    )];
    if matches!(menu, MenuTarget::Pinned(_)) {
        items.push(entry(
            "Move up",
            Msg::MovePinned(g.clone(), ch.id.clone(), Step::Up),
        ));
        items.push(entry(
            "Move down",
            Msg::MovePinned(g.clone(), ch.id.clone(), Step::Down),
        ));
        items.push(unpin());
    } else {
        // Pinning is the user's own, so everyone has it; the rest needs manage_channels.
        items.push(if is_pinned {
            unpin()
        } else {
            entry("Pin to top", Msg::PinChannel(g.clone(), ch.id.clone()))
        });
        if detail.perms.manage_channels {
            items.extend(manage_entries(g, detail, category, ch));
        }
    }
    items
}

/// The channel management entries of a channel menu.
fn manage_entries(
    g: &CommunityId,
    detail: &CommunityDetail,
    cat: &Category,
    ch: &Channel,
) -> Vec<(String, Msg)> {
    let target = MenuTarget::Channel(ch.id.clone());
    let mv = |step| Msg::ChannelMove(g.clone(), target.clone(), step);
    let mut items = vec![
        entry("Move up", mv(Step::Up)),
        entry("Move down", mv(Step::Down)),
    ];
    if cat.id.0 != NO_CATEGORY {
        items.push(entry(
            "Move out of its category",
            Msg::ChannelMoveTo(g.clone(), ch.id.clone(), CategoryId::new(NO_CATEGORY)),
        ));
    }
    for other in detail
        .categories
        .iter()
        .filter(|c| c.id != cat.id && c.id.0 != NO_CATEGORY)
    {
        items.push(entry(
            format!("Move to {}", other.name),
            Msg::ChannelMoveTo(g.clone(), ch.id.clone(), other.id.clone()),
        ));
    }
    items.extend(edit_entries(g, detail, ch, false));
    items
}

/// Rename, permissions and delete, for a text or a voice channel.
fn edit_entries(
    g: &CommunityId,
    detail: &CommunityDetail,
    ch: &Channel,
    voice: bool,
) -> Vec<(String, Msg)> {
    let mut items = Vec::new();
    items.push(entry(
        "Rename...",
        Msg::OpenDialog(Dialog::RenameChannel(
            g.clone(),
            ch.id.0.clone(),
            Form {
                a: ch.name.clone(),
                ..Form::default()
            },
        )),
    ));
    if detail.perms.manage_roles {
        items.push(entry(
            "Permissions...",
            Msg::OpenChanPerms(g.clone(), ch.id.0.clone(), ch.name.clone(), false),
        ));
    }
    items.push(entry(
        "Delete channel...",
        Msg::OpenDialog(Dialog::DeleteChannel {
            community: g.clone(),
            id: ch.id.0.clone(),
            title: if voice {
                format!("Delete {}?", ch.name)
            } else {
                format!("Delete #{}?", ch.name)
            },
            body: if voice {
                "The voice channel is deleted for everyone. This cannot be undone."
            } else {
                "The channel and all its messages are deleted for everyone. This cannot be undone."
            }
            .to_owned(),
            form: Form::default(),
        }),
    ));
    items
}

fn category_entries(
    g: &CommunityId,
    detail: &CommunityDetail,
    cat: &Category,
) -> Vec<(String, Msg)> {
    let target = MenuTarget::Category(cat.id.clone());
    let mv = |step| Msg::ChannelMove(g.clone(), target.clone(), step);
    let body = if cat.channels.is_empty() {
        "The category is deleted.".to_owned()
    } else {
        format!(
            "Its {} channel(s) are kept and move out of the category.",
            cat.channels.len()
        )
    };
    let mut items = vec![
        entry("Move up", mv(Step::Up)),
        entry("Move down", mv(Step::Down)),
        entry(
            "Rename...",
            Msg::OpenDialog(Dialog::RenameChannel(
                g.clone(),
                cat.id.0.clone(),
                Form {
                    a: cat.name.clone(),
                    ..Form::default()
                },
            )),
        ),
    ];
    if detail.perms.manage_roles {
        items.push(entry(
            "Permissions...",
            Msg::OpenChanPerms(g.clone(), cat.id.0.clone(), cat.name.clone(), true),
        ));
    }
    items.push(entry(
        "Delete category...",
        Msg::OpenDialog(Dialog::DeleteChannel {
            community: g.clone(),
            id: cat.id.0.clone(),
            title: format!("Delete {}?", cat.name),
            body,
            form: Form::default(),
        }),
    ));
    items
}

#[cfg(test)]
mod menu_tests {
    use super::*;
    use crate::wayout::app_tests::app;

    fn setup() -> (App, CommunityId, Vec<ChannelId>) {
        let (mut app, g) = app();
        let chat = app.chat.as_mut().unwrap();
        let _ = chat.select_community(&g);
        let ids = chat
            .detail(&g)
            .unwrap()
            .categories
            .iter()
            .flat_map(|c| c.channels.iter().map(|c| c.id.clone()))
            .collect();
        (app, g, ids)
    }

    fn menu(app: &App) -> Option<MenuTarget> {
        app.chat.as_ref().unwrap().channel_menu.clone()
    }

    #[test]
    fn a_right_click_opens_at_the_pointer_and_elsewhere_moves_it() {
        let (mut app, _, ids) = setup();
        let at = crate::pointer::position();
        for id in &ids[..2] {
            let target = MenuTarget::Channel(id.clone());
            let _ = app.update(Msg::ChannelMenu(target.clone()));
            assert_eq!(menu(&app), Some(target));
            assert_eq!(app.chat.as_ref().unwrap().channel_menu_at, at);
        }
    }

    #[test]
    fn it_closes_on_a_press_outside_escape_and_another_menu() {
        let (mut app, g, ids) = setup();
        for msg in [
            Msg::ChannelMenuClose,
            Msg::Escape,
            Msg::RailMenu(crate::rail::RailItem::Community(g.clone()), 10.0),
        ] {
            let _ = app.update(Msg::ChannelMenu(MenuTarget::Channel(ids[0].clone())));
            let _ = app.update(msg);
            assert_eq!(menu(&app), None);
        }
    }

    #[test]
    fn a_chosen_entry_is_done_and_closes_the_menu() {
        let (mut app, g, ids) = setup();
        let target = MenuTarget::Channel(ids[0].clone());
        let _ = app.update(Msg::ChannelMenu(target.clone()));
        let pin = app
            .channel_menu_entries(&target)
            .into_iter()
            .find(|(label, _)| label == "Pin to top")
            .unwrap()
            .1;
        let _ = app.update(Msg::ChannelMenuPick(Box::new(pin)));
        assert_eq!(menu(&app), None);
        let pinned = app.chat.as_ref().unwrap().pinned_channels(&g);
        assert!(pinned.iter().any(|c| c.id == ids[0]));
    }

    #[test]
    fn channels_categories_and_conversations_have_their_entries() {
        let (app, g, ids) = setup();
        let chat = app.chat.as_ref().unwrap();
        let first = chat.detail(&g).unwrap().categories[0].id.clone();
        let dm = chat.listed_dms().next().unwrap().id.clone();
        let has = |target: MenuTarget, label: &str| {
            app.channel_menu_entries(&target)
                .iter()
                .any(|(l, _)| l == label)
        };
        assert!(has(MenuTarget::Channel(ids[0].clone()), "Notifications..."));
        assert!(has(MenuTarget::Pinned(ids[0].clone()), "Unpin"));
        assert!(has(MenuTarget::Category(first), "Rename..."));
        assert!(has(MenuTarget::Dm(dm), "Open beside"));
        assert!(
            app.channel_menu_entries(&MenuTarget::Channel(ChannelId::new("gone")))
                .is_empty()
        );
    }

    #[test]
    fn a_voice_channel_has_the_menu_of_those_who_manage_channels() {
        let (mut app, g, _) = setup();
        let mut detail = app.chat.as_ref().unwrap().detail(&g).unwrap().clone();
        let mut room = detail.categories[0].channels[0].clone();
        room.id = ChannelId::new("a-voice-room");
        room.name = "Lounge".to_owned();
        detail.voice = vec![room.clone()];
        detail.perms.manage_channels = true;
        detail.perms.manage_roles = true;
        let cats = detail.categories.clone();
        app.chat.as_mut().unwrap().set_detail(detail.clone());
        let target = MenuTarget::Channel(room.id.clone());
        let labels = |app: &App| -> Vec<String> {
            let entries = app.channel_menu_entries(&target);
            entries.into_iter().map(|(l, _)| l).collect()
        };
        assert_eq!(
            labels(&app),
            ["Rename...", "Permissions...", "Delete channel..."]
        );
        // It stays open when the text channels are arranged anew.
        let _ = app.update(Msg::ChannelMenu(target.clone()));
        app.chat.as_mut().unwrap().set_categories(&g, cats);
        assert_eq!(menu(&app), Some(target.clone()));

        let _ = app.update(Msg::ChannelMenuClose);
        detail.perms.manage_channels = false;
        app.chat.as_mut().unwrap().set_detail(detail);
        let _ = app.update(Msg::ChannelMenu(target.clone()));
        assert_eq!(menu(&app), None);
    }

    #[test]
    fn open_beside_is_left_out_for_what_is_on_the_screen() {
        let (mut app, g, ids) = setup();
        let _ = app.update(Msg::SelectChannel(g.clone(), ids[0].clone()));
        let offers = |app: &App, target: &MenuTarget| {
            app.channel_menu_entries(target)
                .iter()
                .any(|(l, _)| l == "Open beside")
        };
        let main = MenuTarget::Channel(ids[0].clone());
        let other = MenuTarget::Channel(ids[1].clone());
        assert!(!offers(&app, &main));
        assert!(offers(&app, &other));
        let _ = app.update(Msg::OpenBeside(Nav::Channel(g, ids[1].clone())));
        assert!(!offers(&app, &other));
    }

    #[test]
    fn a_channel_link_opens_text_and_voice_as_the_list_does() {
        let (mut app, g, ids) = setup();
        let _ = app.update(Msg::SelectChannel(g.clone(), ids[0].clone()));
        let _ = app.update(Msg::OpenChannelLink(ids[1].clone()));
        let chat = app.chat.as_ref().unwrap();
        assert_eq!(chat.nav, Nav::Channel(g.clone(), ids[1].clone()));
        let _ = app.update(Msg::OpenChannelLink(ChannelId::new("gone")));
        let chat = app.chat.as_ref().unwrap();
        assert_eq!(chat.nav, Nav::Channel(g.clone(), ids[1].clone()));
        let room = chat.detail(&g).unwrap().voice[0].id.clone();
        let _ = app.update(Msg::OpenChannelLink(room.clone()));
        assert_eq!(app.voice.joining, Some(room));
    }

    #[test]
    fn a_channel_link_in_a_profile_closes_the_profile() {
        let (mut app, _, ids) = setup();
        let me = app.chat.as_ref().unwrap().me.id.clone();
        let _ = app.update(Msg::OpenProfile(me));
        assert!(matches!(app.dialog, Some(Dialog::Profile(_))));
        let _ = app.update(Msg::OpenChannelLink(ids[1].clone()));
        assert!(app.dialog.is_none());
    }

    #[test]
    fn a_conversation_on_the_screen_has_no_menu() {
        let (mut app, _, _) = setup();
        let mut dms = app.chat.as_ref().unwrap().listed_dms();
        let dm = dms.next().unwrap().id.clone();
        drop(dms);
        let target = MenuTarget::Dm(dm.clone());
        let _ = app.update(Msg::ChannelMenu(target.clone()));
        assert_eq!(menu(&app), Some(target.clone()));
        let _ = app.update(Msg::ChannelMenuClose);
        let _ = app.update(Msg::SelectDm(dm));
        let _ = app.update(Msg::ChannelMenu(target));
        assert_eq!(menu(&app), None);
    }
}
