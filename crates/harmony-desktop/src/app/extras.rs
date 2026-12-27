// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Extra chat lanes beside the main chat: opening, jumping to, switching and swapping them, their
//! composers, and bringing them back on start. The model is in [`crate::extras`] and
//! [`crate::lanes`], the widgets in [`crate::view_extras`].

use std::collections::HashSet;

use iced::Task;
use iced::widget::{operation, scrollable, text_editor};

use super::*;
use crate::backend::now_ms;
use crate::extras::{ExtraMsg, ExtraUi, composer_id, timeline_id};
use crate::files::{self, Attachable};
use crate::lanes::{Lane, SavedExtra};
use crate::picker;
use crate::state::Effect;

/// Whether a saved extra's conversation exists.
enum Found {
    Yes,
    No,
    /// Not known yet: the lists are still loading.
    Wait,
}

/// How long a lane that was jumped to keeps its accent border.
const FLASH_MS: crate::backend::Millis = 1000;

fn blank(nav: &Nav) -> bool {
    match nav {
        Nav::Home => true,
        Nav::Channel(_, c) => c.0.is_empty(),
        Nav::Dm(_) => false,
    }
}

impl App {
    /// Ctrl+click, middle-click or "Open beside": the conversation in an extra lane, unfolded.
    pub(crate) fn open_beside(&mut self, nav: Nav) -> Task<Msg> {
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        chat.channel_menu = None;
        if blank(&nav) || !chat.nav_exists(&nav) || chat.nav == nav {
            return Task::none();
        }
        if chat.current_channel().is_none() {
            // Nothing is open yet: the conversation becomes the main chat.
            return self.update(match nav {
                Nav::Channel(g, c) => Msg::SelectChannel(g, c),
                Nav::Dm(c) => Msg::SelectDm(c),
                Nav::Home => return Task::none(),
            });
        }
        let id = match self.extras.find(&nav) {
            Some(id) => {
                self.flash_extra(id);
                id
            }
            None => self.extras.add(nav, None),
        };
        self.lanes.open(Lane::Extra(id));
        Task::none()
    }

    /// The DMs the lane row's "+" offers to open beside the main chat: the most recently active
    /// first, not the main chat or an open extra, and not drafts (nothing to show yet).
    pub(crate) fn beside_dms(&self) -> Vec<ChannelId> {
        const MAX: usize = 6;
        let Some(chat) = &self.chat else {
            return Vec::new();
        };
        let mut dms: Vec<_> = chat
            .listed_dms()
            .filter(|d| d.status != crate::backend::DmStatus::Draft)
            .filter(|d| {
                let nav = Nav::Dm(d.id.clone());
                chat.nav != nav && self.extras.find(&nav).is_none()
            })
            .collect();
        dms.sort_by_key(|d| std::cmp::Reverse(d.last_activity));
        dms.into_iter().take(MAX).map(|d| d.id.clone()).collect()
    }
    /// A plain click on a conversation an extra lane already shows: unfold that lane, no copy.
    /// Whether opening `nav` means an extra lane: it is a DM and the main chat is a community channel.
    pub(crate) fn dm_beside(&self, nav: &Nav) -> bool {
        matches!(nav, Nav::Dm(c) if !self.chat.as_ref().is_some_and(|x| x.is_blocked_dm(c)))
            && matches!(self.chat.as_ref().map(|c| &c.nav), Some(Nav::Channel(..)))
    }

    /// Lights up the lane's border for a moment, so the eye finds the lane a click jumped to.
    fn flash_extra(&mut self, id: u32) {
        self.extras.flash = Some((id, now_ms() + FLASH_MS));
    }

    /// Closes an extra lane and forgets its draft.
    pub(crate) fn close_extra(&mut self, id: u32) {
        self.extras.remove(id);
        self.lanes.close(Lane::Extra(id));
    }

    /// A conversation stands in one place: the one in the middle now is closed beside, and what
    /// was written for it there (text, reply, files) comes along.
    pub(crate) fn take_from_beside(&mut self) {
        let Some(chat) = &self.chat else {
            return;
        };
        let Some(id) = self.extras.find(&chat.nav) else {
            return;
        };
        let Some(x) = self.extras.get_mut(id) else {
            return;
        };
        let ui = std::mem::take(&mut x.ui);
        self.close_extra(id);
        self.write_in_main(ui);
    }

    /// Puts what was written beside into the main chat's field.
    fn write_in_main(&mut self, ui: ExtraUi) {
        self.composer = ui.draft;
        self.reply_to = ui.reply_to;
        self.editing = ui.editing;
        self.attachments = ui.attachments;
        self.uploading = ui.uploading;
    }

    /// A file picked in the conversation `nav` has been read: it joins what is written there,
    /// wherever that stands now, and nothing else.
    pub(crate) fn upload_arrived(&mut self, nav: &Nav, r: Result<Attachment, BackendError>) {
        let beside = self.extras.find(nav);
        let (files, uploading) = if self.chat.as_ref().map_or(&Nav::Home, |c| &c.nav) == nav {
            (&mut self.attachments, &mut self.uploading)
        } else if let Some(x) = beside.and_then(|id| self.extras.get_mut(id)) {
            (&mut x.ui.attachments, &mut x.ui.uploading)
        } else {
            if let Ok(a) = r {
                self.backend.forget_upload(&a);
            }
            return;
        };
        *uploading = uploading.saturating_sub(1);
        match r {
            Ok(a) => files.push(a),
            Err(e) => self.toast(format!("Upload failed: {e}")),
        }
    }

    /// Swaps an extra lane with the main chat: the old main chat takes the lane's place, and what
    /// is written for each (text, reply, files) changes places with it.
    pub(crate) fn make_main(&mut self, id: u32) -> Task<Msg> {
        let (Some(chat), Some(x)) = (&mut self.chat, self.extras.get_mut(id)) else {
            return Task::none();
        };
        let target = x.nav.clone();
        let old = chat.nav.clone();
        let ui = std::mem::take(&mut x.ui);
        // Taken before the move, which forgets what is left in the field.
        let old_ui = ExtraUi {
            draft: std::mem::take(&mut self.composer),
            reply_to: self.reply_to.take(),
            editing: self.editing.take(),
            attachments: std::mem::take(&mut self.attachments),
            uploading: std::mem::take(&mut self.uploading),
            mention: None,
        };
        // The old main chat takes the lane before the move, so that the move finds nothing
        // beside to take along.
        if blank(&old) {
            self.close_extra(id);
        } else if let Some(x) = self.extras.get_mut(id) {
            x.nav = old;
            x.ui = old_ui;
        }
        self.mention = None;
        self.extras.menu = None;
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        let fx = chat.visit(|c| match &target {
            Nav::Channel(g, ch) => c.select_channel(g, ch),
            Nav::Dm(d) => c.select_dm(d),
            Nav::Home => vec![],
        });
        let task = self.after_navigation(fx);
        self.write_in_main(ui);
        task
    }

