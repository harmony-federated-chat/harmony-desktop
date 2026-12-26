// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Settings → Account (self-service) and Settings → Administration (server administrators):
//! the state, its messages and what they do. The widgets are in [`crate::view_account`].
//!
//! Destructive actions ask twice: a first click arms the button ("Really delete?"), the
//! second one sends the request, and the server then wants the sign-in confirmation of core
//! §6.6 in the browser. Nothing here sees a password or a token.

use iced::{Task, widget::image::Handle};

use crate::app::{App, Dialog, Msg};
use crate::backend::{
    AccessLink, AccountInfo, AdminSettings, AdminUser, AdminUserDetail, BackendError, CommunityId,
    CreationCheck, Restored, SignupLinkInfo,
};

type Res<T> = Result<T, BackendError>;

/// A link shown to the user, with its QR code.
#[derive(Clone)]
pub struct ShownLink {
    pub link: AccessLink,
    pub qr: Option<Handle>,
    /// Who it is for, when it is an administrator's link for somebody else.
    pub for_user: Option<String>,
}

impl std::fmt::Debug for ShownLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShownLink")
            .field("link", &self.link)
            .finish_non_exhaustive()
    }
}

impl ShownLink {
    fn new(link: AccessLink, for_user: Option<String>) -> Self {
        let qr = crate::qr::image(&link.url);
        Self { link, qr, for_user }
    }
}

/// What the administration shows and edits.
#[derive(Default)]
pub struct AdminState {
    pub search: String,
    pub users: Option<Vec<AdminUser>>,
    pub selected: Option<AdminUserDetail>,
    /// The user clicked last, which `selected` follows once it has loaded.
    pub picked: Option<String>,
    /// The fields of the user being edited: display name, email.
    pub edit: (String, String),
    /// The fields of the new user: username, email, display name.
    pub new_user: (String, String, String),
    pub signup_links: Option<Vec<SignupLinkInfo>>,
    pub settings: Option<AdminSettings>,
    /// The allowlist field being typed.
    pub allow_draft: String,
    /// A destructive button that was clicked once.
    pub armed: Option<String>,
    pub link: Option<ShownLink>,
    pub notice: Option<String>,
    /// A request is under way, perhaps waiting for the confirmation in the browser: no other
    /// is taken meanwhile.
    pub busy: bool,
    /// The chat addresses asked for a profile picture, with its image id once found. An
    /// address is asked once: somebody without a chat account or a picture keeps the letters.
    pub pictures: std::collections::HashMap<String, Option<String>>,
}

/// The chat address of the sign-in service's user `username` on the server of `me`.
pub fn chat_address(username: &str, me: &str) -> Option<String> {
    let (_, domain) = me.split_once('@')?;
    Some(format!("{}@{domain}", username.to_lowercase()))
}

impl AdminState {
    /// The addresses among the users shown that have not been asked about, now marked so.
    fn unasked(&mut self, me: &str) -> Vec<String> {
        let selected = self.selected.iter().map(|d| &d.user);
        let mut out = vec![];
        for u in self.users.iter().flatten().chain(selected) {
            let Some(address) = chat_address(&u.username, me) else {
                continue;
            };
            if !self.pictures.contains_key(&address) {
                self.pictures.insert(address.clone(), None);
                out.push(address);
            }
        }
        out
    }

    /// The pictures found, each with the scope it is fetched from.
    pub fn images(&self) -> Vec<(Option<CommunityId>, String)> {
        self.pictures
            .iter()
            .filter_map(|(address, id)| {
                let scope = CommunityId::new(format!("@{address}"));
                Some((Some(scope), id.clone()?))
            })
            .collect()
    }

    /// Whether the user `id` is the one on the screen, and no other is being loaded.
    fn shows(&self, id: &str) -> bool {
        self.selected.as_ref().is_some_and(|d| d.user.id == id)
            && self.picked.as_deref().is_none_or(|p| p == id)
    }
}

/// The "Move my account" dialogs (`Dialog::MoveAccount`): the address typed, the tick.
#[derive(Default)]
pub struct MoveState {
    pub input: String,
    pub confirmed: bool,
    pub busy: bool,
    pub error: Option<String>,
}

/// The state of the account pages.
#[derive(Default)]
pub struct AccountState {
    /// Counts the sign-ins, so that answers to an earlier one are dropped.
    pub epoch: u64,
    pub mv: MoveState,
    pub info: Option<AccountInfo>,
    /// The fields of the profile form: display name, email.
    pub profile: (String, String),
    pub link: Option<ShownLink>,
    /// The warning before a new-device code is made. No code exists while it is shown.
    pub confirming_device: bool,
    pub busy: bool,
    pub notice: Option<String>,
    /// Whether the user may create a community on the home server.
    pub home_creation: Option<CreationCheck>,
    /// The answer of the host typed in the create dialog (host, answer).
    pub create_check: Option<(String, CreationCheck)>,
    pub armed: Option<String>,
    pub admin: AdminState,
    /// Settings, Security: restoring the key backup with a recovery code.
    pub restore: RestoreState,
}

/// The "Restore from recovery code" box of Settings, Security.
#[derive(Debug, Default)]
pub struct RestoreState {
    /// The code as typed. Cleared once it was used.
    pub code: String,
    pub busy: bool,
    /// What the last try said: how many keys came back, or why it failed.
    pub result: Option<Result<Restored, String>>,
}

/// Whether the notice says that the browser is waited for.
pub fn confirm_waits(notice: Option<&str>) -> bool {
    notice.is_some_and(|n| n.starts_with("Confirm in your browser"))
}

/// The line under the account page: its text, and whether it offers "Cancel".
pub fn waits_line(a: &AccountState) -> Option<(&str, bool)> {
    let n = a.notice.as_deref().or(a.busy.then_some("Working..."))?;
    Some((n, a.busy || confirm_waits(Some(n))))
}

/// What the create dialog says about who hosts the community and what that means. `host` is
/// empty while it is not known yet.
pub fn hosting_notice(host: &str, is_home: bool) -> String {
    let host = host.trim();
    let risk = |who: &str| {
        format!(
            "Messages are end-to-end encrypted, but whoever runs {who} controls who can join, so they could add themselves and read new messages."
        )
    };
    match (is_home, host.is_empty()) {
        (true, true) => format!(
            "Your server will host this community. {} That is you or the people who run it.",
            risk("your server")
        ),
        (true, false) => format!(
            "Your server, {host}, will host this community. {} That is you or the people who run it.",
            risk(host)
        ),
        (false, true) => format!(
            "The server you choose will host this community. {} Only create communities on a server you trust.",
            risk("it")
        ),
        (false, false) => format!(
            "{host} will host this community. {} Only create communities on a server you trust.",
            risk(host)
        ),
    }
}

/// The notice for the state of the create dialog: the home server's domain, or the typed one.
pub fn create_notice(a: &AccountState, f: &crate::app::Form) -> String {
    if f.other {
        hosting_notice(&f.b.trim().to_lowercase(), false)
    } else {
        let host = a.home_creation.as_ref().map_or("", |c| c.host.as_str());
        hosting_notice(host, true)
    }
}

impl AccountState {
    pub fn is_admin(&self) -> bool {
        self.info.as_ref().is_some_and(|i| i.is_admin)
    }
}

