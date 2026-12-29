// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Dialogs: opening, input, submitting and the results of every dialog kind.

use std::mem::Discriminant;
use std::path::PathBuf;
use std::sync::Arc;

use iced::Task;
use iced::widget::operation;

use crate::account::AccountMsg;
use crate::picker::{self, PickError};
use crate::state::Effect;

use super::profile::bio_text;
use super::*;

/// Whether the name and description typed in the community settings are what the community has.
pub(crate) fn details_unchanged(
    chat: &Chat,
    g: &CommunityId,
    name: &str,
    description: &str,
) -> bool {
    chat.detail(g).is_none_or(|d| {
        d.community.name == name.trim() && d.community.description == description.trim()
    })
}

impl App {
    /// The words of a copy button for `text`.
    pub(crate) fn copy_label(&self, text: &str) -> &'static str {
        if self.copied.as_deref() == Some(text) {
            "Copied"
        } else {
            "Copy"
        }
    }

    pub(super) fn dialog_submit(&mut self) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        match &mut self.dialog {
            Some(Dialog::Create(f)) if !f.busy => {
                f.busy = true;
                let name = f.a.clone();
                let host = f.other.then(|| f.b.clone());
                // Which identity creates it, if there is a choice.
                let purpose = PersonaFor::Create(name, host);
                self.call(
                    |b| Box::pin(async move { b.personas().await }),
                    move |r| Msg::PersonasFor(purpose.clone(), r),
                )
            }
            Some(Dialog::ChoosePersona {
                purpose,
                selected,
                form,
                ..
            }) if !form.busy => {
                form.busy = true;
                let (purpose, selected) = (purpose.clone(), selected.clone());
                self.run_persona(purpose, selected)
            }
            Some(Dialog::Bio(f)) if !f.busy => {
                f.busy = true;
                let bio = bio_text(&self.bio_editor.text());
                self.save_bio(bio)
            }
            Some(Dialog::EditPersona(pid, f)) if !f.busy => {
                f.busy = true;
                let (pid, name, bio) = (pid.clone(), f.a.clone(), f.b.clone());
                self.call(
                    move |b| Box::pin(async move { b.edit_persona(pid, name, bio).await }),
                    |r| Msg::DialogDone(r.map(|()| DialogOk::Note("Persona saved.".into()))),
                )
            }
            Some(Dialog::NewPersona(None, f)) if !f.busy => {
                let (pid, name) = (f.a.trim().to_ascii_lowercase(), f.b.trim().to_owned());
                if pid.is_empty() {
                    f.error = Some("Give the persona an ID, like work.".into());
                    return Task::none();
                }
                if pid.parse::<harmony_core::persona::PersonaId>().is_err() || pid == "root" {
                    f.error = Some(
                        "An ID has 1 to 20 letters, digits or . _ % + - and is not root.".into(),
                    );
                    return Task::none();
                }
                f.busy = true;
                self.call(
                    move |b| Box::pin(async move { b.create_persona(pid, name).await }),
                    |r| Msg::DialogDone(r.map(DialogOk::Code)),
                )
            }
            Some(Dialog::DeletePersona(pid, f)) if !f.busy => {
                f.busy = true;
                let pid = pid.clone();
                self.call(
                    move |b| Box::pin(async move { b.delete_persona(pid).await }),
                    |r| Msg::DialogDone(r.map(|()| DialogOk::Note("Persona deleted.".into()))),
                )
            }
            Some(Dialog::FolderName(folder, f)) => {
                let (folder, name) = (folder.clone(), f.a.clone());
                self.dialog = None;
                let renamed = self
                    .chat
                    .as_mut()
                    .is_some_and(|c| c.rail.rename(&folder, Some(&name)));
                if renamed {
                    return self.save_rail();
                }
                Task::none()
            }
            Some(
                Dialog::NewCategory(_, f)
                | Dialog::RenameChannel(_, _, f)
                | Dialog::StartThread(_, _, f)
                | Dialog::NewPost(_, f),
            ) if !f.busy && f.a.trim().is_empty() => {
                f.error = Some("Give it a name.".into());
                Task::none()
            }
            Some(Dialog::NewCategory(g, f)) if !f.busy => {
                f.busy = true;
                let (g, name) = (g.clone(), f.a.clone());
                let g2 = g.clone();
                self.call(
                    move |b| Box::pin(async move { b.create_category(g, name).await }),
                    move |r| Msg::DialogDone(r.map(|_| DialogOk::Channel(g2.clone()))),
                )
            }
            Some(Dialog::RenameChannel(g, id, f)) if !f.busy => {
                f.busy = true;
                let (g, id, name) = (g.clone(), id.clone(), f.a.clone());
                self.call(
                    move |b| Box::pin(async move { b.rename_channel(id, name).await }),
                    move |r| Msg::DialogDone(r.map(|()| DialogOk::Channel(g.clone()))),
                )
            }
            Some(Dialog::DeleteChannel {
                community,
                id,
                form,
                ..
            }) if !form.busy => {
                form.busy = true;
                let (g, id) = (community.clone(), id.clone());
                self.call(
                    move |b| Box::pin(async move { b.delete_channel(id).await }),
                    move |r| Msg::DialogDone(r.map(|()| DialogOk::Channel(g.clone()))),
                )
            }
            Some(Dialog::Status(_)) => {
                self.update_status(Msg::Status(crate::status::StatusMsg::Save))
            }
            Some(Dialog::ChannelPerms(_)) => {
                self.update_chan_perms(crate::chanperms::ChanPermsMsg::Save)
            }
            Some(Dialog::Join(f)) if !f.busy => {
                f.busy = true;
                let purpose = PersonaFor::Join(f.a.clone());
                self.call(
                    |b| Box::pin(async move { b.personas().await }),
                    move |r| Msg::PersonasFor(purpose.clone(), r),
                )
            }
            Some(Dialog::StartThread(ch, id, f)) if !f.busy => {
                f.busy = true;
                let (ch, id, name) = (ch.clone(), id.clone(), f.a.trim().to_owned());
                self.call(
                    move |b| Box::pin(async move { b.start_thread(ch, id, name).await }),
                    |r| Msg::DialogDone(r.map(DialogOk::Thread)),
                )
            }
            Some(Dialog::NewPost(ch, f)) if !f.busy => {
                f.busy = true;
                let (ch, title, body) = (ch.clone(), f.a.trim().to_owned(), f.b.trim().to_owned());
                // The same post again keeps its name: a lost answer does not post it twice.
                let key = format!("{title}\0{body}");
                let name = match &f.post_name {
                    Some((posted, name)) if *posted == key => name.clone(),
                    _ => crate::state::local_id(),
                };
                f.post_name = Some((key, name.clone()));
                self.call(
                    move |b| {
                        Box::pin(async move { b.create_forum_post(ch, name, title, body).await })
                    },
                    |r| Msg::DialogDone(r.map(DialogOk::Thread)),
                )
            }
            Some(Dialog::NewChannel(g, f)) if !f.busy => {
                f.busy = true;
                let (g, name, topic) = (g.clone(), f.a.clone(), f.b.clone());
                let kind = new_channel_kind(f.kind);
                let g2 = g.clone();
                self.call(
                    move |b| {
                        Box::pin(
                            async move { b.create_channel_kind(g, None, name, topic, kind).await },
                        )
                    },
                    move |r| Msg::DialogDone(r.map(|_| DialogOk::Channel(g2.clone()))),
                )
            }
            Some(Dialog::Leave(g, f)) if !f.busy => {
                // The owner has nothing to confirm.
                if chat.detail(g).is_some_and(|d| d.perms.owner) {
                    return Task::none();
                }
                f.busy = true;
                let g = g.clone();
                self.call(
                    {
                        let g = g.clone();
                        move |b| Box::pin(async move { b.leave_community(g).await })
                    },
                    move |r| Msg::DialogDone(r.map(|()| DialogOk::Left(g.clone()))),
                )
            }
            Some(Dialog::Block(user, f, _)) if !f.busy => {
                f.busy = true;
                let user = user.clone();
                self.call(
                    {
                        let user = user.clone();
                        move |b| Box::pin(async move { b.block(user).await })
                    },
                    move |r| Msg::DialogDone(r.map(|()| DialogOk::Blocked(user.clone()))),
                )
            }
            Some(Dialog::DeleteCommunity(g, name, f)) if !f.busy => {
                if f.a != *name {
                    f.error = Some("Type the community's name exactly to delete it.".into());
                    return Task::none();
                }
                f.busy = true;
                let (g, name) = (g.clone(), name.clone());
                self.call(
                    {
                        let g = g.clone();
                        move |b| Box::pin(async move { b.delete_community(g).await })
                    },
                    move |r| {
                        Msg::DialogDone(
                            r.map(|()| DialogOk::CommunityDeleted(g.clone(), name.clone())),
                        )
                    },
                )
            }
            Some(
                Dialog::Avatar(f)
                | Dialog::Banner(f)
                | Dialog::PersonaPicture(_, _, f)
                | Dialog::CommunityBanner(_, f),
            ) if !f.busy && f.a.trim().is_empty() => {
                f.error = Some("Choose a picture first.".into());
                Task::none()
            }
            Some(Dialog::Avatar(f) | Dialog::Banner(f)) if !f.busy => self.submit_own_picture(),
            Some(Dialog::PersonaPicture(pid, banner, f)) if !f.busy => {
                f.busy = true;
                let (pid, banner, path) = (pid.clone(), *banner, PathBuf::from(f.a.trim()));
                self.call(
                    move |b| {
                        Box::pin(async move { b.set_persona_picture(pid, banner, path).await })
                    },
                    |r| {
                        Msg::DialogDone(
                            r.map(|()| DialogOk::Note("Persona picture changed.".into())),
                        )
                    },
                )
            }
            Some(Dialog::CommunityBanner(g, f)) if !f.busy => {
                f.busy = true;
                let (g, path) = (g.clone(), PathBuf::from(f.a.trim()));
                self.call(
                    move |b| Box::pin(async move { b.set_community_banner(g, path).await }),
                    |r| {
                        Msg::DialogDone(
                            r.map(|()| DialogOk::Note("Community banner changed.".into())),
                        )
                    },
                )
            }
            Some(Dialog::Report {
                channel,
                id,
                reason,
                form,
            }) if !form.busy => {
                form.busy = true;
                let (channel, id, comment) = (channel.clone(), id.clone(), form.b.clone());
                let reason = REPORT_REASONS[*reason].0.to_owned();
                self.call(
                    move |b| {
                        Box::pin(
                            async move { b.report_message(channel, id, reason, comment).await },
                        )
                    },
                    |r| {
                        Msg::DialogDone(r.map(|()| {
                            DialogOk::Note("Reported. The moderators will look at it.".into())
                        }))
                    },
                )
            }
            Some(Dialog::Confirm(what, form)) if !form.busy => {
                form.busy = true;
                match what.clone() {
                    Confirm::DeleteMessage(id) => {
                        self.dialog = None;
                        self.delete_message(id)
                    }
                    Confirm::SignOutOthers => self.call(
                        move |b| Box::pin(async move { b.revoke_other_sessions().await }),
                        |r| {
                            Msg::DialogDone(r.map(|n| {
                                DialogOk::Note(format!("Signed out {n} other device(s)."))
                            }))
                        },
                    ),
                    Confirm::SignOutPending => {
                        self.dialog = None;
                        self.check_sign_out()
                    }
                    Confirm::StartFresh => {
                        self.devices.cancelled = false;
                        self.call(
                            |b| {
                                Box::pin(async move {
                                    b.start_fresh(crate::backend::Page::Devices).await
                                })
                            },
                            |r| crate::devices::DevicesMsg::FreshDone(r).into(),
                        )
                    }
                    Confirm::RemakeBackup => {
                        self.devices.cancelled = false;
                        self.call(
                            |b| Box::pin(async move { b.remake_backup().await }),
                            |r| crate::devices::DevicesMsg::RemakeDone(r).into(),
                        )
                    }
                    Confirm::DeleteThread => {
                        self.dialog = None;
                        self.update(crate::threads::ThreadMsg::DeleteNow.into())
                    }
                    Confirm::DeleteBackup => {
                        self.devices.cancelled = false;
                        self.call(
                            move |b| Box::pin(async move { b.delete_key_backup().await }),
                            |r| {
                                Msg::DialogDone(
                                    r.map(|()| DialogOk::Note("Key backup deleted.".into())),
                                )
                            },
                        )
                    }
                }
            }
            Some(Dialog::ModConfirm(..)) => self.submit_mod_confirm(),
            Some(Dialog::Switcher { query, selected }) => {
                let hits = chat.switcher_results(query);
                // The messages stand under the places.
                if let Some(message) = selected.checked_sub(hits.len())
                    && message < self.search_hits.len()
                {
                    return self.pick_hit(message);
                }
                let hit = hits.get(*selected);
                if let Some(address) = hit.and_then(|h| h.write.clone()) {
                    let form = crate::write::WriteForm::new(address);
                    return self.update(Msg::OpenDialog(Dialog::Write(form)));
                }
                let target = hit.map(|h| h.target.clone());
                self.dialog = None;
                let beside = target.as_ref().is_some_and(|t| self.dm_beside(t));
                match (target, &mut self.chat) {
                    (Some(t), _) if beside => self.open_beside(t),
                    (Some(t), Some(chat)) => {
                        let fx = chat.navigate(&t);
                        self.after_navigation(fx)
                    }
                    _ => Task::none(),
                }
            }
            _ => Task::none(),
        }
    }

    fn waits_for_browser(&self) -> bool {
        matches!(
            &self.dialog,
            Some(Dialog::Confirm(
                Confirm::DeleteBackup | Confirm::StartFresh | Confirm::RemakeBackup,
                f
            )) if f.busy
        )
    }

    pub(super) fn dialog_done(&mut self, result: Res<DialogOk>) -> Task<Msg> {
        let cancelled = std::mem::take(&mut self.devices.cancelled);
        if cancelled && result.is_err() && matches!(self.dialog, Some(Dialog::Confirm(..))) {
            self.dialog = None;
            return Task::none();
        }
        match result {
            Ok(DialogOk::Community(c)) => {
                self.dialog = None;
                let id = c.id;
                self.call(
                    move |b| Box::pin(async move { b.community_detail(id).await }),
                    |r| Msg::DetailLoaded(r, true),
                )
            }
            Ok(DialogOk::Joined(joined)) => {
                self.dialog = None;
                self.update(Msg::InviteJoined(Ok(joined)))
            }
            Ok(DialogOk::Thread(info)) => {
                self.dialog = None;
                let (channel, id) = (info.channel.clone(), info.id.clone());
                if let Some(chat) = &mut self.chat {
                    chat.threads.upsert(info);
                }
                self.update_thread(crate::threads::ThreadMsg::Open(channel, id))
            }
            Ok(DialogOk::Channel(g)) => {
                self.dialog = None;
                self.run_effects(vec![Effect::LoadCommunity(g)])
            }
            Ok(DialogOk::DmsChanged) => {
                self.dialog = None;
                self.call(
                    |b| Box::pin(async move { b.list_dms().await }),
                    Msg::DmsLoaded,
                )
            }
            Ok(DialogOk::Moderated(g, text)) => {
                self.dialog = None;
                self.toast_as(crate::theme::ToastKind::Success, text);
                self.run_effects(vec![Effect::LoadCommunity(g)])
            }
            Ok(DialogOk::Deleted(channel, id)) => {
                self.dialog = None;
                if let Some(chat) = &mut self.chat {
                    chat.delete_local(&channel, &id);
                }
                self.toast_as(crate::theme::ToastKind::Success, "Message deleted.");
                Task::none()
            }
            Ok(DialogOk::Note(text)) => {
                let was_settings_item = matches!(
                    self.dialog,
                    Some(
                        Dialog::Confirm(..)
                            | Dialog::Avatar(_)
                            | Dialog::Banner(_)
                            | Dialog::PersonaPicture(..)
                            | Dialog::Bio(_)
                            | Dialog::EditPersona(..)
                            | Dialog::DeletePersona(..)
                    )
                );
                self.dialog = None;
                self.toast_as(crate::theme::ToastKind::Success, text);
                if was_settings_item && self.settings.is_some() {
                    // The lists shown in the settings may have changed.
                    if let Some(s) = &mut self.settings {
                        s.sessions = None;
                        s.security = None;
                    }
                    let tab = self.settings.as_ref().map(|s| s.tab);
                    if let Some(tab) = tab {
                        return self.update(Msg::SettingsTab(tab));
                    }
                }
                Task::none()
            }
            Ok(DialogOk::Left(g)) => {
                self.dialog = None;
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let fx = chat.remove_community(&g);
                Task::batch([self.after_navigation(fx), self.save_rail()])
            }
            Ok(DialogOk::Blocked(user)) => {
                self.dialog = None;
                let was = self.chat.as_ref().map(|c| c.nav.clone());
                if let Some(chat) = &mut self.chat {
                    chat.set_block(&user, true);
                }
                self.after_blocks(was.as_ref())
            }
            Ok(DialogOk::CommunityDeleted(g, name)) => {
                self.dialog = None;
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                // The folders lose it too, so the layout is saved again.
                let fx = chat.remove_community(&g);
                self.toast_as(crate::theme::ToastKind::Success, format!("Deleted {name}."));
                Task::batch([self.after_navigation(fx), self.save_rail()])
            }
            Ok(DialogOk::Code(code)) => {
                if let Some(Dialog::Recovery(shown, _) | Dialog::NewPersona(shown, _)) =
                    &mut self.dialog
                {
                    *shown = Some(code);
                }
                Task::none()
            }
            Ok(DialogOk::Invite(inv)) => {
                if let Some(Dialog::Invite(_, code)) = &mut self.dialog {
                    *code = Some(inv.code);
                }
                Task::none()
            }
            Err(e) => {
                match &mut self.dialog {
                    Some(
                        Dialog::Create(f)
                        | Dialog::Join(f)
                        | Dialog::NewChannel(_, f)
                        | Dialog::StartThread(_, _, f)
                        | Dialog::NewPost(_, f)
                        | Dialog::NewCategory(_, f)
                        | Dialog::RenameChannel(_, _, f)
                        | Dialog::DeleteChannel { form: f, .. }
                        | Dialog::DeleteCommunity(_, _, f)
                        | Dialog::Leave(_, f)
                        | Dialog::Block(_, f, _)
                        | Dialog::Avatar(f)
                        | Dialog::Report { form: f, .. }
                        | Dialog::Confirm(_, f)
                        | Dialog::NewPersona(_, f)
                        | Dialog::DeletePersona(_, f)
                        | Dialog::Bio(f)
                        | Dialog::Banner(f)
                        | Dialog::PersonaPicture(_, _, f)
                        | Dialog::CommunityBanner(_, f)
                        | Dialog::EditPersona(_, f)
                        | Dialog::ChoosePersona { form: f, .. }
                        | Dialog::Recovery(_, f),
                    ) => {
                        f.busy = false;
                        f.error = Some(e.0);
                    }
                    // The invite could not be made (e.g. no permission): don't wait forever.
                    // A failed moderation action is a toast too: the person is done with it.
                    Some(Dialog::Invite(_, None) | Dialog::ModConfirm(..)) => {
                        self.dialog = None;
                        self.toast(e.0);
                    }
                    _ => self.toast(e.0),
                }
                Task::none()
            }
        }
    }
    pub(super) fn update_dialogs(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::PickImage => {
                if let Some(f) = self.picture_form() {
                    f.error = None;
                    let picker = Arc::clone(&self.picker);
                    return Task::perform(
                        async move { picker::choose_image(&*picker).await },
                        Msg::ImagePicked,
                    );
                }
            }
            Msg::ImagePicked(result) => {
                let chosen = matches!(result, Ok(Some(_)));
                if let Some(f) = self.picture_form() {
                    match result {
                        Ok(Some(img)) => {
                            f.a = img.path.display().to_string();
                            let d = img.preview;
                            f.preview = Some(iced::widget::image::Handle::from_rgba(
                                d.width, d.height, d.rgba,
                            ));
                            f.typed_path = false;
                            f.error = None;
                        }
                        Ok(None) => {}
                        Err(PickError::Unavailable(why)) => {
                            f.typed_path = true;
                            f.error = Some(format!("{why} Type where the picture is instead."));
                        }
                        Err(e) => f.error = Some(e.to_string()),
                    }
                }
                // The own picture is uploaded right away, to be shown as it is served.
                if let Some(Dialog::Avatar(f) | Dialog::Banner(f)) = &mut self.dialog
                    && chosen
                {
                    f.b.clear();
                    return self.submit_own_picture();
                }
            }
            // A working dialog or a shown code is left as it is.
            Msg::CloseDialog | Msg::OpenDialog(..) if self.dialog_locked() => {}
            // Cancel while the browser is waited for: the answer closes the dialog, or shows
            // what was done if the request was sent already.
            Msg::CloseDialog if self.waits_for_browser() => self.cancel_confirmation(),
            // The same for blocking a server and closing or deleting a community.
            Msg::CloseDialog
                if matches!(&self.dialog, Some(Dialog::BlockServer(f)) if f.busy)
                    || matches!(&self.dialog, Some(Dialog::CloseCommunity(f)) if f.busy)
                    || matches!(&self.dialog, Some(Dialog::DeleteForGood(f)) if f.busy) =>
            {
                self.backend
                    .cancel_confirmation(Some(crate::backend::Page::Admin));
            }
            Msg::OpenDialog(d) => {
                if self.chat.is_none() {
                    return Task::none();
                }
                let focus = matches!(
                    d,
                    Dialog::Switcher { .. }
                        | Dialog::Write(_)
                        | Dialog::Create(_)
                        | Dialog::BlockServer(_)
                        | Dialog::Join(_)
                        | Dialog::NewChannel(..)
                        | Dialog::StartThread(..)
                        | Dialog::NewPost(..)
                        | Dialog::NewCategory(..)
                        | Dialog::RenameChannel(..)
                        | Dialog::FolderName(..)
                        | Dialog::NewPersona(None, _)
                        | Dialog::Avatar(_)
                        | Dialog::Bio(_)
                        | Dialog::EditPersona(..)
                );
                // A question without a field takes the keyboard from the message box behind it.
                let asks = matches!(d, Dialog::Leave(..));
                let recovery = matches!(d, Dialog::Recovery(None, _));
                let creation = matches!(d, Dialog::Add | Dialog::Create(_));
                let dm_invites = matches!(d, Dialog::DmInvites(None, _));
                let privacy = matches!(d, Dialog::DmPrivacy(None, _));
                // The list of blocked people is shown there too.
                let blocks = matches!(d, Dialog::DmPrivacy(..));
                let invite = if let Dialog::Invite(g, None) = &d {
                    Some(g.clone())
                } else {
                    None
                };
                self.search_hits.clear();
                if let Dialog::Switcher { query, .. } = &d {
                    self.find_messages(&query.clone());
                }
                self.dialog = Some(d);
                self.rail_menu = None;
                let mut tasks = vec![];
                if asks {
                    tasks.push(operation::focus("no-field"));
                }
                if focus {
                    tasks.push(operation::focus("dialog-input"));
                }
                if creation {
                    self.account.create_check = None;
                    tasks.push(self.call(
                        |b| Box::pin(async move { b.creation_check(None).await }),
                        |r| AccountMsg::HomeCreation(r).into(),
                    ));
                }
                if blocks {
                    tasks.push(self.load_blocks());
                }
                if dm_invites {
                    tasks.push(self.call(
                        |b| Box::pin(async move { b.list_dm_invites().await }),
                        Msg::DmInvitesLoaded,
                    ));
                }
                if privacy {
                    tasks.push(self.call(
                        |b| Box::pin(async move { b.dm_privacy().await }),
                        Msg::PrivacyLoaded,
                    ));
                }
                if recovery {
                    tasks.push(self.call(
                        move |b| Box::pin(async move { b.create_recovery_code().await }),
                        |r| crate::devices::DevicesMsg::SettingsCode(r).into(),
                    ));
                }
                if let Some(g) = invite {
                    tasks.push(self.call(
                        move |b| Box::pin(async move { b.create_invite(g).await }),
                        |r| Msg::DialogDone(r.map(DialogOk::Invite)),
                    ));
                }
                return Task::batch(tasks);
            }
            Msg::DialogInput(field, value) if self.dialog.is_none() => {
                // The fields of community settings, name and pictures.
                if let Some(m) = &mut self.moderation {
                    match field {
                        0 => m.overview.a = value,
                        1 => m.overview.b = value,
                        _ => m.overview.c = value,
                    }
                }
            }
            Msg::DialogInput(field, value) => match &mut self.dialog {
                // Another picture: it is to be uploaded and shown first.
                Some(Dialog::Avatar(f) | Dialog::Banner(f)) if field == 0 => {
                    f.a = value;
                    f.b.clear();
                }
                Some(
                    Dialog::Create(f)
                    | Dialog::Join(f)
                    | Dialog::NewChannel(_, f)
                    | Dialog::StartThread(_, _, f)
                    | Dialog::NewPost(_, f)
                    | Dialog::NewCategory(_, f)
                    | Dialog::RenameChannel(_, _, f)
                    | Dialog::FolderName(_, f)
                    | Dialog::NewPersona(None, f)
                    | Dialog::Avatar(f)
                    | Dialog::Bio(f)
                    | Dialog::EditPersona(_, f)
                    | Dialog::DeleteCommunity(_, _, f)
                    | Dialog::ModConfirm(_, f)
                    | Dialog::Report { form: f, .. },
                ) => match field {
                    0 => f.a = value,
                    1 => f.b = value,
                    _ => f.c = value,
                },
                _ => {}
            },
            Msg::SwitcherQuery(q) => {
                if let Some(Dialog::Switcher { query, selected }) = &mut self.dialog {
                    query.clone_from(&q);
                    *selected = 0;
                    self.find_messages(&q);
                    return iced::widget::operation::snap_to(
                        crate::search::LIST,
                        iced::widget::scrollable::RelativeOffset::START,
                    );
                }
            }
            Msg::PickHit(index) => return self.pick_hit(index),
            Msg::SwitcherMove(delta) if self.dialog.is_none() && self.mention.is_some() => {
                if let Some(p) = &mut self.mention {
                    let n = i64::try_from(p.candidates.len()).unwrap_or(1).max(1);
                    p.selected = usize::try_from(
                        (i64::try_from(p.selected).unwrap_or(0) + i64::from(delta)).rem_euclid(n),
                    )
                    .unwrap_or(0);
                }
            }
            Msg::SwitcherMove(delta) => {
                if let (Some(Dialog::Switcher { query, selected }), Some(chat)) =
                    (&mut self.dialog, &self.chat)
                {
                    let n = (chat.switcher_results(query).len() + self.search_hits.len()).max(1);
                    let next = (i64::try_from(*selected).unwrap_or(0) + i64::from(delta))
                        .rem_euclid(i64::try_from(n).unwrap_or(1));
                    *selected = usize::try_from(next).unwrap_or(0);
                    return crate::search::show_chosen();
                }
            }
            Msg::DialogSubmit
                if self.dialog.is_none()
                    && self
                        .moderation
                        .as_ref()
                        .is_some_and(|m| m.tab == crate::moderation::ModTab::Overview) =>
            {
                return self.update_moderation(crate::moderation::ModMsg::Save);
            }
            Msg::DialogSubmit => return self.dialog_submit(),
            Msg::DialogDone(result) => return self.dialog_done(result),
            Msg::DialogPressedOutside => {
                if !self.dialog_typed {
                    return self.update(Msg::CloseDialog);
                }
            }
            Msg::CloseDialog => {
                let made_code = match self.dialog {
                    Some(Dialog::Recovery(Some(_), _)) => Some(SettingsTab::Security),
                    Some(Dialog::NewPersona(Some(_), _)) => Some(SettingsTab::Personas),
                    _ => None,
                };
                self.dialog = None;
                self.search_hits.clear();
                if let Some(tab) = made_code
                    && self.settings.is_some()
                {
                    // The page shows the new state.
                    return self.update(Msg::SettingsTab(tab));
                }
            }
            Msg::CopyText(text) => {
                self.copied = Some(text.clone());
                return iced::clipboard::write(text);
            }

            Msg::ReportReason(i) => {
                if let Some(Dialog::Report { reason, .. }) = &mut self.dialog {
                    *reason = i.min(REPORT_REASONS.len() - 1);
                }
            }
            _ => {}
        }
        Task::none()
    }
}