    pub(super) fn update_extra(&mut self, msg: ExtraMsg) -> Task<Msg> {
        match msg {
            ExtraMsg::Compose(id, action) => {
                self.extras.focus = Some(id);
                let is_edit = action.is_edit();
                if matches!(action, text_editor::Action::Click(_)) {
                    if let Some(x) = self.extras.get_mut(id) {
                        x.ui.draft.perform(action);
                    }
                    // Focus this box only: the main composer, also focused, took Enter first.
                    return operation::focus(composer_id(id));
                }
                if let Some(x) = self.extras.get_mut(id) {
                    x.ui.draft.perform(action);
                    x.ui.mention = self.chat.as_ref().and_then(|chat| {
                        crate::compose_keys::mention_popup_in(chat, &x.nav, &x.ui.draft)
                    });
                }
                if is_edit && let Some(ch) = self.typing_notice(id) {
                    return self.call(
                        move |b| Box::pin(async move { b.send_typing(ch).await }),
                        Msg::TypingSent,
                    );
                }
            }
            ExtraMsg::MentionStepFocused(d) => {
                if let Some(pop) = self
                    .extras
                    .focus
                    .and_then(|id| self.extras.get_mut(id))
                    .and_then(|x| x.ui.mention.as_mut())
                {
                    crate::compose_keys::step_selection(pop, d);
                }
            }
            ExtraMsg::MentionPickFocused(i) => {
                let Some(id) = self.extras.focus else {
                    return Task::none();
                };
                let Some(x) = self.extras.get_mut(id) else {
                    return Task::none();
                };
                let Some(pop) = x.ui.mention.take() else {
                    return Task::none();
                };
                if let Some(chat) = &mut self.chat {
                    let (before, after) = crate::compose_keys::around_completion(&x.ui.draft, &pop);
                    chat.note_pick(&x.nav, Field::Draft, (&before, &after), &pop, i);
                }
                if crate::compose_keys::complete_mention(&mut x.ui.draft, &pop, i) {
                    return operation::focus(composer_id(id));
                }
            }
            ExtraMsg::Edit(id, mid) => {
                let (Some(chat), Some(x)) = (&mut self.chat, self.extras.get_mut(id)) else {
                    return Task::none();
                };
                let Some(m) = x
                    .channel()
                    .and_then(|ch| chat.timeline(ch))
                    .and_then(|t| t.get(&mid))
                else {
                    return Task::none();
                };
                let (nav, content) = (chat.nav_of(&m.channel), m.content.clone());
                x.ui.draft = text_editor::Content::with_text(&chat.edit_text_in(&nav, &content));
                chat.keep_picks(&nav, Field::Draft, &content);
                x.ui.draft
                    .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                x.ui.editing = Some(mid);
                x.ui.reply_to = None;
                self.extras.focus = Some(id);
                return operation::focus(composer_id(id));
            }
            ExtraMsg::Hover(id, on) => {
                if on {
                    self.extras.hover = Some(id);
                } else if self.extras.hover == Some(id) {
                    self.extras.hover = None;
                }
            }
            ExtraMsg::FormatFocused(f) => {
                if let Some(x) = self.extras.focus.and_then(|id| self.extras.get_mut(id)) {
                    crate::compose_keys::apply(&mut x.ui.draft, f);
                }
            }
            ExtraMsg::Reply(id, mid) => {
                if let Some(x) = self.extras.get_mut(id) {
                    x.ui.reply_to = Some(mid);
                    return operation::focus(composer_id(id));
                }
            }
            ExtraMsg::EditLast(id) => {
                let (Some(chat), Some(x)) = (&self.chat, self.extras.get(id)) else {
                    return Task::none();
                };
                if x.ui.editing.is_some()
                    || !crate::compose_keys::is_empty(&x.ui.draft)
                    || !x.ui.attachments.is_empty()
                    || x.ui.uploading > 0
                {
                    return Task::none();
                }
                let mid = x
                    .channel()
                    .and_then(|ch| chat.timeline(ch))
                    .filter(|t| !t.has_newer)
                    .and_then(|t| crate::compose_keys::last_own_to_edit(&t.messages, &chat.me.id))
                    .map(|m| m.id.clone());
                if let Some(mid) = mid {
                    return self.update_extra(ExtraMsg::Edit(id, mid));
                }
            }
            ExtraMsg::Cancel(id) => {
                let Some(x) = self.extras.get_mut(id) else {
                    return Task::none();
                };
                if x.ui.mention.take().is_some() {
                    return Task::none();
                }
                if x.ui.editing.take().is_some() {
                    x.ui.draft = text_editor::Content::new();
                } else if x.ui.reply_to.take().is_none() {
                    self.extras.menu = None;
                    self.emoji_picker = None;
                }
            }
            ExtraMsg::Menu(id) => {
                self.extras.menu = (self.extras.menu != Some(id)).then_some(id);
            }
            ExtraMsg::Switch(id, channel) => {
                self.extras.menu = None;
                let (Some(chat), Some(x)) = (&self.chat, self.extras.get(id)) else {
                    return Task::none();
                };
                let Nav::Channel(g, _) = &x.nav else {
                    return Task::none();
                };
                let nav = Nav::Channel(g.clone(), channel);
                if chat.nav == nav {
                    return Task::none();
                }
                if let Some(other) = self.extras.find(&nav) {
                    self.lanes.open(Lane::Extra(other));
                } else if let Some(x) = self.extras.get_mut(id) {
                    x.nav = nav;
                    // A file still being read was for the channel it leaves.
                    x.ui.uploading = 0;
                    x.ui.reply_to = None;
                    x.ui.editing = None;
                    x.ui.mention = None;
                }
            }
            ExtraMsg::MakeMain(id) => return self.make_main(id),
            ExtraMsg::FirstSent(id, Ok(dm)) => {
                // The draft lane keeps its place, width and draft; it now shows the real DM.
                let real = Nav::Dm(dm.id.clone());
                if let Some(chat) = &mut self.chat {
                    chat.add_dm(dm);
                }
                if self.chat.as_ref().is_some_and(|c| c.nav == real)
                    || self.extras.find(&real).is_some_and(|other| other != id)
                {
                    // The conversation was open elsewhere already: keep that one.
                    self.close_extra(id);
                } else if let Some(x) = self.extras.get_mut(id) {
                    x.nav = real;
                }
            }
            ExtraMsg::FirstSent(_, Err(e)) => self.toast(e.0),
            ExtraMsg::Send(id) => return self.send_extra(id),
            ExtraMsg::Pick(id) => {
                let Some(x) = self.extras.get(id) else {
                    return Task::none();
                };
                let picker = Arc::clone(&self.picker);
                let (attached, uploading) = (x.ui.attachments.len(), x.ui.uploading);
                let nav = x.nav.clone();
                let limits = self.limits_at(&nav);
                return Task::perform(
                    async move {
                        picker::choose_attachments(&*picker, attached, uploading, limits).await
                    },
                    move |r| Msg::Extra(ExtraMsg::Picked(nav.clone(), r)),
                );
            }
            ExtraMsg::Picked(nav, result) => return self.picked_for(&nav, result),
            ExtraMsg::Uploaded(nav, r) => self.upload_arrived(&nav, r),
            ExtraMsg::RemoveFile(id, i) => {
                if let Some(x) = self.extras.get_mut(id)
                    && i < x.ui.attachments.len()
                {
                    let removed = x.ui.attachments.remove(i);
                    self.backend.forget_upload(&removed);
                }
            }
            ExtraMsg::Scrolled(id, vp) => {
                if vp.absolute_offset_reversed().y < 160.0
                    && let (Some(chat), Some(ch)) = (
                        &mut self.chat,
                        self.extras.get(id).and_then(|x| x.channel().cloned()),
                    )
                {
                    let fx = chat.request_older(&ch);
                    return self.run_effects(fx);
                }
            }
        }
        Task::none()
    }