#[derive(Debug, Clone)]
pub enum AccountMsg {
    InfoLoaded(Res<AccountInfo>),
    Profile(usize, String),
    SaveProfile,
    ProfileSaved(Res<()>),
    /// Shows the warning. Nothing is made yet.
    NewDevice,
    /// "I understand": makes the one-time code.
    NewDeviceConfirm,
    /// Closes the warning. Nothing was made, so nothing needs cancelling.
    NewDeviceCancel,
    LinkMade(Res<AccessLink>),
    /// Hides the shown code and cancels it at the server.
    HideLink,
    /// Copies a link and reminds the user what it allows.
    CopyLink(String),
    OwnCancelled(Res<()>),
    Arm(String),
    RemovePasskey(String),
    ManagePasskeys,
    /// A change of the own account is done: reload it.
    OwnDone(Res<()>),
    /// "Export my data": saves the archive of core §12.7 to the Downloads folder.
    ExportData,
    Exported(Res<String>),
    /// "Delete my account", after the second click.
    DeleteAccount,
    AccountDeleted(Res<()>),
    /// Opens the move dialog: `false` to move this account away, `true` to finish a move to it.
    OpenMove(bool),
    MoveInput(String),
    MoveConfirm(bool),
    MoveSubmit,
    MoveDone(Res<String>),
    // administration
    Search(String),
    UsersLoaded(Res<Vec<AdminUser>>),
    Select(String),
    DetailLoaded(Res<AdminUserDetail>),
    /// The avatars of listed users, by chat address.
    PicturesFound(Vec<(String, Option<String>)>),
    NewUser(usize, String),
    CreateUser,
    UserCreated(Res<AdminUser>),
    Edit(usize, String),
    SaveUser,
    UserSaved(Res<AdminUser>),
    SetDisabled(String, bool),
    DeleteUser(String),
    UserGone(Res<()>),
    UserLink(String),
    /// The user's ID and name as they were when the link was asked for.
    UserLinkMade(String, String, Res<AccessLink>),
    /// The answer of an administration request: the next one may be sent.
    AdminDone(Box<AccountMsg>),
    /// The answer to a request, with the sign-in it was asked in: a later one drops it.
    Answer(u64, Box<AccountMsg>),
    /// "Cancel" while the browser is waited for.
    CancelConfirmation(crate::backend::Page),
    /// The user of this ID could not be loaded.
    DetailFailed(String, BackendError),
    RemoveUserPasskey(String, String),
    RevokeSessions(String, Option<String>),
    /// A change of the selected user is done: reload them.
    UserChanged(Res<()>),
    SignupLinksLoaded(Res<Vec<SignupLinkInfo>>),
    MakeSignupLink,
    SignupLinkMade(Res<SignupLinkInfo>),
    DeleteSignupLink(String),
    SettingsLoaded(Res<AdminSettings>),
    ToggleSignups,
    ToggleLoginCodes,
    CycleLocal,
    CycleForeign,
    ForeignAllow(String),
    SaveForeignAllow,
    HomeCreation(Res<CreationCheck>),
    /// The create dialog: choose the home server or another one.
    CreateWhere(bool),
    /// Ask the typed host whether it accepts communities of this server's people.
    CheckCreation,
    CreationChecked(String, Res<CreationCheck>),
    /// Settings, Security: the recovery code box.
    RestoreInput(String),
    Restore,
    Restored(Res<Restored>),
    /// Administration: make the user a server administrator, or remove that.
    SetAdmin(String, bool),
    /// You removed your own server administrator status: the panel closes.
    SelfDemoted(Res<()>),
}

impl From<AccountMsg> for Msg {
    fn from(m: AccountMsg) -> Self {
        Self::Account(m)
    }
}