impl App {
    /// Which dialog is open, and whether it is one that stands beside something.
    pub(super) fn dialog_kind(&self) -> Option<(Discriminant<Dialog>, bool)> {
        self.dialog
            .as_ref()
            .map(|d| (std::mem::discriminant(d), d.pops()))
    }

    /// Remembers that the open dialog was typed or chosen in.
    pub(super) fn note_typing(&mut self, msg: &Msg) {
        use crate::status::StatusMsg as S;
        let typed = match msg {
            Msg::DialogInput(..)
            | Msg::PickPersona(..)
            | Msg::Thread(crate::threads::ThreadMsg::ChannelKind(..))
            | Msg::Account(AccountMsg::CreateWhere(..)) => true,
            Msg::Status(m) => !matches!(
                m,
                S::ToggleChooser | S::Save | S::Clear | S::Saved(..) | S::Loaded(..)
            ),
            Msg::Write(m) => matches!(
                m,
                WriteMsg::Query(..)
                    | WriteMsg::Name(..)
                    | WriteMsg::Choose(..)
                    | WriteMsg::AddTyped
                    | WriteMsg::Remove(..)
            ),
            _ => false,
        };
        if typed && self.dialog.is_some() {
            self.dialog_typed = true;
        }
    }

    /// Gives a dialog that just opened its place; `before` is what was open until then.
    pub(super) fn place_dialog(&mut self, before: Option<(Discriminant<Dialog>, bool)>) {
        let now = self.dialog_kind();
        if now.map(|d| d.0) == before.map(|d| d.0) {
            return;
        }
        self.dialog_typed = false;
        self.dialog_at = match (now, before) {
            // What one small dialog leads to stands where it stood: the press was inside it.
            (Some((_, true)), Some((_, true))) => self.dialog_at,
            (Some((_, true)), _) => crate::pointer::last_press(),
            _ => None,
        };
    }
}