    pub(super) fn attach_extra_paths(
        &mut self,
        id: u32,
        files: Vec<impl Into<Attachable>>,
    ) -> Task<Msg> {
        let mut tasks = vec![];
        let Some(limits) = self.extras.get(id).map(|x| self.limits_at(&x.nav)) else {
            return Task::none();
        };
        for file in files {
            let file = file.into();
            let Some(x) = self.extras.get_mut(id) else {
                break;
            };
            if let Err(e) = files::may_attach(x.ui.attachments.len(), x.ui.uploading, 0, limits) {
                self.toast(e);
                break;
            }
            x.ui.uploading += 1;
            let nav = x.nav.clone();
            tasks.push(self.call(
                move |b| Box::pin(file.upload(b, limits)),
                move |r| Msg::Extra(ExtraMsg::Uploaded(nav.clone(), r)),
            ));
        }
        Task::batch(tasks)
    }

    /// The channel of lane `id` when a typing notice should go out now: something is typed, and
    /// the last notice is old enough.
    fn typing_notice(&mut self, id: u32) -> Option<ChannelId> {
        let (chat, x) = (self.chat.as_mut()?, self.extras.get(id)?);
        let ch = x.channel()?.clone();
        (!x.ui.draft.text().trim().is_empty() && chat.should_send_typing(now_ms())).then_some(ch)
    }

    fn send_extra(&mut self, id: u32) -> Task<Msg> {
        let (Some(chat), Some(x)) = (&mut self.chat, self.extras.get_mut(id)) else {
            return Task::none();
        };
        let Some(channel) = x.channel().cloned() else {
            return Task::none();
        };
        if let Some(dm) = chat.dm(&channel)
            && dm.status != crate::backend::DmStatus::Open
        {
            // A request waits for an answer; a draft starts as one with its first message.
            if dm.status != crate::backend::DmStatus::Draft || x.ui.uploading > 0 {
                return Task::none();
            }
            let content = chat
                .resolve_mentions_in(&x.nav, x.ui.draft.text().trim())
                .text;
            if !x.ui.attachments.is_empty() {
                self.toast_as(
                    crate::theme::ToastKind::Warning,
                    "No attachments until they accept your message.",
                );
                return Task::none();
            }
            let Some(to) = dm.participants.first().map(|u| u.id.clone()) else {
                return Task::none();
            };
            let persona = dm.my_persona.clone();
            if content.is_empty() {
                return Task::none();
            }
            x.ui.draft = text_editor::Content::new();
            x.ui.mention = None;
            return self.call(
                move |b| Box::pin(async move { b.send_first_message(to, content, persona).await }),
                move |r| Msg::Extra(ExtraMsg::FirstSent(id, r)),
            );
        }
        if x.ui.uploading > 0 {
            return Task::none();
        }
        let text = x.ui.draft.text();
        if chat.needs_usable(&channel, &text) {
            let resume = crate::expressions::Resume {
                from: crate::expressions::SendFrom::Lane(id),
                text,
            };
            return self.ask_usable(channel, Some(resume));
        }
        if let Some(mid) = x.ui.editing.take() {
            let content = chat
                .resolve_edit(&channel, Field::Draft, x.ui.draft.text().trim())
                .text;
            x.ui.draft = text_editor::Content::new();
            x.ui.mention = None;
            if content.is_empty() {
                return Task::none();
            }
            return self.dispatch_edit(channel, mid, content);
        }
        let wait = chat.slow_remaining(&channel, now_ms());
        if wait > 0 {
            self.toast_as(
                crate::theme::ToastKind::Warning,
                format!("Slow mode: you can send again in {wait} s."),
            );
            return Task::none();
        }
        let text = x.ui.draft.text();
        let attachments = std::mem::take(&mut x.ui.attachments);
        let Some(out) = chat.send_in(
            &channel,
            &text,
            x.ui.reply_to.take(),
            attachments.clone(),
            now_ms(),
        ) else {
            x.ui.attachments = attachments;
            return Task::none();
        };
        x.ui.draft = text_editor::Content::new();
        x.ui.mention = None;
        self.held = None;
        Task::batch([
            self.dispatch_send(out),
            operation::snap_to(timeline_id(id), scrollable::RelativeOffset::START),
        ])
    }

    /// The extra lanes as they are saved.
    fn saved_extras(&self) -> Vec<SavedExtra> {
        self.lanes
            .extras()
            .into_iter()
            .filter_map(|(id, collapsed)| {
                let x = self.extras.get(id)?;
                let (community, channel) = match &x.nav {
                    Nav::Channel(g, c) => (Some(g.0.clone()), c.0.clone()),
                    Nav::Dm(c) => (None, c.0.clone()),
                    Nav::Home => return None,
                };
                Some(SavedExtra {
                    id,
                    community,
                    channel,
                    collapsed,
                })
            })
            .collect()
    }

    fn find_saved(&self, nav: &Nav) -> Found {
        let Some(chat) = &self.chat else {
            return Found::Wait;
        };
        match nav {
            Nav::Home => Found::No,
            Nav::Dm(c) if chat.is_blocked_dm(c) => Found::No,
            Nav::Dm(c) if chat.dm(c).is_some() => Found::Yes,
            Nav::Dm(_) if chat.dms_loaded => Found::No,
            Nav::Channel(_, c) if chat.channel(c).is_some() => Found::Yes,
            Nav::Channel(g, _) if chat.detail(g).is_some() => Found::No,
            Nav::Channel(g, _) if chat.communities.is_empty() => {
                let _ = g;
                Found::Wait
            }
            Nav::Channel(g, _) if !chat.communities.iter().any(|c| &c.id == g) => Found::No,
            Nav::Dm(_) | Nav::Channel(..) => Found::Wait,
        }
    }

    /// Brings back the saved extras whose conversation is known now, drops those that are gone,
    /// and asks for the communities still to load.
    fn restore_extras(&mut self) -> Task<Msg> {
        if self.pending_extras.is_empty() || self.chat.is_none() {
            return Task::none();
        }
        let mut asked: HashSet<CommunityId> = HashSet::new();
        for s in std::mem::take(&mut self.pending_extras) {
            let channel = ChannelId::new(s.channel.clone());
            let nav = match &s.community {
                Some(g) => Nav::Channel(CommunityId::new(g.clone()), channel),
                None => Nav::Dm(channel),
            };
            // The one in the middle stands there.
            if self.chat.as_ref().is_some_and(|c| c.nav == nav) {
                continue;
            }
            match self.find_saved(&nav) {
                Found::Yes => {
                    if self.extras.find(&nav).is_some() {
                        continue;
                    }
                    let id = self.extras.add(nav, Some(s.id));
                    self.lanes.open(Lane::Extra(id));
                    if s.collapsed {
                        self.lanes.collapse(Lane::Extra(id));
                    }
                }
                Found::No => {}
                Found::Wait => {
                    if let Nav::Channel(g, _) = &nav {
                        asked.insert(g.clone());
                    }
                    self.pending_extras.push(s);
                }
            }
        }
        self.lanes.forget_hand();
        let fresh: Vec<Effect> = asked
            .into_iter()
            .filter(|g| self.extras.asked.insert(g.clone()))
            .map(Effect::LoadCommunity)
            .collect();
        self.run_effects(fresh)
    }