impl App {
    /// A request of the account pages: its answer is dropped after a sign-out.
    fn account_call<T: Send + 'static>(
        &self,
        request: impl FnOnce(
            std::sync::Arc<dyn crate::backend::Backend>,
        ) -> iced::futures::future::BoxFuture<'static, Res<T>>
        + Send
        + 'static,
        answer: impl Fn(Res<T>) -> Msg + Send + 'static,
    ) -> Task<Msg> {
        let epoch = self.account.epoch;
        self.call(request, move |r| match answer(r) {
            Msg::Account(m) => AccountMsg::Answer(epoch, Box::new(m)).into(),
            other => other,
        })
    }

    /// Loads what the account pages need when settings open.
    pub(crate) fn load_account(&self) -> Task<Msg> {
        Task::batch([
            self.account_call(
                |b| Box::pin(async move { b.account_info().await }),
                |r| AccountMsg::InfoLoaded(r).into(),
            ),
            self.account_call(
                |b| Box::pin(async move { b.creation_check(None).await }),
                |r| AccountMsg::HomeCreation(r).into(),
            ),
        ])
    }

    /// Loads the administration when its tab opens.
    pub(crate) fn load_admin(&self) -> Task<Msg> {
        let search = self.account.admin.search.clone();
        Task::batch([
            self.account_call(
                move |b| Box::pin(async move { b.admin_users(search).await }),
                |r| AccountMsg::UsersLoaded(r).into(),
            ),
            self.account_call(
                |b| Box::pin(async move { b.admin_signup_links().await }),
                |r| AccountMsg::SignupLinksLoaded(r).into(),
            ),
            self.account_call(
                |b| Box::pin(async move { b.admin_settings().await }),
                |r| AccountMsg::SettingsLoaded(r).into(),
            ),
        ])
    }

    /// Looks up the avatars of the users now shown, one after the other: a long list must not
    /// become a burst of requests.
    fn find_admin_pictures(&mut self) -> Task<Msg> {
        let Some(me) = self.chat.as_ref().map(|c| c.me.handle.clone()) else {
            return Task::none();
        };
        let wanted = self.account.admin.unasked(&me);
        if wanted.is_empty() {
            return Task::none();
        }
        self.account_call(
            move |b| {
                Box::pin(async move {
                    let mut found = vec![];
                    for address in wanted {
                        let id = b.avatar_of_actor(address.clone()).await;
                        found.push((address, id.ok().flatten()));
                    }
                    Ok(found)
                })
            },
            |r: Res<Vec<(String, Option<String>)>>| {
                AccountMsg::PicturesFound(r.unwrap_or_default()).into()
            },
        )
    }

    fn load_detail(&self, id: String) -> Task<Msg> {
        self.account_call(
            {
                let id = id.clone();
                move |b| Box::pin(async move { b.admin_user(id).await })
            },
            move |r| match r {
                Ok(detail) => AccountMsg::DetailLoaded(Ok(detail)).into(),
                Err(e) => AccountMsg::DetailFailed(id.clone(), e).into(),
            },
        )
    }

    pub(crate) fn update_account(&mut self, msg: AccountMsg) -> Task<Msg> {
        use AccountMsg as M;
        // One administration request at a time, see `admin_call`.
        if self.account.admin.busy
            && matches!(
                msg,
                M::CreateUser
                    | M::SaveUser
                    | M::SetDisabled(..)
                    | M::SetAdmin(..)
                    | M::DeleteUser(_)
                    | M::UserLink(_)
                    | M::RemoveUserPasskey(..)
                    | M::RevokeSessions(..)
                    | M::MakeSignupLink
                    | M::DeleteSignupLink(_)
                    | M::ToggleSignups
                    | M::ToggleLoginCodes
                    | M::CycleLocal
                    | M::CycleForeign
                    | M::SaveForeignAllow
            )
        {
            return Task::none();
        }
        match msg {
            M::Answer(epoch, answer) => {
                if epoch == self.account.epoch {
                    return self.update_account(*answer);
                }
            }
            M::CancelConfirmation(page) => self.backend.cancel_confirmation(Some(page)),
            M::DetailFailed(id, e) => {
                let ad = &mut self.account.admin;
                ad.notice = Some(e.to_string());
                if ad.picked.as_deref() == Some(id.as_str()) {
                    ad.picked = ad.selected.as_ref().map(|d| d.user.id.clone());
                }
            }
            M::AdminDone(answer) => {
                self.account.admin.busy = false;
                return self.update_account(*answer);
            }
            M::InfoLoaded(Ok(info)) => {
                if self.account.profile == (String::new(), String::new()) || !self.account.busy {
                    self.account.profile = (info.name.clone(), info.email.clone());
                }
                self.account.info = Some(info);
            }
            M::InfoLoaded(Err(e)) => {
                self.account.notice = Some(format!("Could not load your account: {e}"));
            }
            M::HomeCreation(Ok(check)) => self.account.home_creation = Some(check),
            M::HomeCreation(Err(_)) => {}
            M::CreateWhere(other) => {
                self.account.create_check = None;
                if let Some(Dialog::Create(f)) = &mut self.dialog {
                    f.other = other;
                    f.b.clear();
                    f.error = None;
                }
            }
            M::CheckCreation => {
                let Some(Dialog::Create(f)) = &self.dialog else {
                    return Task::none();
                };
                let host = f.b.trim().to_lowercase();
                if host.is_empty() {
                    return Task::none();
                }
                let h = host.clone();
                return self.account_call(
                    move |b| Box::pin(async move { b.creation_check(Some(host)).await }),
                    move |r| AccountMsg::CreationChecked(h.clone(), r).into(),
                );
            }
            M::CreationChecked(host, r) => {
                let check = r.unwrap_or_else(|e| CreationCheck {
                    allowed: false,
                    note: e.to_string(),
                    host: host.clone(),
                });
                self.account.create_check = Some((host, check));
            }
            M::RestoreInput(code) => self.account.restore.code = code,
            M::Restore => {
                let r = &mut self.account.restore;
                let code = r.code.trim().to_owned();
                if r.busy || code.is_empty() {
                    return Task::none();
                }
                r.busy = true;
                r.result = None;
                return self.account_call(
                    move |b| Box::pin(async move { b.restore_from_recovery_code(code).await }),
                    |r| AccountMsg::Restored(r).into(),
                );
            }
            M::Restored(r) => {
                let restore = &mut self.account.restore;
                restore.busy = false;
                match r {
                    Ok(n) => {
                        restore.code.clear();
                        restore.result = Some(Ok(n));
                        // Messages that could not be read before may decrypt now.
                        if let Some(chat) = &mut self.chat {
                            let fx = chat.resync_all();
                            return self.run_effects(fx);
                        }
                    }
                    Err(e) => restore.result = Some(Err(e.to_string())),
                }
            }
            M::Profile(field, value) => {
                if field == 0 {
                    self.account.profile.0 = value;
                } else {
                    self.account.profile.1 = value;
                }
            }
            M::SaveProfile => {
                self.account.busy = true;
                let (name, email) = self.account.profile.clone();
                // Only a new address is confirmed.
                let new_address = self
                    .account
                    .info
                    .as_ref()
                    .is_some_and(|i| !i.email.eq_ignore_ascii_case(email.trim()));
                self.account.notice = new_address
                    .then(|| "Confirm in your browser to save the new email address.".into());
                return self.account_call(
                    move |b| Box::pin(async move { b.update_profile(name, email).await }),
                    |r| AccountMsg::ProfileSaved(r).into(),
                );
            }
            M::ProfileSaved(r) => {
                self.account.busy = false;
                self.account.notice = Some(match r {
                    Ok(()) => "Saved.".to_owned(),
                    Err(e) => format!("Not saved: {e}"),
                });
                return self.load_account();
            }
            M::NewDevice => {
                self.account.confirming_device = true;
                self.account.notice = None;
            }
            M::NewDeviceCancel => self.account.confirming_device = false,
            M::NewDeviceConfirm => {
                if !self.account.confirming_device || self.account.busy {
                    return Task::none();
                }
                self.account.confirming_device = false;
                self.account.busy = true;
                self.account.notice = Some("Confirm in your browser to make the code.".into());
                return self.account_call(
                    |b| Box::pin(async move { b.new_device_link().await }),
                    |r| AccountMsg::LinkMade(r).into(),
                );
            }
            M::LinkMade(r) => {
                self.account.busy = false;
                match r {
                    Ok(link) => {
                        self.account.notice = None;
                        self.account.link = Some(ShownLink::new(link, None));
                    }
                    Err(e) => self.account.notice = Some(format!("Could not make a link: {e}")),
                }
            }
            M::HideLink => {
                let own = self.account.link.take();
                self.account.admin.link = None;
                // Hiding the own code also uses it up, so it cannot be used any more.
                if let Some(shown) = own
                    && !shown.link.code.is_empty()
                {
                    let code = shown.link.code;
                    return self.account_call(
                        move |b| Box::pin(async move { b.cancel_new_device_link(code).await }),
                        |r| AccountMsg::OwnCancelled(r).into(),
                    );
                }
            }
            M::OwnCancelled(r) => {
                if let Err(e) = r {
                    self.account.notice = Some(format!(
                        "The code could not be cancelled and works until it expires: {e}"
                    ));
                }
            }
            M::CopyLink(url) => {
                self.toast_as(crate::theme::ToastKind::Warning, "Copied. Anyone with this link can sign in as you until it is used or expires. Don't share it.");
                return iced::clipboard::write(url);
            }
            M::Arm(what) => {
                self.account.armed = Some(what.clone());
                self.account.admin.armed = Some(what);
            }
            M::RemovePasskey(id) => {
                self.account.armed = None;
                self.account.notice = Some("Confirm in your browser to remove the passkey.".into());
                return self.account_call(
                    move |b| Box::pin(async move { b.remove_my_passkey(id).await }),
                    |r| AccountMsg::OwnDone(r).into(),
                );
            }
            M::ManagePasskeys => {
                self.account.notice =
                    Some("Opening your server's sign-in page in the browser.".into());
                return self.account_call(
                    |b| Box::pin(async move { b.manage_passkeys().await }),
                    |r| AccountMsg::OwnDone(r).into(),
                );
            }
            M::ExportData => {
                if self.account.busy {
                    return Task::none();
                }
                self.account.busy = true;
                self.account.notice = Some("Confirm in your browser to export your data.".into());
                return self.account_call(
                    |b| Box::pin(async move { b.export_my_data().await }),
                    |r| AccountMsg::Exported(r).into(),
                );
            }
            M::Exported(r) => {
                self.account.busy = false;
                self.account.notice = Some(match r {
                    Ok(path) => format!("Your data is saved as {path}."),
                    Err(e) => format!("Could not export your data: {e}"),
                });
            }
            M::DeleteAccount => {
                if self.account.armed.as_deref() != Some("delete-account") || self.account.busy {
                    return Task::none();
                }
                self.account.armed = None;
                self.account.busy = true;
                self.account.notice =
                    Some("Confirm in your browser to delete your account.".into());
                return self.account_call(
                    |b| Box::pin(async move { b.delete_my_account().await }),
                    |r| AccountMsg::AccountDeleted(r).into(),
                );
            }
            M::AccountDeleted(r) => {
                self.account.busy = false;
                match r {
                    Ok(()) => return Task::done(Msg::SignOut),
                    Err(e) => {
                        self.account.notice = Some(format!("Could not delete your account: {e}"));
                    }
                }
            }
            M::OpenMove(finish) => {
                self.account.mv = MoveState::default();
                self.dialog = Some(Dialog::MoveAccount(finish));
                return iced::widget::operation::focus("dialog-input");
            }
            M::MoveInput(v) => {
                self.account.mv.input = v;
                self.account.mv.error = None;
            }
            M::MoveConfirm(on) => self.account.mv.confirmed = on,
            M::MoveSubmit => {
                let Some(Dialog::MoveAccount(finish)) = self.dialog else {
                    return Task::none();
                };
                let mv = &mut self.account.mv;
                if mv.busy || (!finish && !mv.confirmed) {
                    return Task::none();
                }
                let address = mv.input.trim().to_owned();
                if address.parse::<harmony_core::fid::Fid>().is_err() {
                    mv.error = Some("Enter an address like name@server.example.".into());
                    return Task::none();
                }
                mv.busy = true;
                mv.error = None;
                return self.account_call(
                    move |b| {
                        Box::pin(async move {
                            if finish {
                                b.finish_account_move(address).await
                            } else {
                                b.start_account_move(address).await
                            }
                        })
                    },
                    |r| AccountMsg::MoveDone(r).into(),
                );
            }
            M::MoveDone(r) => {
                self.account.mv.busy = false;
                match r {
                    Ok(text) => {
                        self.dialog = None;
                        self.account.notice = Some(text);
                    }
                    Err(e) => self.account.mv.error = Some(e.to_string()),
                }
            }
            M::OwnDone(r) => {
                self.account.notice = match r {
                    Ok(()) => None,
                    Err(e) => Some(e.to_string()),
                };
                return self.load_account();
            }

            // ---- administration
            M::Search(q) => {
                self.account.admin.search.clone_from(&q);
                return self.account_call(
                    move |b| Box::pin(async move { b.admin_users(q).await }),
                    |r| AccountMsg::UsersLoaded(r).into(),
                );
            }
            M::UsersLoaded(Err(e))
            | M::DetailLoaded(Err(e))
            | M::SignupLinksLoaded(Err(e))
            | M::SettingsLoaded(Err(e)) => self.account.admin.notice = Some(e.to_string()),
            M::UsersLoaded(Ok(list)) => {
                self.account.admin.users = Some(list);
                return self.find_admin_pictures();
            }
            M::Select(id) => {
                self.account.admin.armed = None;
                self.account.admin.link = None;
                self.account.admin.picked = Some(id.clone());
                return self.load_detail(id);
            }
            M::DetailLoaded(Ok(detail)) => {
                self.account.admin.picked = Some(detail.user.id.clone());
                self.account.admin.edit = (detail.user.name.clone(), detail.user.email.clone());
                self.account.admin.selected = Some(detail);
                return self.find_admin_pictures();
            }
            M::PicturesFound(found) => self.account.admin.pictures.extend(found),
            M::NewUser(field, value) => {
                let n = &mut self.account.admin.new_user;
                match field {
                    0 => n.0 = value,
                    1 => n.1 = value,
                    _ => n.2 = value,
                }
            }
            M::CreateUser => {
                let (username, email, name) = self.account.admin.new_user.clone();
                return self.admin_call(
                    move |b| {
                        Box::pin(async move { b.admin_create_user(username, email, name).await })
                    },
                    AccountMsg::UserCreated,
                );
            }
            M::UserCreated(r) => match r {
                Ok(user) => {
                    self.account.admin.new_user = Default::default();
                    self.account.admin.notice = Some(format!("Created {}.", user.username));
                    let id = user.id;
                    return Task::batch([self.load_admin(), self.load_detail(id)]);
                }
                Err(e) => {
                    self.account.admin.notice = Some(format!("Could not create the user: {e}"));
                }
            },
            M::Edit(field, value) => {
                if field == 0 {
                    self.account.admin.edit.0 = value;
                } else {
                    self.account.admin.edit.1 = value;
                }
            }
            M::SaveUser => {
                let Some(sel) = &self.account.admin.selected else {
                    return Task::none();
                };
                let id = sel.user.id.clone();
                let (name, email) = self.account.admin.edit.clone();
                self.account.admin.notice = (!sel.user.email.eq_ignore_ascii_case(email.trim()))
                    .then(|| "Confirm in your browser to save the new email address.".into());
                return self.admin_call(
                    move |b| Box::pin(async move { b.admin_update_user(id, name, email).await }),
                    AccountMsg::UserSaved,
                );
            }
            M::UserSaved(r) => match r {
                Ok(user) => {
                    self.account.admin.notice = Some("Saved.".into());
                    // Loading the saved user again would put it back on the screen and
                    // throw away what was typed for another one selected meanwhile.
                    if !self.account.admin.shows(&user.id) {
                        return self.load_admin();
                    }
                    return Task::batch([self.load_admin(), self.load_detail(user.id)]);
                }
                Err(e) => self.account.admin.notice = Some(format!("Not saved: {e}")),
            },
            M::SetDisabled(id, disabled) => {
                self.account.admin.armed = None;
                if disabled {
                    self.account.admin.notice =
                        Some("Confirm in your browser to disable the account.".into());
                }
                return self.admin_call(
                    move |b| {
                        Box::pin(async move { b.admin_set_disabled(id, disabled).await.map(drop) })
                    },
                    AccountMsg::UserChanged,
                );
            }
            M::SetAdmin(id, admin) => {
                self.account.admin.armed = None;
                let me = self.account.admin.selected.as_ref().is_some_and(|d| {
                    self.account
                        .info
                        .as_ref()
                        .is_some_and(|i| i.username == d.user.username)
                });
                self.account.admin.notice = Some(if admin {
                    "Confirm in your browser to make them a server administrator.".into()
                } else {
                    "Removing server administrator...".into()
                });
                let change = move |b: std::sync::Arc<dyn crate::backend::Backend>| {
                    let f: iced::futures::future::BoxFuture<'static, Res<()>> =
                        Box::pin(async move { b.admin_set_admin(id, admin).await.map(drop) });
                    f
                };
                return if me && !admin {
                    self.admin_call(change, AccountMsg::SelfDemoted)
                } else {
                    self.admin_call(change, AccountMsg::UserChanged)
                };
            }
            M::SelfDemoted(r) => match r {
                Ok(()) => {
                    if let Some(i) = &mut self.account.info {
                        i.is_admin = false;
                    }
                    self.account.admin = AdminState::default();
                    if let Some(s) = &mut self.settings {
                        s.tab = crate::app::SettingsTab::Account;
                    }
                    self.toast_as(
                        crate::theme::ToastKind::Warning,
                        "You are no longer a server administrator.",
                    );
                    return self.load_account();
                }
                Err(e) => self.account.admin.notice = Some(format!("Not changed: {e}")),
            },
            M::DeleteUser(id) => {
                self.account.admin.armed = None;
                self.account.admin.notice =
                    Some("Confirm in your browser to delete the user.".into());
                return self.admin_call(
                    move |b| Box::pin(async move { b.admin_delete_user(id).await }),
                    AccountMsg::UserGone,
                );
            }
            M::UserGone(r) => {
                match r {
                    Ok(()) => {
                        self.account.admin.selected = None;
                        self.account.admin.notice = Some("Deleted.".into());
                    }
                    Err(e) => self.account.admin.notice = Some(format!("Not deleted: {e}")),
                }
                return self.load_admin();
            }
            M::UserLink(id) => {
                let Some(sel) = self.account.admin.selected.as_ref() else {
                    return Task::none();
                };
                let name = sel.user.name.clone();
                self.account.admin.notice =
                    Some("Confirm in your browser to make a login link.".into());
                let user = id.clone();
                return self.admin_call(
                    move |b| Box::pin(async move { b.admin_login_link(user).await }),
                    move |r| AccountMsg::UserLinkMade(id.clone(), name.clone(), r),
                );
            }
            M::UserLinkMade(id, name, r) => match r {
                Ok(link) if self.account.admin.shows(&id) => {
                    self.account.admin.notice = None;
                    self.account.admin.link = Some(ShownLink::new(link, Some(name)));
                }
                // Under another user's page it would be handed to the wrong person.
                Ok(_) => {
                    self.account.admin.notice = Some(format!(
                        "The login link for {name} is not shown: somebody else is selected."
                    ));
                }
                Err(e) => self.account.admin.notice = Some(format!("Could not make a link: {e}")),
            },
            M::RemoveUserPasskey(id, passkey) => {
                self.account.admin.armed = None;
                self.account.admin.notice =
                    Some("Confirm in your browser to remove the passkey.".into());
                return self.admin_call(
                    move |b| Box::pin(async move { b.admin_remove_passkey(id, passkey).await }),
                    AccountMsg::UserChanged,
                );
            }
            M::RevokeSessions(id, session) => {
                self.account.admin.armed = None;
                self.account.admin.notice =
                    Some("Confirm in your browser to end the session.".into());
                return self.admin_call(
                    move |b| Box::pin(async move { b.admin_revoke_sessions(id, session).await }),
                    AccountMsg::UserChanged,
                );
            }
            M::UserChanged(r) => {
                self.account.admin.notice = match r {
                    Ok(()) => None,
                    Err(e) => Some(e.to_string()),
                };
                let id = self
                    .account
                    .admin
                    .selected
                    .as_ref()
                    .map(|d| d.user.id.clone());
                let mut tasks = vec![self.load_admin()];
                if let Some(id) = id {
                    tasks.push(self.load_detail(id));
                }
                return Task::batch(tasks);
            }
            M::SignupLinksLoaded(Ok(list)) => self.account.admin.signup_links = Some(list),
            M::MakeSignupLink => {
                return self.admin_call(
                    |b| Box::pin(async move { b.admin_create_signup_link(168, 1).await }),
                    AccountMsg::SignupLinkMade,
                );
            }
            M::SignupLinkMade(r) => {
                match r {
                    Ok(link) => {
                        self.account.admin.link = Some(ShownLink::new(
                            AccessLink {
                                url: link.url.clone(),
                                code: String::new(),
                                expires_at: 0,
                            },
                            Some("a new person (signup link, one use, 7 days)".into()),
                        ));
                    }
                    Err(e) => {
                        self.account.admin.notice = Some(format!("Could not make a link: {e}"));
                    }
                }
                return self.account_call(
                    |b| Box::pin(async move { b.admin_signup_links().await }),
                    |r| AccountMsg::SignupLinksLoaded(r).into(),
                );
            }
            M::DeleteSignupLink(id) => {
                return self.admin_call(
                    move |b| {
                        Box::pin(async move {
                            b.admin_delete_signup_link(id).await?;
                            b.admin_signup_links().await
                        })
                    },
                    AccountMsg::SignupLinksLoaded,
                );
            }
            M::SettingsLoaded(Ok(s)) => {
                self.account.admin.allow_draft.clone_from(&s.foreign_allow);
                self.account.admin.settings = Some(s);
            }
            M::ToggleSignups => return self.save_settings(|s| s.signups = !s.signups),
            M::ToggleLoginCodes => {
                return self.save_settings(|s| s.email_login_codes = !s.email_login_codes);
            }
            M::CycleLocal => {
                return self.save_settings(|s| {
                    s.local_creation = if s.local_creation == "admins" {
                        "everyone"
                    } else {
                        "admins"
                    }
                    .into();
                });
            }
            M::CycleForeign => {
                return self.save_settings(|s| {
                    s.foreign_creation = match s.foreign_creation.as_str() {
                        "nobody" => "allowlist",
                        "allowlist" => "everyone",
                        _ => "nobody",
                    }
                    .into();
                });
            }
            M::ForeignAllow(list) => {
                self.account.admin.allow_draft = list;
            }
            M::SaveForeignAllow => {
                let list = self.account.admin.allow_draft.clone();
                return self.save_settings(move |s| s.foreign_allow = list);
            }
        }
        Task::none()
    }

    /// Sends an administration request: no other is taken until it is answered.
    fn admin_call<T: Send + 'static>(
        &mut self,
        request: impl FnOnce(
            std::sync::Arc<dyn crate::backend::Backend>,
        ) -> iced::futures::future::BoxFuture<'static, Res<T>>
        + Send
        + 'static,
        answer: impl Fn(Res<T>) -> AccountMsg + Send + Sync + 'static,
    ) -> Task<Msg> {
        self.account.admin.busy = true;
        self.account_call(request, move |r| {
            AccountMsg::AdminDone(Box::new(answer(r))).into()
        })
    }

    fn save_settings(&mut self, change: impl FnOnce(&mut AdminSettings)) -> Task<Msg> {
        let Some(mut s) = self.account.admin.settings.clone() else {
            return Task::none();
        };
        change(&mut s);
        self.admin_call(
            move |b| Box::pin(async move { b.admin_set_settings(s).await }),
            AccountMsg::SettingsLoaded,
        )
    }
}