#[cfg(test)]
mod invite_error_tests {
    use super::*;
    use crate::backend::{BackendError, CommunityId};
    use crate::mock::MockBackend;

    #[test]
    fn a_refused_invite_closes_the_dialog_and_says_why() {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        app.dialog = Some(Dialog::Invite(CommunityId::new("g"), None));
        let _ = app.update(Msg::DialogDone(Err(BackendError("Not allowed.".into()))));
        assert!(app.dialog.is_none(), "no endless Creating...");
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|(t, ..)| t == "Not allowed.")
        );
    }
}

/// The kind the New channel dialog's buttons stand for (Text, Announcement, Forum, Voice).
pub(super) fn new_channel_kind(button: u8) -> crate::backend::ChannelKind {
    use crate::backend::ChannelKind;
    match button {
        1 => ChannelKind::Announcement,
        2 => ChannelKind::Forum,
        3 => ChannelKind::Voice,
        _ => ChannelKind::Text,
    }
}

#[cfg(test)]
mod new_channel_tests {
    use super::new_channel_kind;
    use crate::backend::ChannelKind;

    #[test]
    fn the_new_channel_dialog_offers_voice_as_its_fourth_kind() {
        let kinds: Vec<ChannelKind> = (0..4).map(new_channel_kind).collect();
        assert_eq!(
            kinds,
            [
                ChannelKind::Text,
                ChannelKind::Announcement,
                ChannelKind::Forum,
                ChannelKind::Voice
            ]
        );
    }
}