    /// Keeps the extra lanes in step: restores the saved ones, watches the unfolded ones for the
    /// read state, and saves the open ones when they change.
    pub(crate) fn sync_extras(&mut self) -> Task<Msg> {
        let restore = self.restore_extras();
        let Some(chat) = &mut self.chat else {
            return restore;
        };
        let want: HashSet<ChannelId> = self
            .lanes
            .layout(Self::lane_room())
            .into_iter()
            .filter(|p| !p.collapsed)
            .filter_map(|p| match p.lane {
                Lane::Extra(id) => self.extras.get(id)?.channel().cloned(),
                _ => None,
            })
            .collect();
        let fx = chat.set_watching(want);
        if self.pending_extras.is_empty() {
            let saved = self.saved_extras();
            if saved != self.lane_memory.extras {
                self.lane_memory.extras = saved;
                crate::prefs::save_lanes(&self.lane_memory);
            }
        }
        Task::batch([restore, self.run_effects(fx)])
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::backend::{DmChannel, DmStatus};
    use crate::mock::MockBackend;
    use crate::state::Chat;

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

    pub(in crate::app) fn app() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let mut chat = Chat::new(crate::mock::seed_user());
        chat.set_dms(vec![dm("a"), dm("b"), dm("c")]);
        app.chat = Some(chat);
        app.lane_memory = crate::lanes::Memory::default();
        app.pending_extras.clear();
        let _ = app.update(Msg::SelectDm(ChannelId::new("a")));
        app
    }

    pub(in crate::app) fn nav(c: &str) -> Nav {
        Nav::Dm(ChannelId::new(c))
    }

    fn main_of(app: &App) -> Nav {
        app.chat.as_ref().unwrap().nav.clone()
    }

    fn extra_navs(app: &App) -> Vec<Nav> {
        app.lanes
            .extras()
            .iter()
            .map(|(id, _)| app.extras.get(*id).unwrap().nav.clone())
            .collect()
    }

    fn type_in(app: &mut App, id: u32, text: &str) {
        let _ = app.update(Msg::Extra(ExtraMsg::Compose(
            id,
            text_editor::Action::Edit(text_editor::Edit::Paste(Arc::new(text.to_owned()))),
        )));
    }

    #[test]
    fn the_plus_menu_offers_recent_dms_not_already_shown() {
        let mut app = app();
        {
            let chat = app.chat.as_mut().unwrap();
            let mut ds = vec![dm("a"), dm("b"), dm("c"), dm("d")];
            for (d, t) in ds.iter_mut().zip([40, 10, 30, 20]) {
                d.last_activity = t;
            }
            ds[3].status = DmStatus::Draft;
            chat.set_dms(ds);
        }
        // Newest first; not the main chat (a); not a draft (d).
        let ids =
            |app: &App| -> Vec<String> { app.beside_dms().into_iter().map(|c| c.0).collect() };
        assert_eq!(ids(&app), vec!["c", "b"]);
        // Picking one opens it beside and closes the menu; it leaves the list.
        app.lane_menu = true;
        let _ = app.update(Msg::Lane(crate::app::LaneMsg::AddDm(ChannelId::new("c"))));
        assert!(!app.lane_menu);
        assert_eq!(extra_navs(&app), vec![nav("c")]);
        assert_eq!(ids(&app), vec!["b"]);
    }

    fn file(name: &str) -> crate::backend::Attachment {
        crate::backend::Attachment {
            id: format!("picked:{name}"),
            name: name.into(),
            size: 1,
            mime: "text/plain".into(),
        }
    }

    /// b beside, with a text, a reply and a file in its field.
    fn written_beside(app: &mut App) -> u32 {
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        type_in(app, id, "draft for b");
        let x = app.extras.get_mut(id).unwrap();
        x.ui.reply_to = Some(crate::backend::MessageId::new("m1"));
        x.ui.attachments.push(file("b"));
        id
    }

    fn b_is_in_the_middle_only(app: &App) {
        assert_eq!(main_of(app), nav("b"));
        assert_eq!(extra_navs(app), vec![]);
        assert_eq!(app.composer.text().trim(), "draft for b");
        assert_eq!(app.reply_to, Some(crate::backend::MessageId::new("m1")));
        assert_eq!(app.attachments, vec![file("b")]);
    }

    #[test]
    fn a_link_to_a_conversation_open_beside_leaves_it_in_one_place() {
        let mut app = app();
        written_beside(&mut app);
        let _ = app.update(Msg::Jump(nav("b")));
        b_is_in_the_middle_only(&app);
    }

    #[test]
    fn going_back_to_a_conversation_open_beside_leaves_it_in_one_place() {
        let mut app = app();
        let _ = app.update(Msg::SelectDm(ChannelId::new("b")));
        let _ = app.update(Msg::SelectDm(ChannelId::new("a")));
        written_beside(&mut app);
        let _ = app.update(Msg::NavBack);
        b_is_in_the_middle_only(&app);
    }

    #[test]
    fn open_as_main_chat_takes_reply_and_files_along_both_ways() {
        let mut app = app();
        let id = written_beside(&mut app);
        app.reply_to = Some(crate::backend::MessageId::new("m0"));
        app.attachments.push(file("a"));
        let _ = app.update(Msg::Extra(ExtraMsg::MakeMain(id)));
        assert_eq!(app.reply_to, Some(crate::backend::MessageId::new("m1")));
        assert_eq!(app.attachments, vec![file("b")]);
        let old = app.extras.get(id).unwrap();
        assert_eq!(old.nav, nav("a"));
        assert_eq!(old.ui.reply_to, Some(crate::backend::MessageId::new("m0")));
        assert_eq!(old.ui.attachments, vec![file("a")]);
    }

    #[test]
    fn a_saved_conversation_that_is_in_the_middle_is_not_brought_back_beside_it() {
        let mut app = app();
        app.pending_extras = vec![SavedExtra {
            id: 3,
            community: None,
            channel: "a".into(),
            collapsed: false,
        }];
        let _ = app.update(Msg::Tick);
        assert_eq!(extra_navs(&app), vec![]);
    }

    #[test]
    fn a_file_that_is_read_late_goes_to_the_conversation_it_was_picked_in() {
        let mut app = app();
        let id = written_beside(&mut app);
        app.uploading = 1;
        let _ = app.update(Msg::Extra(ExtraMsg::MakeMain(id)));
        // Picked in a, which now stands beside.
        let _ = app.update(Msg::Uploaded(nav("a"), Ok(file("late"))));
        assert_eq!(app.attachments, vec![file("b")]);
        assert_eq!(
            app.extras.get(id).unwrap().ui.attachments,
            vec![file("late")]
        );
        assert_eq!(app.extras.get(id).unwrap().ui.uploading, 0);
        // Picked in one that is nowhere any more: it goes nowhere else.
        let _ = app.update(Msg::Uploaded(nav("c"), Ok(file("gone"))));
        assert_eq!(app.attachments, vec![file("b")]);
    }