#[cfg(test)]
mod new_device_tests {
    use std::sync::Arc;

    use super::*;
    use crate::mock::MockBackend;

    fn app() -> App {
        let (app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        app
    }

    fn link() -> AccessLink {
        AccessLink {
            url: "http://id/lc/abc123".into(),
            code: "abc123".into(),
            expires_at: 0,
        }
    }

    #[test]
    fn the_warning_comes_first_and_makes_no_code() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::NewDevice);
        assert!(app.account.confirming_device && app.account.link.is_none());
        // Cancelling at the warning does nothing else.
        let _ = app.update_account(AccountMsg::NewDeviceCancel);
        assert!(!app.account.confirming_device && !app.account.busy);
    }

    #[test]
    fn confirming_makes_the_code_and_only_then() {
        let mut app = app();
        // Without the warning, a stray confirm does nothing.
        let _ = app.update_account(AccountMsg::NewDeviceConfirm);
        assert!(!app.account.busy);
        let _ = app.update_account(AccountMsg::NewDevice);
        let _ = app.update_account(AccountMsg::NewDeviceConfirm);
        assert!(app.account.busy && !app.account.confirming_device);
        let _ = app.update_account(AccountMsg::LinkMade(Ok(link())));
        assert!(app.account.link.is_some() && !app.account.busy);
    }

    #[test]
    fn removing_your_own_admin_closes_the_panel_and_changing_another_keeps_it() {
        let mut app = app();
        let me = AdminUserDetail {
            user: AdminUser {
                id: "u0".into(),
                username: "sam".into(),
                is_admin: true,
                ..AdminUser::default()
            },
            ..AdminUserDetail::default()
        };
        app.account.info = Some(AccountInfo {
            username: "sam".into(),
            is_admin: true,
            ..AccountInfo::default()
        });
        app.account.admin.selected = Some(me);
        app.account.admin.armed = Some("adm:u0".into());
        let _ = app.update_account(AccountMsg::SetAdmin("u0".into(), false));
        assert!(app.account.admin.armed.is_none() && app.account.admin.notice.is_some());
        // Someone else's change reloads the user and keeps the panel.
        assert!(app.account.is_admin() && app.account.admin.selected.is_some());
        let _ = app.update_account(AccountMsg::SelfDemoted(Ok(())));
        assert!(!app.account.is_admin());
        assert!(app.account.admin.selected.is_none());
    }

    #[test]
    fn exporting_data_reports_where_it_was_saved() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::ExportData);
        assert!(app.account.busy);
        let _ = app.update_account(AccountMsg::Exported(Ok("/tmp/export1-a@b.test".into())));
        assert!(!app.account.busy);
        assert!(
            app.account
                .notice
                .as_deref()
                .unwrap()
                .contains("/tmp/export1-a@b.test")
        );
        let _ = app.update_account(AccountMsg::ExportData);
        let _ = app.update_account(AccountMsg::Exported(Err(BackendError("no".into()))));
        assert!(app.account.notice.as_deref().unwrap().contains("no"));
    }

    #[test]
    fn deleting_the_account_needs_the_second_click_and_then_signs_out() {
        let mut app = app();
        // Nothing happens without arming first.
        let _ = app.update_account(AccountMsg::DeleteAccount);
        assert!(!app.account.busy);
        let _ = app.update_account(AccountMsg::Arm("delete-account".into()));
        let _ = app.update_account(AccountMsg::DeleteAccount);
        assert!(app.account.busy);
        let _ = app.update_account(AccountMsg::AccountDeleted(Err(BackendError("no".into()))));
        assert!(!app.account.busy && app.account.notice.is_some());
    }

    #[test]
    fn hiding_the_code_drops_it() {
        let mut app = app();
        app.account.link = Some(ShownLink::new(link(), None));
        let _ = app.update_account(AccountMsg::HideLink);
        assert!(app.account.link.is_none());
    }

    #[test]
    fn a_failed_cancel_is_reported() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::OwnCancelled(Err(BackendError("down".into()))));
        assert!(
            app.account
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("expires"))
        );
    }

    fn confirm_asked(notice: Option<&str>) -> bool {
        notice.is_some_and(|n| n.starts_with("Confirm in your browser"))
    }

    fn selected() -> AdminUserDetail {
        AdminUserDetail {
            user: AdminUser {
                id: "u1".into(),
                username: "bea".into(),
                name: "Bea".into(),
                email: "bea@example.org".into(),
                is_admin: false,
                admin_by_config: false,
                disabled: false,
                last_seen: None,
            },
            passkeys: Vec::new(),
            sessions: Vec::new(),
        }
    }

    /// The answer to a login link asked for Bea.
    fn made() -> AccountMsg {
        AccountMsg::AdminDone(Box::new(AccountMsg::UserLinkMade(
            "u1".into(),
            "Bea".into(),
            Ok(link()),
        )))
    }

    #[test]
    fn a_new_email_address_asks_for_the_confirmation_and_a_new_name_does_not() {
        let mut app = app();
        app.account.info = Some(AccountInfo {
            username: "me".into(),
            name: "Me".into(),
            email: "me@example.org".into(),
            is_admin: true,
            passkeys: Vec::new(),
        });
        // The server ignores case, and asks nothing for the same address.
        app.account.profile = ("Me too".into(), "Me@Example.org ".into());
        let _ = app.update_account(AccountMsg::SaveProfile);
        assert!(app.account.notice.is_none());
        app.account.profile.1 = "new@example.org".into();
        let _ = app.update_account(AccountMsg::SaveProfile);
        assert!(confirm_asked(app.account.notice.as_deref()));

        app.account.admin.selected = Some(selected());
        app.account.admin.edit = ("Bee".into(), "BEA@example.org".into());
        let _ = app.update_account(AccountMsg::SaveUser);
        assert!(app.account.admin.notice.is_none());
        app.account.admin.busy = false;
        app.account.admin.edit.1 = "bee@example.org".into();
        let _ = app.update_account(AccountMsg::SaveUser);
        assert!(confirm_asked(app.account.admin.notice.as_deref()));
    }

    #[test]
    fn login_links_and_administrator_rights_ask_for_the_confirmation() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::NewDevice);
        let _ = app.update_account(AccountMsg::NewDeviceConfirm);
        assert!(confirm_asked(app.account.notice.as_deref()));
        let _ = app.update_account(AccountMsg::LinkMade(Ok(link())));
        assert!(app.account.notice.is_none() && !app.account.busy);

        // Somebody without a passkey must get there too.
        let _ = app.update_account(AccountMsg::ManagePasskeys);
        assert!(!confirm_asked(app.account.notice.as_deref()));

        app.account.admin.selected = Some(selected());
        let _ = app.update_account(AccountMsg::UserLink("u1".into()));
        assert!(confirm_asked(app.account.admin.notice.as_deref()));
        let _ = app.update_account(made());
        assert!(app.account.admin.notice.is_none());

        let _ = app.update_account(AccountMsg::SetAdmin("u1".into(), true));
        assert!(confirm_asked(app.account.admin.notice.as_deref()));
        app.account.admin.busy = false;
        let _ = app.update_account(AccountMsg::SetAdmin("u1".into(), false));
        assert!(!confirm_asked(app.account.admin.notice.as_deref()));
    }

    /// The confirmation takes as long as the person does, and they may look at somebody
    /// else meanwhile: a link for Bea must not appear under another name.
    #[test]
    fn a_login_link_answered_for_somebody_no_longer_selected_is_not_shown() {
        let mut app = app();
        app.account.admin.selected = Some(selected());
        let _ = app.update_account(AccountMsg::UserLink("u1".into()));
        let _ = app.update_account(AccountMsg::Select("u2".into()));
        let _ = app.update_account(made());
        assert!(app.account.admin.link.is_none(), "not loaded yet");

        let _ = app.update_account(AccountMsg::DetailLoaded(Ok(selected())));
        let _ = app.update_account(AccountMsg::UserLink("u1".into()));
        let _ = app.update_account(made());
        let link = app.account.admin.link.expect("Bea is selected again");
        assert_eq!(link.for_user.as_deref(), Some("Bea"));
    }

    #[test]
    fn the_administration_takes_one_request_at_a_time() {
        let mut app = app();
        app.account.admin.selected = Some(selected());
        let _ = app.update_account(AccountMsg::UserLink("u1".into()));
        assert!(app.account.admin.busy);
        let asked = app.account.admin.notice.clone();
        let _ = app.update_account(AccountMsg::SetAdmin("u1".into(), false));
        assert_eq!(app.account.admin.notice, asked);

        // Cancelled or failed, the next one is taken.
        let _ = app.update_account(AccountMsg::AdminDone(Box::new(AccountMsg::UserLinkMade(
            "u1".into(),
            "Bea".into(),
            Err(BackendError("The confirmation was cancelled.".into())),
        ))));
        assert!(!app.account.admin.busy);
        let _ = app.update_account(AccountMsg::SetAdmin("u1".into(), false));
        assert!(app.account.admin.busy);
    }

    #[test]
    fn copying_the_link_warns_in_a_toast() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::CopyLink("http://id/lc/x".into()));
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|(t, ..)| t.contains("Don't share"))
        );
    }

    #[test]
    fn moving_the_account_needs_an_address_and_the_confirmation() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::OpenMove(false));
        assert!(matches!(app.dialog, Some(Dialog::MoveAccount(false))));
        // Nothing is sent without an address or without ticking the box.
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(!app.account.mv.busy);
        let _ = app.update_account(AccountMsg::MoveInput("alice".into()));
        let _ = app.update_account(AccountMsg::MoveConfirm(true));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(!app.account.mv.busy, "not an address");
        assert!(app.account.mv.error.is_some());
        let _ = app.update_account(AccountMsg::MoveInput("alice@new.example".into()));
        assert!(app.account.mv.error.is_none());
        let _ = app.update_account(AccountMsg::MoveConfirm(false));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(!app.account.mv.busy, "not confirmed");
        let _ = app.update_account(AccountMsg::MoveConfirm(true));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(app.account.mv.busy);
        // A failure keeps the dialog open and says why; a success closes it with the result.
        let _ = app.update_account(AccountMsg::MoveDone(Err(BackendError("no".into()))));
        assert!(!app.account.mv.busy && app.account.mv.error.as_deref() == Some("no"));
        assert!(app.dialog.is_some());
        let _ = app.update_account(AccountMsg::MoveSubmit);
        let _ = app.update_account(AccountMsg::MoveDone(Ok("saved as /x".into())));
        assert!(app.dialog.is_none());
        assert_eq!(app.account.notice.as_deref(), Some("saved as /x"));
    }

    #[test]
    fn finishing_a_move_needs_no_tick_but_an_address() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::OpenMove(true));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(!app.account.mv.busy);
        let _ = app.update_account(AccountMsg::MoveInput("alice@old.example".into()));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(app.account.mv.busy);
    }

    #[test]
    fn cancel_ends_the_wait_for_the_browser() {
        let backend = Arc::new(MockBackend::new());
        let (mut app, _) = App::boot(
            backend.clone(),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update_account(AccountMsg::ExportData);
        assert!(app.account.busy && confirm_waits(app.account.notice.as_deref()));
        let _ = app.update_account(AccountMsg::CancelConfirmation(
            crate::backend::Page::Account,
        ));
        assert_eq!(backend.cancelled(), 1);
        // The wait ends with a refusal, which leaves the page usable.
        let e = BackendError("cancelled".into());
        let _ = app.update_account(AccountMsg::Exported(Err(e)));
        assert!(!app.account.busy && !confirm_waits(app.account.notice.as_deref()));
    }

    #[test]
    fn signing_out_resets_the_account_and_drops_late_answers() {
        let mut app = app();
        app.account.admin.selected = Some(selected());
        app.account.admin.busy = true;
        app.account.busy = true;
        let epoch = app.account.epoch;
        let _ = app.update(crate::app::Msg::SignedOut);
        assert!(app.account.admin.selected.is_none());
        assert!(!app.account.admin.busy && !app.account.busy);
        // The next administrator waits for their own request; the old answer changes nothing.
        app.account.admin.busy = true;
        let late = AccountMsg::AdminDone(Box::new(AccountMsg::UserLinkMade(
            "u1".into(),
            "Bea".into(),
            Ok(link()),
        )));
        let _ = app.update_account(AccountMsg::Answer(epoch, Box::new(late)));
        assert!(app.account.admin.busy && app.account.admin.link.is_none());
        assert_ne!(app.account.epoch, epoch);
    }

    fn me() -> crate::backend::User {
        crate::backend::User {
            id: crate::backend::UserId::new("b@chat.example.org"),
            name: "B".into(),
            handle: "b@chat.example.org".into(),
            presence: crate::backend::Presence::Online,
            status: crate::status::UserStatus::default(),
            avatar: None,
            bot: false,
            persona: None,
        }
    }

    /// Every way a session ends, and the next sign-in, empties the account pages.
    #[test]
    fn a_session_that_ends_by_itself_resets_the_account_too() {
        use crate::app::Msg;
        let ends: [fn() -> Msg; 2] = [
            || Msg::Event(crate::backend::Event::SessionEnded("bye".into())),
            || Msg::LoggedIn(Ok(me())),
        ];
        for end in ends {
            let backend = Arc::new(MockBackend::new());
            let (mut app, _) = App::boot(
                backend.clone(),
                Arc::new(crate::picker::FixedPicker::default()),
            );
            app.account.admin.selected = Some(selected());
            app.account.admin.busy = true;
            app.account.busy = true;
            let epoch = app.account.epoch;
            let _ = app.update(end());
            assert_eq!(backend.cancelled(), 1);
            assert!(app.account.admin.selected.is_none());
            assert!(!app.account.admin.busy && !app.account.busy);
            app.account.busy = true;
            let late = AccountMsg::Exported(Ok("a.zip".into()));
            let _ = app.update_account(AccountMsg::Answer(epoch, Box::new(late)));
            assert!(app.account.busy && app.account.notice.is_none());
        }
    }

    #[test]
    fn cancel_stays_while_the_page_waits_whatever_the_notice_says() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::ExportData);
        let _ = app.update_account(AccountMsg::ManagePasskeys);
        assert!(waits_line(&app.account).is_some_and(|l| l.1));
        let _ = app.update_account(AccountMsg::OwnDone(Ok(())));
        assert_eq!(waits_line(&app.account), Some(("Working...", true)));
        app.account.busy = false;
        assert_eq!(waits_line(&app.account), None);
        app.account.notice = Some("Saved.".into());
        assert_eq!(waits_line(&app.account), Some(("Saved.", false)));
    }

    #[test]
    fn a_user_that_failed_to_load_leaves_the_one_on_the_screen_picked() {
        let mut app = app();
        app.account.admin.selected = Some(selected());
        let _ = app.update_account(AccountMsg::Select("u2".into()));
        let e = BackendError("gone".into());
        let _ = app.update_account(AccountMsg::DetailFailed("u2".into(), e.clone()));
        assert!(app.account.admin.shows("u1"));
        // A newer choice is not undone by an older failure.
        let _ = app.update_account(AccountMsg::Select("u3".into()));
        let _ = app.update_account(AccountMsg::DetailFailed("u2".into(), e));
        assert_eq!(app.account.admin.picked.as_deref(), Some("u3"));
    }
}

