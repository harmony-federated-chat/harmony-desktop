// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Attachments and images: previews, saving, uploads and the image cache.

use harmony_client::chat::Limits;
use std::sync::Arc;

use iced::Task;
use iced::widget::image::Handle;

use crate::backend::{Attachment, BackendError};
use crate::files::{self, Attachable, Preview, Work};
use crate::images::{self};
use crate::picker::{self, PickError};
use crate::state::Effect;
use crate::zoom::{Full, Look, ViewerMsg};

use super::*;
use crate::expressions::EmojiRef;
use crate::refresh::Part;

/// The most emoji and sticker pictures kept (about 630 KB for a large one), and fetched at once.
const EMOJI_KEPT: usize = 200;
const EMOJI_FETCHES: usize = 6;

fn decode_preview(id: String, bytes: Vec<u8>, opened: bool) -> Task<Msg> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || files::thumbnail(&bytes, opened))
                .await
                .map_err(|e| BackendError(e.to_string()))?
                .map_err(BackendError)
        },
        move |r| Msg::PreviewDecoded(id.clone(), r),
    )
}

impl App {
    /// Decodes the open picture at its full size, once its file is here.
    fn open_full(&mut self) -> Task<Msg> {
        let Some(Dialog::Image(a, look)) = &mut self.dialog else {
            return Task::none();
        };
        if !matches!(look.full, Full::Waiting) {
            return Task::none();
        }
        let Some(Handle::Bytes(_, bytes)) = self.files.preview(&a.id).and_then(Preview::full)
        else {
            return Task::none();
        };
        look.full = Full::Decoding;
        let (id, bytes) = (a.id.clone(), bytes.clone());
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    images::decode_limited(&bytes, u32::MAX, images::MAX_OPENED_PIXELS)
                })
                .await
                .map_err(|e| e.to_string())?
            },
            move |r| Msg::Viewer(ViewerMsg::Decoded(id.clone(), r)),
        )
    }

    /// Notes that `part` could not be loaded, to try it again; says so the first time.
    pub(crate) fn load_failed(&mut self, part: Part, what: Option<String>) {
        if self.retries.failed(part, crate::backend::now_ms())
            && let Some(what) = what
        {
            self.toast(what);
        }
    }

    /// Loads again what failed and whose pause is over at `now`.
    pub(crate) fn retry_loads(&mut self, now: crate::backend::Millis) -> Task<Msg> {
        let mut tasks = vec![];
        for part in self.retries.due(now) {
            let Some(chat) = &mut self.chat else {
                break;
            };
            let effect = match part {
                Part::CatchUp(c) => chat.retry_catch_up(&c),
                Part::Thread(c, t) => chat
                    .threads
                    .open
                    .as_ref()
                    .is_some_and(|o| o.id == t)
                    .then_some(Effect::ReloadThread(c, t)),
                Part::Threads(c) => Some(Effect::LoadThreads(c)),
                // One whose server does not answer is loaded when it does.
                Part::Community(g) => (chat.unavailable(&g).is_none()
                    && chat.communities.iter().any(|c| c.id == g))
                .then_some(Effect::LoadCommunity(g)),
                Part::Communities => Some(Effect::ListCommunities),
                Part::Dms => Some(Effect::LoadDms),
                Part::Blocks => {
                    tasks.push(self.load_blocks());
                    None
                }
                // One that is not in view is loaded when it is opened.
                Part::Page(c) => chat.retry_page(&c),
                Part::Rail => {
                    tasks.push(self.call(
                        |b| Box::pin(async move { b.load_rail().await }),
                        Msg::RailLoaded,
                    ));
                    None
                }
                Part::Pins => {
                    tasks.push(self.call(
                        |b| Box::pin(async move { b.load_pinned_channels().await }),
                        Msg::PinnedChannelsLoaded,
                    ));
                    None
                }
            };
            if let Some(effect) = effect {
                tasks.push(self.run_effects(vec![effect]));
            }
        }
        Task::batch(tasks)
    }

    /// What the server of the conversation at `nav` takes.
    pub(crate) fn limits_at(&self, nav: &crate::state::Nav) -> Limits {
        match nav {
            crate::state::Nav::Dm(channel) | crate::state::Nav::Channel(_, channel) => {
                self.backend.file_limits(channel)
            }
            crate::state::Nav::Home => Limits::default(),
        }
    }

    /// Uploads files for the message being written; the limits were checked by the caller for
    /// picked files, and here for dropped ones.
    pub(super) fn attach_paths(&mut self, files: Vec<impl Into<Attachable>>) -> Task<Msg> {
        let mut tasks = vec![];
        let Some(nav) = self.chat.as_ref().map(|c| c.nav.clone()) else {
            return Task::none();
        };
        let limits = self.limits_at(&nav);
        for file in files {
            let file = file.into();
            if let Err(e) = files::may_attach(self.attachments.len(), self.uploading, 0, limits) {
                self.toast(e);
                break;
            }
            self.uploading += 1;
            let nav = nav.clone();
            tasks.push(self.call(
                move |b| Box::pin(file.upload(b, limits)),
                move |r| Msg::Uploaded(nav.clone(), r),
            ));
        }
        Task::batch(tasks)
    }

    /// Files chosen in the dialog go to the conversation it was opened in, wherever that
    /// stands by now; if it is nowhere, they are dropped.
    pub(super) fn picked_for(
        &mut self,
        nav: &crate::state::Nav,
        result: Result<picker::Picked, picker::PickError>,
    ) -> Task<Msg> {
        let picked = match result {
            Ok(picked) => picked,
            Err(e) => {
                self.toast(e.to_string());
                return Task::none();
            }
        };
        for problem in picked.problems {
            self.toast(problem);
        }
        if self.chat.as_ref().is_some_and(|c| &c.nav == nav) {
            self.attach_paths(picked.accepted)
        } else if let Some(id) = self.extras.find(nav) {
            self.attach_extra_paths(id, picked.accepted)
        } else {
            Task::none()
        }
    }

    /// The same for the open thread's composer, which keeps its own pending files.
    pub(crate) fn attach_thread_paths(&mut self, files: Vec<impl Into<Attachable>>) -> Task<Msg> {
        let mut tasks = vec![];
        // A thread is on the server of the channel it is open beside.
        let Some((limits, id)) = self.chat.as_ref().and_then(|c| {
            let open = c.threads.open.as_ref()?;
            Some((self.limits_at(&c.nav), open.id.clone()))
        }) else {
            return Task::none();
        };
        for file in files {
            let file = file.into();
            let ui = &mut self.thread_ui;
            if let Err(e) = files::may_attach(ui.attachments.len(), ui.uploading, 0, limits) {
                self.toast(e);
                break;
            }
            self.thread_ui.uploading += 1;
            self.thread_ui.files_of = Some(id.clone());
            let run = self.thread_ui.files_run;
            tasks.push(self.call(
                move |b| Box::pin(file.upload(b, limits)),
                move |r| crate::threads::ThreadMsg::Uploaded(run, r).into(),
            ));
        }
        Task::batch(tasks)
    }

    /// Asks whether something keeps this device from sending in `channel`.
    fn load_held(&self, channel: ChannelId) -> Task<Msg> {
        let ch = channel.clone();
        self.call(
            move |b| Box::pin(async move { b.held(ch).await }),
            move |r| Msg::HeldLoaded(channel.clone(), r),
        )
    }

    /// [`Self::load_held`] for the chats on screen.
    pub(super) fn load_shown_holds(&self) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        let lanes = self.extras.list.iter().filter_map(|x| x.channel());
        Task::batch(
            (chat.current_channel().into_iter().chain(lanes))
                .map(|channel| self.load_held(channel.clone())),
        )
    }

    /// Turns state-machine effects into backend calls.
    pub(crate) fn run_effects(&self, effects: Vec<Effect>) -> Task<Msg> {
        let held = |fx: &Effect| {
            self.chat.as_ref().is_some_and(|c| c.holds_back(fx)) || self.wait_for_eyes(fx)
        };
        Task::batch(
            effects
                .into_iter()
                .filter(|fx| !held(fx))
                .map(|fx| match fx {
                    Effect::LoadMessages { channel, before } => {
                        let older = before.is_some();
                        let ch = channel.clone();
                        self.call(
                            move |b| {
                                Box::pin(
                                    async move { b.load_messages(ch, before, PAGE_SIZE).await },
                                )
                            },
                            move |result| Msg::Page {
                                channel: channel.clone(),
                                older,
                                result,
                            },
                        )
                    }
                    Effect::CatchUp { channel } => {
                        let ch = channel.clone();
                        self.call(
                            move |b| {
                                Box::pin(async move { b.load_messages(ch, None, PAGE_SIZE).await })
                            },
                            move |result| Msg::CaughtUp {
                                channel: channel.clone(),
                                result,
                            },
                        )
                    }
                    Effect::LoadCommunity(id) => {
                        let asked = id.clone();
                        self.call(
                            move |b| Box::pin(async move { b.community_detail(id).await }),
                            move |r| match r {
                                Err(e) => Msg::DetailFailed(asked.clone(), e),
                                ok => Msg::DetailLoaded(ok, false),
                            },
                        )
                    }
                    Effect::ListCommunities => self.call(
                        |b| {
                            Box::pin(async move {
                                let list = b.list_communities().await?;
                                Ok((list, b.unavailable_hosts()))
                            })
                        },
                        Msg::Listed,
                    ),
                    Effect::LoadDms => Task::batch([
                        self.call(
                            |b| Box::pin(async move { b.list_dms().await }),
                            Msg::DmsLoaded,
                        ),
                        self.call(
                            |b| Box::pin(async move { b.list_dm_requests().await }),
                            Msg::RequestsLoaded,
                        ),
                    ]),
                    Effect::LoadReceipts { channel } => Task::batch([
                        self.call(
                            {
                                let channel = channel.clone();
                                move |b| {
                                    Box::pin(async move { b.load_read_receipts(channel).await })
                                }
                            },
                            move |r| Msg::ReceiptsLoaded(channel.clone(), r),
                        ),
                        self.call(
                            |b| Box::pin(async move { b.receipt_settings().await }),
                            Msg::ReceiptSettingsLoaded,
                        ),
                    ]),
                    Effect::LoadNotifications => self.load_notifications(),
                    Effect::LoadPeople(channel) => {
                        let ch = channel.clone();
                        self.call(
                            move |b| Box::pin(async move { b.people_changes(ch).await }),
                            move |r| Msg::PeopleChangesLoaded(channel.clone(), r),
                        )
                    }
                    Effect::LoadRequestTexts(channel) => {
                        let ch = channel.clone();
                        self.call(
                            move |b| Box::pin(async move { b.request_texts(ch).await }),
                            move |r| Msg::RequestTextsLoaded(channel.clone(), r),
                        )
                    }
                    Effect::LoadHeld(channel) => self.load_held(channel),
                    Effect::LoadPins(channel) => {
                        let ch = channel.clone();
                        self.call(
                            move |b| Box::pin(async move { b.pins(ch).await }),
                            move |r| {
                                crate::expressions::ExprMsg::PinsLoaded(channel.clone(), r).into()
                            },
                        )
                    }
                    Effect::LoadThreads(channel) => {
                        let ch = channel.clone();
                        self.call(
                            move |b| Box::pin(async move { b.threads(ch, None).await }),
                            move |r| crate::threads::ThreadMsg::Listed(channel.clone(), r).into(),
                        )
                    }
                    Effect::ReloadThread(channel, id) => {
                        let tid = id.clone();
                        self.call(
                            move |b| {
                                Box::pin(async move { b.thread_messages(channel, id, None).await })
                            },
                            move |r| crate::threads::ThreadMsg::Loaded(tid.clone(), r).into(),
                        )
                    }
                    Effect::OpenThread(channel, id) => {
                        Task::done(crate::threads::ThreadMsg::Reopen(channel, id).into())
                    }
                    Effect::MarkThreadRead {
                        channel,
                        thread,
                        up_to,
                    } => self.call(
                        move |b| {
                            Box::pin(
                                async move { b.mark_thread_read(channel, thread, up_to).await },
                            )
                        },
                        Msg::Ignored,
                    ),
                    Effect::MarkRead { channel, up_to } => self.call(
                        move |b| Box::pin(async move { b.mark_read(channel, up_to).await }),
                        Msg::Ignored,
                    ),
                }),
        )
    }

    /// Starts fetching the images in the open channel that have no preview yet.
    pub(crate) fn fetch_previews(&mut self) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        let Some(channel) = chat.current_channel() else {
            return Task::none();
        };
        let Some(tl) = chat.timeline(channel) else {
            return Task::none();
        };
        // The open thread's messages count too.
        let mut messages = tl.messages.clone();
        if let Some(open) = &chat.threads.open {
            messages.extend(open.messages.iter().cloned());
        }
        self.files.viewing(&channel.to_string());
        self.invites.viewing(channel);
        let wanted = self.files.start_previews(&messages);
        Task::batch(wanted.into_iter().map(|a| self.fetch_image(a, false)))
    }

    pub(super) fn fetch_image(&self, a: Attachment, opened: bool) -> Task<Msg> {
        let id = a.id.clone();
        self.call(
            move |b| {
                Box::pin(async move {
                    let bytes = b.download_attachment(a).await?;
                    tokio::task::spawn_blocking(move || files::picture(bytes, opened))
                        .await
                        .map_err(|e| BackendError(e.to_string()))?
                        .map_err(BackendError)
                })
            },
            move |r| Msg::PreviewLoaded(id.clone(), r),
        )
    }

    /// Does what a preview needs: fetching it, or decoding the file that is held.
    fn preview_work(&self, a: &Attachment, work: Work) -> Task<Msg> {
        match work {
            Work::Nothing => Task::none(),
            Work::Fetch => self.fetch_image(a.clone(), true),
            Work::Decode(bytes, opened) => decode_preview(a.id.clone(), bytes, opened),
        }
    }

    /// Starts fetching the pictures in view that are not loaded yet.
    pub(super) fn fetch_images(&mut self) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        let mut wanted = chat.wanted_images();
        wanted.extend(self.profile_images());
        wanted.extend(self.own_images().into_iter().map(|id| (None, id)));
        wanted.extend(self.account.admin.images());
        if let Some(Dialog::Profile(page)) = &self.dialog
            && let (Some(g), Some(v)) = (&page.scope.community, &page.view)
            && let Some(id) = chat.detail(g).and_then(|d| d.community.banner.clone())
        {
            let _ = v;
            wanted.push((Some(g.clone()), id));
        }
        let mut tasks = vec![];
        for (scope, id) in wanted {
            if !self.images.request(&id) {
                continue;
            }
            let backend = Arc::clone(&self.backend);
            let key = id.clone();
            tasks.push(Task::perform(
                async move {
                    let bytes = backend.load_image(scope, id).await.map_err(|e| e.0)?;
                    tokio::task::spawn_blocking(move || images::decode_picture(&bytes))
                        .await
                        .map_err(|e| e.to_string())?
                },
                move |r| Msg::ImageLoaded(key.clone(), r),
            ));
        }
        tasks.extend(self.fetch_expressions());
        Task::batch(tasks)
    }

    /// The same for emoji and stickers, which are many: a few at a time, and only so many are
    /// kept.
    fn fetch_expressions(&mut self) -> Vec<Task<Msg>> {
        // Others' emoji are read from what was sent along; own ones come from their community.
        let own = self.expression_images().into_iter();
        let mut wanted: Vec<_> = own.map(|(g, id)| (id.clone(), Err((g, id)))).collect();
        for r in self.emoji_refs() {
            let key = r.key();
            match r {
                EmojiRef::Community(g, id) | EmojiRef::Status(g, id) => {
                    wanted.push((key, Err((Some(g), id))));
                }
                sent @ EmojiRef::Sent { .. } => wanted.push((key, Ok(sent))),
            }
        }
        self.images
            .want_emoji(wanted.iter().map(|(k, _)| k.as_str()));
        self.images.evict_emoji(EMOJI_KEPT);
        let mut loading = self.images.emoji_loading();
        let mut tasks = vec![];
        for (key, from) in wanted {
            if loading >= EMOJI_FETCHES {
                break;
            }
            let ask = match &from {
                Ok(r) => self.images.request_from(&key, r.attempt()),
                Err(_) => self.images.request(&key),
            };
            if !ask {
                continue;
            }
            loading += 1;
            let backend = Arc::clone(&self.backend);
            tasks.push(Task::perform(
                async move {
                    let bytes = match from {
                        Ok(EmojiRef::Sent {
                            channel,
                            id,
                            pictures,
                        }) => backend.emoji_image(channel, id, pictures).await,
                        Ok(EmojiRef::Community(g, id) | EmojiRef::Status(g, id)) => {
                            backend.load_image(Some(g), id).await
                        }
                        Err((scope, id)) => backend.load_image(scope, id).await,
                    }
                    .map_err(|e| e.0)?;
                    tokio::task::spawn_blocking(move || images::decode_picture(&bytes))
                        .await
                        .map_err(|e| e.to_string())?
                },
                move |r| Msg::ImageLoaded(key.clone(), r),
            ));
        }
        tasks
    }

    // The arms are as they were before the split; with the `_ => {}` fallthrough clippy would
    // like the inner `if` as a guard.
    #[allow(clippy::collapsible_match)]
    pub(super) fn update_attachments(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::ImageLoaded(id, result) => {
                if let Err(e) = &result {
                    eprintln!("harmony-desktop: picture {id} could not be loaded: {e}");
                }
                self.images.loaded(&id, result);
            }

            Msg::PreviewLoaded(id, result) => {
                self.files.preview_done(&id, result.map_err(|e| e.0));
                return self.open_full();
            }
            Msg::PreviewShown(id) => {
                if let Work::Decode(bytes, opened) = self.files.show(&id) {
                    return decode_preview(id, bytes, opened);
                }
            }
            Msg::PreviewHidden(id) => self.files.hide(&id),
            Msg::PreviewDecoded(id, result) => {
                self.files.decoded(&id, result.map_err(|e| e.0));
            }
            Msg::ViewImage(a) => {
                let work = self.files.start_one(&a);
                let task = self.preview_work(&a, work);
                self.dialog = Some(Dialog::Image(a, Look::default()));
                return Task::batch([task, self.open_full()]);
            }
            Msg::Viewer(msg) => {
                if let Some(Dialog::Image(a, look)) = &mut self.dialog {
                    match msg {
                        ViewerMsg::Decoded(id, result) if id == a.id => look.decoded(result),
                        msg => look.update(&msg),
                    }
                }
            }
            Msg::SaveFile(a) => {
                if self.files.begin_save(&a.id) {
                    let picker = Arc::clone(&self.picker);
                    let name = a.name.clone();
                    return Task::perform(
                        async move {
                            picker::choose_save_path(&*picker, files::downloads_dir(), &name).await
                        },
                        move |r| Msg::SavePathChosen(a.clone(), r),
                    );
                }
            }
            Msg::SavePathChosen(a, chosen) => {
                let id = a.id.clone();
                let target = match chosen {
                    Ok(Some(path)) => Some(path),
                    Ok(None) => {
                        // Cancelled: back to the Save button.
                        self.files.cancel_save(&id);
                        return Task::none();
                    }
                    // No portal: save into Downloads as before, and say why nothing opened.
                    Err(PickError::Unavailable(why)) => {
                        self.toast_as(
                            crate::theme::ToastKind::Info,
                            format!("{why} Saving to the Downloads folder."),
                        );
                        None
                    }
                    Err(e) => {
                        self.toast(format!("Could not save the file: {e}"));
                        self.files.cancel_save(&id);
                        return Task::none();
                    }
                };
                let name = a.name.clone();
                return self.call(
                    move |b| {
                        Box::pin(async move {
                            let bytes = b.download_attachment(a).await?;
                            match target {
                                Some(path) => match tokio::fs::write(&path, &bytes).await {
                                    Ok(()) => {
                                        files::mark_downloaded(&path).await;
                                        Ok(path)
                                    }
                                    Err(e) => Err(format!("Cannot save the file: {e}")),
                                },
                                None => {
                                    files::write_new(&files::downloads_dir(), &name, &bytes).await
                                }
                            }
                            .map_err(BackendError)
                        })
                    },
                    move |r| Msg::Saved(id.clone(), r),
                );
            }
            Msg::Saved(id, result) => {
                match &result {
                    Ok(path) => self.toast_as(
                        crate::theme::ToastKind::Success,
                        format!("Saved to {}", path.display()),
                    ),
                    Err(e) => self.toast(format!("Could not save the file: {e}")),
                }
                self.files.save_done(&id, result.map_err(|e| e.0));
            }
            Msg::OpenFile(path) => {
                if let Err(e) = files::open_file(&path) {
                    self.toast(e);
                }
            }
            Msg::FileDropped(path) => {
                self.drag_ended();
                if let Some(target) = self.drop_target() {
                    return self.drop_files(target, vec![path]);
                }
            }
            Msg::AttachPick => {
                if let Some(nav) = self.chat.as_ref().map(|c| c.nav.clone())
                    && matches!(self.screen, Screen::Main)
                {
                    let picker = Arc::clone(&self.picker);
                    let (attached, uploading) = (self.attachments.len(), self.uploading);
                    let limits = self.limits_at(&nav);
                    return Task::perform(
                        async move {
                            picker::choose_attachments(&*picker, attached, uploading, limits).await
                        },
                        move |r| Msg::AttachPicked(nav.clone(), r),
                    );
                }
            }
            Msg::AttachPicked(nav, result) => return self.picked_for(&nav, result),
            Msg::Uploaded(nav, r) => self.upload_arrived(&nav, r),
            Msg::RemoveAttachment(i) => {
                if i < self.attachments.len() {
                    let removed = self.attachments.remove(i);
                    self.backend.forget_upload(&removed);
                }
            }
            _ => {}
        }
        Task::none()
    }
}