    // S9: the file dialog stays open while the user goes elsewhere.
    #[test]
    fn files_picked_with_the_dialog_open_go_to_the_conversation_it_was_opened_in() {
        let mut app = app();
        let id = written_beside(&mut app);
        app.uploading = 0;
        app.extras.get_mut(id).unwrap().ui.uploading = 0;
        let picked = || {
            Ok(crate::picker::Picked {
                accepted: vec!["late.txt".into()],
                problems: vec![],
            })
        };
        let counts = |app: &App| (app.uploading, app.extras.get(id).map(|x| x.ui.uploading));
        // Opened in a, which stands beside by the time of the choice; and in b, the other way.
        let _ = app.update(Msg::Extra(ExtraMsg::MakeMain(id)));
        let _ = app.update(Msg::AttachPicked(nav("a"), picked()));
        assert_eq!(counts(&app), (0, Some(1)));
        let _ = app.update(Msg::Extra(ExtraMsg::Picked(nav("b"), picked())));
        assert_eq!(counts(&app), (1, Some(1)));
        // In one that is nowhere any more: they are dropped.
        let _ = app.update(Msg::AttachPicked(nav("c"), picked()));
        let _ = app.update(Msg::Extra(ExtraMsg::Picked(nav("c"), picked())));
        assert_eq!(counts(&app), (1, Some(1)));
    }

    #[test]
    fn enter_in_a_dm_lane_sends_like_the_send_button() {
        use iced::keyboard::key::{Named, Physical};
        use iced::keyboard::{Key, Modifiers};
        use iced::widget::text_editor::{Binding, KeyPress, Status};
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        type_in(&mut app, id, "hello there");
        // The key binding the lane's editor uses, with the popup state the view passes it.
        let x = app.extras.get(id).unwrap();
        let popup = x.ui.mention.as_ref().map(|p| p.selected);
        let kp = KeyPress {
            key: Key::Named(Named::Enter),
            modified_key: Key::Named(Named::Enter),
            physical_key: Physical::Unidentified(iced::keyboard::key::NativeCode::Unidentified),
            modifiers: Modifiers::empty(),
            text: None,
            status: Status::Focused { is_hovered: false },
        };
        let keys = crate::view_extras::composer_keys(id);
        let Some(Binding::Custom(m)) = crate::compose_keys::binding(kp, popup, &keys) else {
            panic!("Enter is not a custom binding (popup {popup:?})");
        };
        let _ = app.update(m);
        let chat = app.chat.as_ref().unwrap();
        let t = chat
            .timeline(&ChannelId::new("b"))
            .expect("a timeline for b");
        assert!(t.messages.iter().any(|m| m.content == "hello there"));
        assert_eq!(app.extras.get(id).unwrap().ui.draft.text().trim(), "");
    }