#[cfg(test)]
mod hosting_notice_tests {
    use crate::app::Form;
    use crate::backend::Backend as _;
    use std::sync::Arc;

    use super::*;
    use crate::mock::MockBackend;

    fn app() -> App {
        let (app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        app
    }

    #[test]
    fn the_notice_names_the_host_and_says_who_controls_membership() {
        let n = hosting_notice("chat.example.org", false);
        assert!(
            n.starts_with("chat.example.org will host this community."),
            "{n}"
        );
        assert!(n.contains("end-to-end encrypted"));
        assert!(n.contains("controls who can join"));
        assert!(n.contains("Only create communities on a server you trust."));
    }

    #[test]
    fn the_own_server_is_called_that() {
        let n = hosting_notice("home.example.org", true);
        assert!(
            n.starts_with("Your server, home.example.org, will host this community."),
            "{n}"
        );
        assert!(n.contains("you or the people who run it"), "{n}");
        assert!(!n.contains("Only create communities on a server you trust."));
    }

    #[test]
    fn a_host_not_chosen_yet_still_gets_a_notice() {
        let n = hosting_notice("", false);
        assert!(
            n.starts_with("The server you choose will host this community."),
            "{n}"
        );
        let n = hosting_notice("  ", true);
        assert!(
            n.starts_with("Your server will host this community."),
            "{n}"
        );
    }

    #[test]
    fn the_dialog_notice_follows_the_chosen_place() {
        let mut app = app();
        // Home: the host comes from the home server's answer.
        let _ = app.update_account(AccountMsg::HomeCreation(Ok(CreationCheck {
            allowed: true,
            note: String::new(),
            host: "home.example.org".into(),
        })));
        let f = Form::default();
        assert!(create_notice(&app.account, &f).starts_with("Your server, home.example.org,"));
        // Another server: nothing typed yet.
        let f = Form {
            other: true,
            ..Form::default()
        };
        assert!(create_notice(&app.account, &f).starts_with("The server you choose"));
        // Typed host.
        let f = Form {
            other: true,
            b: " Chat.Other.org ".into(),
            ..Form::default()
        };
        assert!(create_notice(&app.account, &f).starts_with("chat.other.org will host"));
    }

    #[test]
    fn an_empty_code_is_not_sent_and_a_busy_restore_is_not_started_twice() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::Restore);
        assert!(!app.account.restore.busy, "nothing typed, nothing sent");
        let _ = app.update_account(AccountMsg::RestoreInput("  ".into()));
        let _ = app.update_account(AccountMsg::Restore);
        assert!(!app.account.restore.busy);
        let _ = app.update_account(AccountMsg::RestoreInput(" ABCDE-FGHIJ ".into()));
        let _ = app.update_account(AccountMsg::Restore);
        assert!(app.account.restore.busy && app.account.restore.result.is_none());
    }

    #[test]
    fn a_restore_says_how_many_keys_came_back_and_forgets_the_code() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::RestoreInput("ABCDE-FGHIJ".into()));
        let _ = app.update_account(AccountMsg::Restore);
        let done = Restored {
            keys: 12,
            skipped: 0,
        };
        let _ = app.update_account(AccountMsg::Restored(Ok(done)));
        assert!(!app.account.restore.busy);
        assert_eq!(app.account.restore.result, Some(Ok(done)));
        assert!(app.account.restore.code.is_empty(), "the code is not kept");
    }

    #[test]
    fn a_failed_restore_shows_the_error_and_keeps_the_code_to_fix() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::RestoreInput("ABCDE-FGHIJ".into()));
        let _ = app.update_account(AccountMsg::Restore);
        let _ = app.update_account(AccountMsg::Restored(Err(BackendError(
            "that recovery code is not right".into(),
        ))));
        assert!(!app.account.restore.busy);
        assert_eq!(
            app.account.restore.result,
            Some(Err("that recovery code is not right".to_owned()))
        );
        assert_eq!(app.account.restore.code, "ABCDE-FGHIJ");
    }

    #[test]
    fn a_restore_names_what_could_not_be_opened() {
        let text = |keys, skipped| Restored { keys, skipped }.text();
        assert_eq!(text(1, 0), "Restored 1 key.");
        assert_eq!(
            text(4, 1),
            "Restored 4 keys. 1 part of the backup could not be opened, so some older messages may stay unreadable."
        );
        assert_eq!(
            text(0, 3),
            "Restored 0 keys. 3 parts of the backup could not be opened, so some older messages may stay unreadable."
        );
    }

    #[tokio::test]
    async fn the_mock_restores_with_a_good_code_only_when_a_backup_exists() {
        let b = MockBackend::new();
        let code = "7H2KQ-9XM4D-PT8WA-C3N6R-E5VYB".to_owned();
        assert!(
            b.restore_from_recovery_code(code.clone()).await.is_err(),
            "no backup yet"
        );
        let _ = b.create_recovery_code().await.unwrap();
        assert!(b.restore_from_recovery_code("short".into()).await.is_err());
        assert!(b.restore_from_recovery_code(code).await.unwrap().keys > 0);
    }
}