#[cfg(test)]
mod near_tests {
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use super::*;
    use crate::wayout::app_tests::app;

    /// The last press is one for the whole program.
    static PRESS: Mutex<()> = Mutex::new(());

    fn press() -> MutexGuard<'static, ()> {
        let lock = PRESS.lock().unwrap_or_else(PoisonError::into_inner);
        crate::pointer::pressed();
        lock
    }

    #[test]
    fn a_small_dialog_opens_where_the_press_was_and_a_warning_in_the_middle() {
        let _lock = press();
        let (mut app, g) = app();
        let _ = app.update(Msg::OpenStatus);
        // Other tests move the pointer: what counts is where it was at the press.
        assert_eq!(app.dialog_at, crate::pointer::last_press());
        assert!(app.dialog_at.is_some());
        let _ = app.update(Msg::CloseDialog);
        assert_eq!(app.dialog_at, None);
        let _ = app.update(Msg::OpenDialog(Dialog::Leave(g, Form::default())));
        assert_eq!(app.dialog_at, None);
    }

    #[test]
    fn opened_by_a_shortcut_it_is_in_the_middle() {
        let _lock = press();
        crate::pointer::forget_press();
        let (mut app, _) = app();
        let _ = app.update(Msg::OpenStatus);
        assert!(app.dialog.is_some());
        assert_eq!(app.dialog_at, None);
    }

    #[test]
    fn what_a_dialog_leads_to_stands_where_it_stood() {
        let _lock = press();
        let (mut app, _) = app();
        let _ = app.update(Msg::OpenDialog(Dialog::Add));
        let at = app.dialog_at;
        assert!(at.is_some());
        crate::pointer::forget_press();
        let _ = app.update(Msg::OpenDialog(Dialog::Join(Form::default())));
        assert_eq!(app.dialog_at, at);
    }

    #[test]
    fn a_press_outside_closes_it_unless_something_was_typed() {
        let _lock = press();
        let (mut app, g) = app();
        let _ = app.update(Msg::OpenStatus);
        let _ = app.update(Msg::DialogPressedOutside);
        assert!(app.dialog.is_none());

        let _ = app.update(Msg::OpenStatus);
        let _ = app.update(Msg::Status(crate::status::StatusMsg::Text("tea".into())));
        let _ = app.update(Msg::DialogPressedOutside);
        assert!(app.dialog.is_some());
        let _ = app.update(Msg::Escape);
        assert!(app.dialog.is_none());

        let _ = app.update(Msg::OpenDialog(Dialog::NewCategory(g, Form::default())));
        let _ = app.update(Msg::DialogInput(0, "Games".into()));
        let _ = app.update(Msg::DialogPressedOutside);
        assert!(app.dialog.is_some());
        // The next one starts untouched.
        let _ = app.update(Msg::CloseDialog);
        let _ = app.update(Msg::OpenDialog(Dialog::Join(Form::default())));
        let _ = app.update(Msg::DialogPressedOutside);
        assert!(app.dialog.is_none());
    }

    #[test]
    fn the_small_dialogs_draw_beside_the_press() {
        let _lock = press();
        let (mut app, g) = app();
        let form = Form::default;
        let channel = app
            .chat
            .as_ref()
            .and_then(|c| c.detail(&g))
            .map(|d| d.categories[0].channels[0].id.clone())
            .unwrap();
        for d in [
            Dialog::Add,
            Dialog::Create(form()),
            Dialog::Join(form()),
            Dialog::NewChannel(g.clone(), form()),
            Dialog::NewCategory(g.clone(), form()),
            Dialog::RenameChannel(g.clone(), channel.0.clone(), form()),
            Dialog::Invite(g.clone(), Some("abc".into())),
            Dialog::DmRequests,
            Dialog::DmPrivacy(None, None),
            Dialog::DmInvites(None, None),
            Dialog::Write(crate::write::WriteForm::new("")),
            Dialog::StartThread(channel.clone(), MessageId("1".into()), form()),
            Dialog::Readers(channel.clone(), MessageId("1".into())),
            Dialog::Notifications(crate::notif::Scope::Community, g.0.clone()),
        ] {
            let name = format!("{d:?}");
            let _ = app.update(Msg::OpenDialog(d));
            assert!(app.dialog_at.is_some(), "{name}");
            let _ = crate::view::view(&app);
            let _ = app.update(Msg::CloseDialog);
        }
        let _ = app.update(Msg::OpenStatus);
        let _ = crate::view::view(&app);
    }
}