    #[test]
    fn open_beside_adds_an_extra_lane_and_the_main_chat_stays() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        assert_eq!(main_of(&app), nav("a"));
        assert_eq!(extra_navs(&app), vec![nav("b")]);
        let _ = app.update(Msg::OpenBeside(nav("c")));
        // New extras at the right end.
        assert_eq!(extra_navs(&app), vec![nav("b"), nav("c")]);
    }

    /// M11: stored, the answer lost, and the channel opened before the second try.
    #[test]
    fn a_message_stored_before_its_channel_opened_is_not_given_back() {
        let mut app = app();
        let channel = app.chat.as_ref().unwrap().current_channel().cloned();
        let channel = channel.unwrap();
        app.composer = text_editor::Content::with_text("for us only");
        let _ = app.update(Msg::Submit);
        let timeline = |app: &App| {
            let chat = app.chat.as_ref().unwrap();
            chat.timeline(&channel).unwrap().messages.clone()
        };
        let mut stored = timeline(&app).pop().unwrap();
        let client_id = std::mem::replace(&mut stored.id, MessageId::new("stored"));
        let _ = app.update(Msg::SendDone {
            channel: channel.clone(),
            client_id: client_id.clone(),
            result: Err(crate::backend::BackendError(
                crate::backend::CHANNEL_OPENED.into(),
            )),
        });
        let _ = app.update(Msg::OpenedSend {
            channel: channel.clone(),
            client_id: client_id.clone(),
            found: Ok(Some(stored)),
        });
        assert_eq!(app.composer.text().trim(), "");
        let messages = timeline(&app);
        assert!(messages.iter().any(|m| m.id.0 == "stored"));
        assert!(!messages.iter().any(|m| m.id == client_id));
    }

    /// Nothing was sent because the channel is no longer private: the user is told, and has the
    /// text back to send it knowingly.
    #[test]
    fn a_message_for_a_channel_that_opened_comes_back_into_the_box() {
        let opened = || crate::backend::BackendError(crate::backend::CHANNEL_OPENED.into());
        let mut app = app();
        let channel = app.chat.as_ref().unwrap().current_channel().cloned();
        let channel = channel.unwrap();
        let last = |app: &App| {
            let chat = app.chat.as_ref().unwrap();
            chat.timeline(&channel).unwrap().messages.last().cloned()
        };
        // One that was sent before.
        app.composer = text_editor::Content::with_text("old");
        let _ = app.update(Msg::Submit);
        let mut old = last(&app).unwrap();
        let client_id = std::mem::replace(&mut old.id, MessageId::new("sent"));
        let _ = app.update(Msg::SendDone {
            channel: channel.clone(),
            client_id,
            result: Ok(old),
        });
        app.composer = text_editor::Content::with_text("for us only");
        let _ = app.update(Msg::Submit);
        assert_eq!(app.composer.text().trim(), "");
        let sent = last(&app).unwrap();
        assert_eq!(sent.content, "for us only");
        let _ = app.update(Msg::SendDone {
            channel: channel.clone(),
            client_id: sent.id.clone(),
            result: Err(opened()),
        });
        // First it is looked up: an earlier try may have stored it.
        assert_eq!(app.composer.text().trim(), "");
        let _ = app.update(Msg::OpenedSend {
            channel: channel.clone(),
            client_id: sent.id.clone(),
            found: Ok(None),
        });
        assert_eq!(app.composer.text().trim(), "for us only");
        assert_ne!(last(&app).map(|m| m.id), Some(sent.id));
        assert!(app.toast.is_some());

        // An edit: the old text is shown again, and the new one is in the box.
        let old = last(&app).unwrap();
        app.composer = text_editor::Content::new();
        let _ = app.dispatch_edit(channel.clone(), old.id.clone(), "changed".into());
        assert_eq!(last(&app).unwrap().content, "changed");
        let _ = app.update(Msg::EditDone {
            channel: channel.clone(),
            id: old.id.clone(),
            before: Some(old.content.clone()),
            content: "changed".into(),
            result: Err(opened()),
        });
        assert_eq!(last(&app).unwrap().content, old.content);
        assert_eq!(app.composer.text().trim(), "changed");
        assert_eq!(app.editing, Some(old.id));
    }

    #[test]
    fn ctrl_click_and_plain_click_on_the_sidebar() {
        let mut app = app();
        let _ = app.update(Msg::Modifiers {
            ctrl: true,
            shift: false,
        });
        let _ = app.update(Msg::SelectDm(ChannelId::new("b")));
        assert_eq!(main_of(&app), nav("a"));
        assert_eq!(extra_navs(&app), vec![nav("b")]);
        let _ = app.update(Msg::Modifiers {
            ctrl: false,
            shift: false,
        });
        let _ = app.update(Msg::SelectDm(ChannelId::new("c")));
        assert_eq!(main_of(&app), nav("c"));
        assert_eq!(extra_navs(&app), vec![nav("b")]);
    }

    #[test]
    fn a_conversation_already_open_is_jumped_to_not_copied() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        let _ = app.update(Msg::Lane(LaneMsg::Collapse(Lane::Extra(id))));
        assert!(app.lanes.extras()[0].1);
        // Opening it again, or clicking it, unfolds it: no second lane.
        let _ = app.update(Msg::OpenBeside(nav("b")));
        assert_eq!(app.lanes.extras(), vec![(id, false)]);
        // Ctrl+click on it jumps to the lane too.
        let _ = app.update(Msg::Lane(LaneMsg::Collapse(Lane::Extra(id))));
        let _ = app.update(Msg::Modifiers {
            ctrl: true,
            shift: false,
        });
        let _ = app.update(Msg::SelectDm(ChannelId::new("b")));
        let _ = app.update(Msg::Modifiers {
            ctrl: false,
            shift: false,
        });
        assert_eq!(app.lanes.extras(), vec![(id, false)]);
        assert_eq!(main_of(&app), nav("a"));
        // A plain click in the sidebar makes it the main chat, swapping with the main chat.
        let _ = app.update(Msg::SelectDm(ChannelId::new("b")));
        assert_eq!(main_of(&app), nav("b"));
        assert_eq!(extra_navs(&app), vec![nav("a")]);
        let _ = app.update(Msg::SelectDm(ChannelId::new("a")));
        assert_eq!(main_of(&app), nav("a"));
        assert_eq!(extra_navs(&app), vec![nav("b")]);
        // The main chat opened beside itself does nothing.
        let _ = app.update(Msg::OpenBeside(nav("a")));
        assert_eq!(app.lanes.extras().len(), 1);
    }

    #[test]
    fn make_main_swaps_the_extra_with_the_main_chat() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let _ = app.update(Msg::OpenBeside(nav("c")));
        let first = app.lanes.extras()[0].0;
        type_in(&mut app, first, "draft for b");
        let _ = app.update(Msg::Extra(ExtraMsg::MakeMain(first)));
        assert_eq!(main_of(&app), nav("b"));
        // The old main took the lane's place, the order is kept.
        assert_eq!(extra_navs(&app), vec![nav("a"), nav("c")]);
        // The drafts moved with their conversations.
        assert_eq!(app.composer.text().trim(), "draft for b");
    }

    #[test]
    fn the_side_lanes_follow_the_new_main_chat() {
        let mut app = app();
        let _ = app.update(crate::expressions::ExprMsg::TogglePins.into());
        assert!(app.lanes.is_open(Lane::Pins));
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        let _ = app.update(Msg::Extra(ExtraMsg::MakeMain(id)));
        // b never had pins open; the extra lane stays.
        assert!(!app.lanes.is_open(Lane::Pins));
        assert_eq!(app.lanes.extras().len(), 1);
        let _ = app.update(Msg::Extra(ExtraMsg::MakeMain(app.lanes.extras()[0].0)));
        assert!(app.lanes.is_open(Lane::Pins));
    }

    #[test]
    fn closing_an_extra_forgets_it() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        let _ = app.update(Msg::Lane(LaneMsg::Close(Lane::Extra(id))));
        assert!(app.lanes.extras().is_empty() && app.extras.list.is_empty());
        // Opening it again is a fresh lane.
        let _ = app.update(Msg::OpenBeside(nav("b")));
        assert_eq!(app.lanes.extras().len(), 1);
    }

    #[test]
    fn each_lane_has_its_own_draft_and_a_send_goes_to_its_conversation() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let _ = app.update(Msg::OpenBeside(nav("c")));
        let ids: Vec<u32> = app.lanes.extras().iter().map(|e| e.0).collect();
        type_in(&mut app, ids[0], "for b");
        type_in(&mut app, ids[1], "for c");
        assert!(app.composer.text().trim().is_empty());
        assert_eq!(
            app.extras.get(ids[0]).unwrap().ui.draft.text().trim(),
            "for b"
        );
        assert_eq!(
            app.extras.get(ids[1]).unwrap().ui.draft.text().trim(),
            "for c"
        );
        let _ = app.update(Msg::Extra(ExtraMsg::Send(ids[0])));
        let chat = app.chat.as_ref().unwrap();
        let sent = &chat.timeline(&ChannelId::new("b")).unwrap().messages;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].content.trim(), "for b");
        assert!(
            chat.timeline(&ChannelId::new("c"))
                .is_none_or(|t| t.messages.is_empty())
        );
        // Only the sent lane's draft was cleared.
        assert!(
            app.extras
                .get(ids[0])
                .unwrap()
                .ui
                .draft
                .text()
                .trim()
                .is_empty()
        );
        assert_eq!(
            app.extras.get(ids[1]).unwrap().ui.draft.text().trim(),
            "for c"
        );
    }

    fn ada() -> crate::backend::User {
        crate::backend::User {
            id: UserId::new("u-ada"),
            name: "Ada".into(),
            handle: "ada@harmony.example".into(),
            presence: crate::backend::Presence::Online,
            status: crate::status::UserStatus::default(),
            avatar: None,
            bot: false,
            persona: None,
        }
    }

    #[test]
    fn each_extra_has_its_own_mention_popup_for_its_own_people() {
        let mut app = app();
        let mut b = dm("b");
        b.participants = vec![ada()];
        app.chat
            .as_mut()
            .unwrap()
            .set_dms(vec![dm("a"), b, dm("c")]);
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        type_in(&mut app, id, "hi @ad");
        let pop = app.extras.get(id).unwrap().ui.mention.as_ref().unwrap();
        assert_eq!(pop.candidates[0].name, "Ada");
        assert!(app.mention.is_none(), "the main composer has none");
        let _ = app.update(Msg::Extra(ExtraMsg::MentionPickFocused(0)));
        let x = app.extras.get(id).unwrap();
        assert!(x.ui.mention.is_none());
        assert_eq!(x.ui.draft.text().trim(), "hi @Ada");
        // Sending resolves the mention against the lane's conversation, not the main chat's.
        let _ = app.update(Msg::Extra(ExtraMsg::Send(id)));
        let chat = app.chat.as_ref().unwrap();
        let t = chat.timeline(&ChannelId::new("b")).unwrap();
        assert!(
            t.messages[0].content.contains("<@u-ada>"),
            "{}",
            t.messages[0].content
        );
    }

    fn mine<'a>(app: &'a mut App, channel: &ChannelId) -> &'a mut crate::state::Timeline {
        app.chat.as_mut().unwrap().timeline_mut(channel).unwrap()
    }

    #[test]
    fn arrow_up_edits_ones_own_last_message_and_escape_empties_the_field() {
        let mut app = app();
        app.composer = text_editor::Content::with_text("first");
        let _ = app.update(Msg::Submit);
        app.composer = text_editor::Content::with_text("second");
        let _ = app.update(Msg::Submit);
        let channel = app
            .chat
            .as_ref()
            .unwrap()
            .current_channel()
            .cloned()
            .unwrap();
        let last = {
            let t = mine(&mut app, &channel);
            for m in &mut t.messages {
                m.delivery = crate::backend::Delivery::Sent;
            }
            t.messages.last().unwrap().id.clone()
        };
        // With a file attached nothing changes.
        app.attachments.push(crate::backend::Attachment {
            id: String::new(),
            name: "a.txt".into(),
            size: 1,
            mime: "text/plain".into(),
        });
        let _ = app.update(Msg::EditLast);
        assert!(app.editing.is_none());
        app.attachments.clear();
        // Nor while newer messages are not loaded.
        mine(&mut app, &channel).has_newer = true;
        let _ = app.update(Msg::EditLast);
        assert!(app.editing.is_none());
        mine(&mut app, &channel).has_newer = false;
        // A last message that cannot be edited gives nothing, not the one before it.
        mine(&mut app, &channel)
            .messages
            .last_mut()
            .unwrap()
            .sticker = Some("s".into());
        let _ = app.update(Msg::EditLast);
        assert!(app.editing.is_none());
        mine(&mut app, &channel)
            .messages
            .last_mut()
            .unwrap()
            .sticker = None;
        let _ = app.update(Msg::EditLast);
        assert_eq!(app.editing, Some(last));
        assert_eq!(app.composer.text().trim(), "second");
        let _ = app.update(Msg::CancelCompose);
        assert!(app.editing.is_none() && app.composer.text().trim().is_empty());
    }

    #[test]
    fn arrow_up_edits_in_the_lane_it_was_pressed_in() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        type_in(&mut app, id, "first");
        let _ = app.update(Msg::Extra(ExtraMsg::Send(id)));
        let chat = app.chat.as_mut().unwrap();
        let t = chat.timeline_mut(&ChannelId::new("b")).unwrap();
        t.messages[0].delivery = crate::backend::Delivery::Sent;
        let mid = t.messages[0].id.clone();
        let _ = app.update(Msg::Extra(ExtraMsg::EditLast(id)));
        let x = app.extras.get(id).unwrap();
        assert_eq!(x.ui.editing, Some(mid));
        assert_eq!(x.ui.draft.text().trim(), "first");
        assert!(app.editing.is_none() && app.composer.text().trim().is_empty());
        let _ = app.update(Msg::Extra(ExtraMsg::Cancel(id)));
        let x = app.extras.get(id).unwrap();
        assert!(x.ui.editing.is_none() && x.ui.draft.text().trim().is_empty());
    }

    #[test]
    fn a_message_is_edited_in_its_lane_and_the_main_composer_is_left_alone() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        type_in(&mut app, id, "first");
        let _ = app.update(Msg::Extra(ExtraMsg::Send(id)));
        let mid = {
            let t = app
                .chat
                .as_ref()
                .unwrap()
                .timeline(&ChannelId::new("b"))
                .unwrap();
            t.messages[0].id.clone()
        };
        let _ = app.update(Msg::Extra(ExtraMsg::Edit(id, mid.clone())));
        let x = app.extras.get(id).unwrap();
        assert_eq!(x.ui.editing, Some(mid));
        assert_eq!(x.ui.draft.text().trim(), "first");
        assert!(app.editing.is_none() && app.composer.text().trim().is_empty());
        let _ = app.update(Msg::Extra(ExtraMsg::Compose(
            id,
            text_editor::Action::Edit(text_editor::Edit::Paste(Arc::new(" again".into()))),
        )));
        let _ = app.update(Msg::Extra(ExtraMsg::Send(id)));
        let t = app
            .chat
            .as_ref()
            .unwrap()
            .timeline(&ChannelId::new("b"))
            .unwrap();
        assert_eq!(t.messages.len(), 1, "an edit, not a new message");
        assert_eq!(t.messages[0].content.trim(), "first again");
        let x = app.extras.get(id).unwrap();
        assert!(x.ui.editing.is_none() && x.ui.draft.text().trim().is_empty());
    }

    #[test]
    fn escape_in_an_extra_cancels_an_edit_and_clears_the_draft() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        type_in(&mut app, id, "text");
        let _ = app.update(Msg::Extra(ExtraMsg::Send(id)));
        let mid = app
            .chat
            .as_ref()
            .unwrap()
            .timeline(&ChannelId::new("b"))
            .unwrap()
            .messages[0]
            .id
            .clone();
        let _ = app.update(Msg::Extra(ExtraMsg::Edit(id, mid)));
        let _ = app.update(Msg::Extra(ExtraMsg::Cancel(id)));
        let x = app.extras.get(id).unwrap();
        assert!(x.ui.editing.is_none() && x.ui.draft.text().trim().is_empty());
    }

    #[test]
    fn a_dropped_file_goes_to_the_lane_under_the_pointer() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let _ = app.update(Msg::OpenBeside(nav("c")));
        let ids: Vec<u32> = app.lanes.extras().iter().map(|e| e.0).collect();
        app.screen = Screen::Main;
        let _ = app.update(Msg::Extra(ExtraMsg::Hover(ids[1], true)));
        let _ = app.update(Msg::FileDropped("/tmp/a.png".into()));
        assert_eq!(app.extras.get(ids[1]).unwrap().ui.uploading, 1);
        assert_eq!(app.extras.get(ids[0]).unwrap().ui.uploading, 0);
        assert_eq!(app.uploading, 0);
        // Leaving the lane sends the next drop to the main chat; a stale leave changes nothing.
        let _ = app.update(Msg::Extra(ExtraMsg::Hover(ids[0], false)));
        assert_eq!(app.extras.hover, Some(ids[1]));
        let _ = app.update(Msg::Extra(ExtraMsg::Hover(ids[1], false)));
        let _ = app.update(Msg::FileDropped("/tmp/b.png".into()));
        assert_eq!(app.uploading, 1);
    }

    #[test]
    fn typing_in_an_extra_sends_a_notice_for_its_channel_at_most_now_and_then() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        assert_eq!(app.typing_notice(id), None, "nothing typed");
        type_in(&mut app, id, "x");
        // The notice of the first keystroke already went out, so the next is held back.
        assert_eq!(app.typing_notice(id), None);
        app.chat.as_mut().unwrap().prune_typing(0);
        let mut fresh = crate::state::Chat::new(crate::mock::seed_user());
        fresh.set_dms(vec![dm("a"), dm("b")]);
        app.chat = Some(fresh);
        assert_eq!(app.typing_notice(id), Some(ChannelId::new("b")));
    }

    #[test]
    fn jumping_to_an_open_lane_flashes_it() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        assert!(app.extras.flash.is_none());
        let _ = app.update(Msg::OpenBeside(nav("b")));
        assert_eq!(app.extras.flash.map(|f| f.0), Some(id));
    }

    #[test]
    fn the_emoji_picker_opens_at_the_composer_it_was_asked_from() {
        use crate::expressions::PickTarget as P;
        use crate::view_expressions::picker_belongs_to as at;
        assert!(at(&P::Composer, None) && at(&P::Thread, None));
        assert!(at(&P::React(crate::backend::MessageId::new("m")), None));
        assert!(!at(&P::Extra(1), None));
        assert!(at(&P::Extra(1), Some(1)));
        assert!(!at(&P::Extra(1), Some(2)) && !at(&P::Composer, Some(1)));
    }

    #[test]
    fn only_unfolded_extras_are_read() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let id = app.lanes.extras()[0].0;
        let b = ChannelId::new("b");
        let incoming = |app: &mut App, mid: &str| {
            let m = crate::backend::Message {
                dropped_pictures: vec![],
                emoji_pictures: vec![],
                id: mid.into(),
                channel: ChannelId::new("b"),
                author: crate::backend::UserId::new("someone"),
                content: "hi".into(),
                timestamp: 1,
                edited: false,
                reply_to: None,
                reactions: vec![],
                attachments: vec![],
                delivery: crate::backend::Delivery::Sent,
                device: None,
                sticker: None,
                thread: None,
                webhook: None,
                command: None,
            };
            let _ = app.update(Msg::Event(crate::backend::Event::MessageNew(m)));
        };
        // Unfolded: read, no unread count.
        let _ = app.update(Msg::Page {
            channel: b.clone(),
            older: false,
            result: Ok(crate::backend::MessagePage {
                messages: vec![],
                has_more: false,
            }),
        });
        incoming(&mut app, "m1");
        assert_eq!(app.chat.as_ref().unwrap().dm(&b).unwrap().unread, 0);
        // Folded: unread grows and the strip shows the dot.
        let _ = app.update(Msg::Lane(LaneMsg::Collapse(Lane::Extra(id))));
        incoming(&mut app, "m2");
        assert_eq!(app.chat.as_ref().unwrap().dm(&b).unwrap().unread, 1);
        assert!(app.chat.as_ref().unwrap().has_news(&b));
        // Unfolded again: cleared.
        let _ = app.update(Msg::Lane(LaneMsg::Expand(Lane::Extra(id))));
        assert_eq!(app.chat.as_ref().unwrap().dm(&b).unwrap().unread, 0);
    }

    #[test]
    fn extras_are_saved_and_restored_and_missing_ones_dropped() {
        let mut app = app();
        let _ = app.update(Msg::OpenBeside(nav("b")));
        let _ = app.update(Msg::OpenBeside(nav("c")));
        let first = app.lanes.extras()[0].0;
        let _ = app.update(Msg::Lane(LaneMsg::Collapse(Lane::Extra(first))));
        let saved = app.lane_memory.extras.clone();
        assert_eq!(saved.len(), 2);
        assert!(saved[0].collapsed && !saved[1].collapsed);
        // A new start: the saved lanes come back once the DMs are known; "gone" is dropped.
        let mut again = self::app();
        again.lane_memory.extras.clear();
        again.lanes = crate::lanes::Lanes::default();
        again.extras = crate::extras::Extras::default();
        let mut gone = saved[1].clone();
        gone.channel = "gone".into();
        gone.id = 9;
        again.pending_extras = vec![saved[0].clone(), gone];
        let _ = again.update(Msg::Tick);
        assert_eq!(extra_navs(&again), vec![nav("b")]);
        assert_eq!(again.lanes.extras(), vec![(saved[0].id, true)]);
        assert!(again.pending_extras.is_empty());
        assert_eq!(again.lane_memory.extras.len(), 1);
    }

    /// The main chat is a community channel (the nav alone is enough for the lane rules).
    fn channel_main(app: &mut App) -> Nav {
        let n = Nav::Channel(crate::backend::CommunityId::new("g"), ChannelId::new("ch"));
        app.chat.as_mut().unwrap().nav = n.clone();
        n
    }

    fn block<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn a_dm_opened_from_a_channel_opens_beside_it_and_never_twice() {
        let mut app = app();
        let main = channel_main(&mut app);
        let _ = app.update(Msg::DmOpened(Ok(dm("d"))));
        assert_eq!(main_of(&app), main);
        assert_eq!(extra_navs(&app), vec![nav("d")]);
        let _ = app.update(Msg::DmOpened(Ok(dm("d"))));
        assert_eq!(extra_navs(&app), vec![nav("d")]);
    }

    #[test]
    fn a_dm_opened_on_the_dm_screen_becomes_the_main_chat() {
        let mut app = app();
        let _ = app.update(Msg::DmOpened(Ok(dm("d"))));
        assert_eq!(main_of(&app), nav("d"));
        assert!(extra_navs(&app).is_empty());
    }

    #[test]
    fn jumping_to_a_dm_from_a_channel_opens_it_beside() {
        let mut app = app();
        let main = channel_main(&mut app);
        let _ = app.update(Msg::Jump(nav("b")));
        assert_eq!(main_of(&app), main);
        assert_eq!(extra_navs(&app), vec![nav("b")]);
    }

    #[test]
    fn the_switcher_opens_a_dm_beside_a_channel() {
        let mut app = app();
        let main = channel_main(&mut app);
        app.dialog = Some(Dialog::Switcher {
            query: "b".into(),
            selected: 0,
        });
        let hits = app
            .chat
            .as_ref()
            .unwrap()
            .switcher_results("b")
            .into_iter()
            .map(|h| h.target)
            .collect::<Vec<_>>();
        assert_eq!(hits.first(), Some(&nav("b")), "{hits:?}");
        let _ = app.update(Msg::DialogSubmit);
        assert_eq!(main_of(&app), main);
        assert_eq!(extra_navs(&app), vec![nav("b")]);
    }

    /// A channel main with a draft DM (someone new) in a lane.
    fn draft_lane() -> (App, u32, Nav) {
        let mut app = app();
        let main = channel_main(&mut app);
        let backend = Arc::clone(&app.backend);
        let draft = block(backend.open_dm(vec![UserId::new("u-farid")])).unwrap();
        assert_eq!(draft.status, DmStatus::Draft);
        let draft_nav = Nav::Dm(draft.id.clone());
        let _ = app.update(Msg::DmOpened(Ok(draft)));
        assert_eq!(extra_navs(&app), vec![draft_nav]);
        let id = app.lanes.extras()[0].0;
        (app, id, main)
    }

    #[test]
    fn a_draft_lane_sends_its_first_message_and_then_shows_the_real_dm() {
        let (mut app, id, main) = draft_lane();
        type_in(&mut app, id, "hello farid");
        let _ = app.update(Msg::Extra(ExtraMsg::Send(id)));
        assert!(
            app.extras
                .get(id)
                .unwrap()
                .ui
                .draft
                .text()
                .trim()
                .is_empty(),
            "the message is on its way"
        );
        let backend = Arc::clone(&app.backend);
        let real =
            block(backend.send_first_message(UserId::new("u-farid"), "hello farid".into(), None))
                .unwrap();
        let real_nav = Nav::Dm(real.id.clone());
        let _ = app.update(Msg::Extra(ExtraMsg::FirstSent(id, Ok(real))));
        assert_eq!(extra_navs(&app), vec![real_nav]);
        assert_eq!(app.lanes.extras().len(), 1, "the lane is kept");
        assert_eq!(main_of(&app), main, "the main chat is untouched");
        let chat = app.chat.as_ref().unwrap();
        assert!(chat.dms.iter().all(|d| d.status != DmStatus::Draft));
    }

    #[test]
    fn a_draft_lane_takes_no_attachments() {
        let (mut app, id, _) = draft_lane();
        type_in(&mut app, id, "hi");
        app.extras
            .get_mut(id)
            .unwrap()
            .ui
            .attachments
            .push(crate::backend::Attachment {
                id: "f".into(),
                name: "f.txt".into(),
                size: 1,
                mime: "text/plain".into(),
            });
        let _ = app.update(Msg::Extra(ExtraMsg::Send(id)));
        assert_eq!(app.extras.get(id).unwrap().ui.draft.text().trim(), "hi");
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|t| t.0.contains("attachments"))
        );
    }

    #[test]
    fn the_main_composer_first_message_still_replaces_the_main_draft() {
        let mut app = app();
        let backend = Arc::clone(&app.backend);
        let draft = block(backend.open_dm(vec![UserId::new("u-farid")])).unwrap();
        let _ = app.update(Msg::DmOpened(Ok(draft)));
        let real =
            block(backend.send_first_message(UserId::new("u-farid"), "hi".into(), None)).unwrap();
        let _ = app.update(Msg::FirstMessageSent(Ok(real.clone())));
        assert_eq!(main_of(&app), Nav::Dm(real.id));
        assert!(extra_navs(&app).is_empty());
    }
}