#[cfg(test)]
mod admin_picture_tests {

    use super::*;
    use crate::backend::{AdminUser, Backend};
    use crate::mock::MockBackend;

    fn user(username: &str) -> AdminUser {
        AdminUser {
            id: format!("sso-{username}"),
            username: username.into(),
            name: username.into(),
            email: String::new(),
            is_admin: false,
            admin_by_config: false,
            disabled: false,
            last_seen: None,
        }
    }

    #[test]
    fn the_address_is_the_lowercased_username_at_the_home_server() {
        assert_eq!(
            chat_address("Ada", "sam@harmony.example").as_deref(),
            Some("ada@harmony.example")
        );
        assert_eq!(chat_address("ada", "u-me"), None, "no domain, no lookup");
    }

    #[test]
    fn each_shown_user_is_asked_about_once() {
        let mut ad = AdminState {
            users: Some(vec![user("Ada"), user("bob")]),
            ..AdminState::default()
        };
        assert_eq!(ad.unasked("me@h.org"), ["ada@h.org", "bob@h.org"]);
        assert!(ad.unasked("me@h.org").is_empty());
        ad.users = Some(vec![user("bob"), user("cy")]);
        assert_eq!(ad.unasked("me@h.org"), ["cy@h.org"]);
    }

    #[test]
    fn a_picture_found_is_fetched_from_the_persons_own_server() {
        let mut ad = AdminState::default();
        ad.pictures.insert("ada@h.org".into(), Some("av-1".into()));
        ad.pictures.insert("bob@h.org".into(), None);
        assert_eq!(
            ad.images(),
            [(Some(CommunityId::new("@ada@h.org")), "av-1".to_owned())]
        );
    }

    #[tokio::test]
    async fn an_unknown_address_has_no_picture_and_no_error() {
        let mock = MockBackend::new();
        let found = mock.avatar_of_actor("ada@harmony.example".into()).await;
        assert_eq!(found.unwrap().as_deref(), Some("av-ada"));
        let none = mock.avatar_of_actor("nobody@harmony.example".into()).await;
        assert_eq!(none.unwrap(), None);
    }
}