#[cfg(test)]
mod viewer_tests {
    use std::sync::Arc;

    use iced::{Point, Size};

    use super::*;
    use crate::backend::Attachment;
    use crate::images::limit_tests::encoded;
    use crate::mock::MockBackend;

    fn look(app: &App) -> Option<&Look> {
        match &app.dialog {
            Some(Dialog::Image(_, look)) => Some(look),
            _ => None,
        }
    }

    #[test]
    fn the_viewer_gets_every_pixel_zooms_and_lets_go_when_closed() {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let a = Attachment {
            id: "big".to_owned(),
            name: "big.png".to_owned(),
            size: 1000,
            mime: "image/png".to_owned(),
        };
        let bytes = encoded(2400, 1200, image::ImageFormat::Png);
        let _ = app.update(Msg::ViewImage(a));
        let picture = files::picture(bytes.clone(), true).map_err(crate::backend::BackendError);
        let _ = app.update(Msg::PreviewLoaded("big".to_owned(), picture));
        assert!(matches!(look(&app).unwrap().full, Full::Decoding));

        let full = images::decode_limited(&bytes, u32::MAX, images::MAX_OPENED_PIXELS);
        let answer = |id: &str| Msg::Viewer(ViewerMsg::Decoded(id.to_owned(), full.clone()));
        // Another picture's answer, late.
        let _ = app.update(answer("other"));
        assert!(look(&app).unwrap().view().is_none());
        let _ = app.update(answer("big"));
        let _ = app.update(Msg::Viewer(ViewerMsg::Room(Size::new(632.0, 632.0))));
        let fitted = look(&app).unwrap().view().unwrap();
        assert_eq!(fitted.scale, 0.25);
        assert_eq!(look(&app).unwrap().frame().unwrap().picture.width, 2400.0);

        let _ = app.update(Msg::Viewer(ViewerMsg::Zoom(2.0, Point::ORIGIN)));
        assert_eq!(look(&app).unwrap().view().unwrap().scale, 0.5);
        let _ = app.update(Msg::Viewer(ViewerMsg::Zoom(0.1, Point::ORIGIN)));
        assert_eq!(look(&app).unwrap().zoom, None);
        let _ = app.update(Msg::Viewer(ViewerMsg::Toggle(Point::ORIGIN)));
        assert_eq!(look(&app).unwrap().view().unwrap().scale, 1.0);
        let _ = app.update(Msg::Viewer(ViewerMsg::Fit));
        assert_eq!(look(&app).unwrap().view(), Some(fitted));

        let _ = app.update(Msg::Escape);
        assert!(app.dialog.is_none());
    }
}
