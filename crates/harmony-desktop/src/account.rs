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
    AccessLink, AccountInfo, AdminSettings, AdminUser, AdminUserDetail, Approval, BackendError,
    Brought, CommunityId, CreationCheck, Moved, Restored, SignupLinkInfo,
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
    pub(crate) fn new(link: AccessLink, for_user: Option<String>) -> Self {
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

/// Moving the account in short steps (`Dialog::MoveAccount`, web `logic/move.ts`): three to
/// start a move, two to finish one.
#[derive(Default)]
pub struct MoveState {
    /// Counts the dialogs opened: a late answer belongs to the one that asked.
    pub run: u64,
    /// The dialog of this run finishes a move; else it starts one.
    pub finish: bool,
    /// From 1.
    pub step: u8,
    /// The other account's address; kept when going back.
    pub input: String,
    pub busy: bool,
    pub error: Option<String>,
    /// Both sides have confirmed.
    pub active: bool,
    /// Where the new account finishes a started move ([`Moved::link`]).
    pub link: Option<String>,
    /// What came along, once a move is finished.
    pub brought: Option<Brought>,
    /// The last "Try again" did not reach everything either.
    pub still_failed: bool,
}

/// The server a link leads to, for its button.
pub fn link_host(link: &str) -> &str {
    let rest = link.split_once("://").map_or(link, |(_, rest)| rest);
    rest.split_once('/').map_or(rest, |(host, _)| host)
}

/// No community takes a move that a device which is not approved started.
pub const NOT_APPROVED: &str = "Approve this device first, or start the move from another device.";

/// Starts a move, unless this device still waits for approval.
pub async fn start_move(
    backend: std::sync::Arc<dyn crate::backend::Backend>,
    new_account: String,
) -> Res<Moved> {
    // A server that cannot say does not stop the move: starting it then says why.
    if matches!(backend.approval().await, Ok(Approval::Waiting)) {
        return Err(BackendError(NOT_APPROVED.into()));
    }
    backend.start_account_move(new_account).await
}

/// After a "Try again" that changed nothing for the better.
pub const STILL_NO_ANSWER: &str = "Still no answer. Try again later.";

/// What to say about the communities of a finished move; only what applies.
pub fn brought_lines(brought: &Brought) -> Vec<String> {
    let mut lines = Vec::new();
    match brought.moved {
        0 => {}
        1 => lines.push("1 community came along".into()),
        n => lines.push(format!("{n} communities came along")),
    }
    if !brought.failed.is_empty() {
        lines.push(format!("Could not reach: {}", brought.failed.join(", ")));
    }
    if brought.refused > 0 {
        lines.push("Some communities don't let your new server in".into());
    }
    if brought.restart {
        lines.push("Start the move again from your old account, then finish it here.".into());
    }
    lines
}

/// An old server wants proof from the key of every device.
pub const OTHER_DEVICES: &str = "This server needs your other devices signed out first. Sign them out in Settings, then try again.";

/// Why a move failed, without codes, statuses or certificate numbers.
pub fn move_error(raw: &str) -> String {
    if raw.contains("key trial for certificate") {
        return OTHER_DEVICES.into();
    }
    let detail = raw
        .strip_prefix("the server answered ")
        .and_then(|rest| rest.split_once(": "))
        .map(|(_, detail)| detail.trim_end_matches('.'));
    let Some(detail) = detail else {
        return raw.to_owned();
    };
    let mut chars = detail.chars();
    let first = chars.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(chars).chain(['.']).collect()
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
    pub busy: bool,
    pub notice: Option<String>,
    /// Whether the user may create a community on the home server.
    pub home_creation: Option<CreationCheck>,
    /// The answer of the host typed in the create dialog (host, answer).
    pub create_check: Option<(String, CreationCheck)>,
    pub armed: Option<String>,
    pub admin: AdminState,
    /// The administration's "Servers" tab.
    pub servers: crate::servers::ServersState,
    /// Its tabs, "Reports" and "Communities".
    pub operator: crate::operator::OperatorState,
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
    /// Hides the link made for somebody else.
    HideLink,
    /// Copies a link and reminds the user what it allows.
    CopyLink(String),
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
    /// The step's button, also Enter.
    MoveSubmit,
    /// Opens the new server's web app at "Finish a move".
    MoveOpenLink,
    MoveBack,
    /// The answer for the dialog of this run.
    MoveDone(u64, Res<Moved>),
    MoveRetry,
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
    Servers(crate::servers::ServersMsg),
    Operator(crate::operator::OperatorMsg),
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
    pub(crate) fn account_call<T: Send + 'static>(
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

    fn move_submit(&mut self) -> Task<Msg> {
        let Some(Dialog::MoveAccount(finish)) = self.dialog else {
            return Task::none();
        };
        let mv = &mut self.account.mv;
        if mv.busy {
            return Task::none();
        }
        if mv.step == if finish { 2 } else { 3 } {
            self.dialog = None;
            return Task::none();
        }
        let address = mv.input.trim().to_owned();
        if mv.step == 1 {
            if address.is_empty() {
                return Task::none();
            }
            if address.parse::<harmony_core::fid::Fid>().is_err() {
                mv.error = Some("Enter an address like name@server.example.".into());
                return Task::none();
            }
            mv.input.clone_from(&address);
            if !finish {
                mv.step = 2;
                return Task::none();
            }
        }
        mv.busy = true;
        mv.error = None;
        let run = mv.run;
        self.account_call(
            move |b| {
                Box::pin(async move {
                    if finish {
                        b.finish_account_move(address).await
                    } else {
                        start_move(b, address).await
                    }
                })
            },
            move |r| AccountMsg::MoveDone(run, r).into(),
        )
    }

    /// Runs "Finish a move" again, for what could not be brought the first time.
    fn move_retry(&mut self) -> Task<Msg> {
        let mv = &mut self.account.mv;
        if mv.busy || mv.brought.is_none() {
            return Task::none();
        }
        (mv.busy, mv.still_failed) = (true, false);
        let (run, address) = (mv.run, mv.input.clone());
        self.account_call(
            move |b| Box::pin(async move { b.finish_account_move(address).await }),
            move |r| AccountMsg::MoveDone(run, r).into(),
        )
    }

    fn move_done(&mut self, run: u64, r: Res<Moved>) -> Task<Msg> {
        if let Ok(Moved {
            file: Some(file), ..
        }) = &r
        {
            self.account.notice = Some(format!("Your data is saved as {file}."));
        }
        let mv = &mut self.account.mv;
        if run != mv.run {
            return Task::none();
        }
        mv.busy = false;
        let open = matches!(self.dialog, Some(Dialog::MoveAccount(_)));
        match r {
            // Closed while waiting: it has happened all the same, so say what is left.
            Ok(moved) if open || self.dialog.is_none() => {
                let finish = mv.finish;
                (mv.step, mv.active) = (if finish { 2 } else { 3 }, moved.active);
                mv.link = moved.link;
                // A try again adds to what had come already.
                if let Some(mut now) = moved.brought {
                    mv.still_failed = mv.brought.is_some() && !now.failed.is_empty();
                    now.moved += mv.brought.as_ref().map_or(0, |b| b.moved);
                    mv.brought = Some(now);
                }
                mv.error = None;
                self.dialog = Some(Dialog::MoveAccount(finish));
            }
            // The move is done: a failed try again leaves what was said.
            Err(e) if open && mv.brought.is_none() => {
                mv.error = Some(move_error(&e.to_string()));
            }
            Err(_) if open => mv.still_failed = true,
            _ => {}
        }
        Task::none()
    }

    /// After every message: a closed dialog stops waiting for the browser.
    pub(crate) fn sync_move(&mut self) {
        if !matches!(self.dialog, Some(Dialog::MoveAccount(_)))
            && std::mem::take(&mut self.account.mv.busy)
        {
            self.backend
                .cancel_confirmation(Some(crate::backend::Page::Account));
        }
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
            M::Servers(m) => return self.update_servers(m),
            M::Operator(m) => return self.update_operator(m),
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
                    self.own.name_draft = Some(value);
                } else {
                    self.account.profile.1 = value;
                }
            }
            M::SaveProfile => {
                self.account.busy = true;
                self.own.rename = None;
                let typed = self.own.name_draft.as_deref().map(str::trim);
                if let Some(typed) = typed.filter(|n| !n.is_empty()) {
                    let account = self.account.info.as_ref().map(|i| i.name.as_str());
                    let shown = crate::own_profile::name_shown(
                        None,
                        self.own.profile.as_ref(),
                        account.unwrap_or_default(),
                    );
                    if typed != shown {
                        self.own.rename = Some(typed.to_owned());
                    }
                    self.account.profile.0 = typed.to_owned();
                }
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
                let saved = r.is_ok();
                self.account.notice = Some(match r {
                    Ok(()) => "Saved.".to_owned(),
                    Err(e) => format!("Not saved: {e}"),
                });
                if saved {
                    return Task::batch([self.rename_own(), self.load_account()]);
                }
                return self.load_account();
            }
            M::HideLink => self.account.admin.link = None,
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
                self.account.mv = MoveState {
                    run: self.account.mv.run + 1,
                    finish,
                    step: 1,
                    ..MoveState::default()
                };
                self.dialog = Some(Dialog::MoveAccount(finish));
                return iced::widget::operation::focus("dialog-input");
            }
            M::MoveInput(v) => {
                self.account.mv.input = v;
                self.account.mv.error = None;
            }
            M::MoveBack => {
                let mv = &mut self.account.mv;
                if mv.step == 2 && !mv.busy {
                    (mv.step, mv.error) = (1, None);
                    return iced::widget::operation::focus("dialog-input");
                }
            }
            M::MoveSubmit => return self.move_submit(),
            M::MoveRetry => return self.move_retry(),
            M::MoveOpenLink => {
                if let Some(link) = &self.account.mv.link {
                    self.backend.open_url(link.clone());
                }
            }
            M::MoveDone(run, r) => return self.move_done(run, r),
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

    fn moved(active: bool) -> Moved {
        Moved {
            active,
            file: None,
            link: None,
            brought: None,
        }
    }

    /// An answer to "Finish a move" that was confirmed.
    fn finished(moved_: usize, failed: &[&str]) -> Moved {
        Moved {
            brought: Some(Brought {
                moved: moved_,
                failed: failed.iter().map(|h| (*h).to_owned()).collect(),
                ..Brought::default()
            }),
            ..moved(true)
        }
    }

    fn finish_a_move(app: &mut App) -> u64 {
        let _ = app.update_account(AccountMsg::OpenMove(true));
        let _ = app.update_account(AccountMsg::MoveInput("alice@old.example".into()));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        app.account.mv.run
    }

    #[test]
    fn try_again_after_a_finished_move_adds_what_came() {
        let mut app = app();
        let run = finish_a_move(&mut app);
        // Nothing to try again before there is an answer.
        let _ = app.update_account(AccountMsg::MoveRetry);
        let _ = app.update_account(AccountMsg::MoveDone(run, Ok(finished(1, &["b.example"]))));
        let _ = app.update_account(AccountMsg::MoveRetry);
        assert!(app.account.mv.busy);
        let _ = app.update_account(AccountMsg::MoveDone(run, Ok(finished(2, &[]))));
        let mv = &app.account.mv;
        assert!(mv.step == 2 && !mv.busy && mv.active);
        let brought = mv.brought.as_ref().unwrap();
        assert!(brought.moved == 3 && brought.failed.is_empty());
    }

    #[test]
    fn a_try_again_that_fails_never_makes_the_move_look_failed() {
        let mut app = app();
        let run = finish_a_move(&mut app);
        let _ = app.update_account(AccountMsg::MoveDone(run, Ok(finished(1, &["old.example"]))));
        let _ = app.update_account(AccountMsg::MoveRetry);
        let offline = Err(BackendError("offline".into()));
        let _ = app.update_account(AccountMsg::MoveDone(run, offline));
        let mv = &app.account.mv;
        assert!(!mv.busy && mv.active && mv.error.is_none());
        assert_eq!(mv.brought.as_ref().unwrap().failed, ["old.example"]);
    }

    #[test]
    fn a_try_again_that_fails_says_so_and_one_that_works_does_not() {
        let mut app = app();
        let run = finish_a_move(&mut app);
        let first = Ok(finished(0, &["b.example"]));
        let _ = app.update_account(AccountMsg::MoveDone(run, first));
        assert!(!app.account.mv.still_failed);
        // Some server still does not answer, then nor does the old one.
        for answer in [
            Ok(finished(0, &["b.example"])),
            Err(BackendError("offline".into())),
        ] {
            let _ = app.update_account(AccountMsg::MoveRetry);
            assert!(!app.account.mv.still_failed, "not while it tries");
            let _ = app.update_account(AccountMsg::MoveDone(run, answer));
            let mv = &app.account.mv;
            assert!(mv.still_failed && mv.active && mv.error.is_none());
        }
        let _ = app.update_account(AccountMsg::MoveRetry);
        let _ = app.update_account(AccountMsg::MoveDone(run, Ok(finished(1, &[]))));
        assert!(!app.account.mv.still_failed);
    }

    #[test]
    fn only_what_applies_is_said_about_the_communities() {
        assert!(brought_lines(&Brought::default()).is_empty());
        let one = Brought {
            moved: 1,
            ..Brought::default()
        };
        assert_eq!(brought_lines(&one), ["1 community came along"]);
        let all = Brought {
            moved: 3,
            failed: vec!["a.example".into(), "b.example".into()],
            refused: 2,
            restart: true,
        };
        assert_eq!(
            brought_lines(&all),
            [
                "3 communities came along",
                "Could not reach: a.example, b.example",
                "Some communities don't let your new server in",
                "Start the move again from your old account, then finish it here.",
            ]
        );
    }

    #[tokio::test]
    async fn a_device_that_is_not_approved_does_not_start_a_move() {
        let backend = Arc::new(MockBackend::new());
        let started = start_move(backend.clone(), "alice@new.example".into()).await;
        assert!(started.is_ok());
        backend.wait_for_approval();
        let refused = start_move(backend, "alice@new.example".into()).await;
        assert_eq!(refused, Err(BackendError(NOT_APPROVED.into())));
    }

    #[test]
    fn what_is_left_has_the_link_to_the_new_server() {
        let link = "https://chat.new.example/settings?finish-move=alice%40old.example";
        let mut app = app();
        let run = start_a_move(&mut app);
        let _ = app.update_account(AccountMsg::MoveSubmit);
        let answer = Ok(Moved {
            link: Some(link.into()),
            ..moved(false)
        });
        let _ = app.update_account(AccountMsg::MoveDone(run, answer));
        assert_eq!(app.account.mv.link.as_deref(), Some(link));
        assert_eq!(link_host(link), "chat.new.example");
        // Opening it leaves the dialog as it is, to come back to.
        let _ = app.update_account(AccountMsg::MoveOpenLink);
        assert!(matches!(app.dialog, Some(Dialog::MoveAccount(false))));
        // Another run starts without it.
        let _ = app.update_account(AccountMsg::OpenMove(false));
        assert!(app.account.mv.link.is_none());
    }

    fn start_a_move(app: &mut App) -> u64 {
        let _ = app.update_account(AccountMsg::OpenMove(false));
        let _ = app.update_account(AccountMsg::MoveInput("alice@new.example".into()));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        app.account.mv.run
    }

    #[test]
    fn a_move_goes_from_the_address_to_the_confirmation_to_what_is_left() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::OpenMove(false));
        assert!(matches!(app.dialog, Some(Dialog::MoveAccount(false))));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        let _ = app.update_account(AccountMsg::MoveInput("alice".into()));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert_eq!(app.account.mv.step, 1, "not an address");
        assert!(app.account.mv.error.is_some());
        let _ = app.update_account(AccountMsg::MoveInput(" alice@new.example ".into()));
        assert!(app.account.mv.error.is_none());
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(app.account.mv.step == 2 && !app.account.mv.busy);
        // Enter goes on from a step without a field.
        let _ = app.update(Msg::AddDevice(crate::add_device::AddMsg::Enter));
        assert!(app.account.mv.busy);
        let run = app.account.mv.run;
        let file = Some("/x".to_owned());
        let answer = Ok(Moved {
            active: false,
            file,
            link: None,
            brought: None,
        });
        let _ = app.update_account(AccountMsg::MoveDone(run, answer));
        let mv = &app.account.mv;
        assert!(mv.step == 3 && !mv.busy && !mv.active);
        assert_eq!(
            app.account.notice.as_deref(),
            Some("Your data is saved as /x.")
        );
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(app.dialog.is_none());
    }

    #[test]
    fn back_in_a_move_keeps_the_address() {
        let mut app = app();
        start_a_move(&mut app);
        let _ = app.update_account(AccountMsg::MoveBack);
        assert_eq!(app.account.mv.step, 1);
        assert_eq!(app.account.mv.input, "alice@new.example");
    }

    #[test]
    fn a_move_the_new_account_had_confirmed_is_done() {
        let mut app = app();
        let run = start_a_move(&mut app);
        let _ = app.update_account(AccountMsg::MoveSubmit);
        let _ = app.update_account(AccountMsg::MoveDone(run, Ok(moved(true))));
        assert!(app.account.mv.step == 3 && app.account.mv.active);
    }

    #[test]
    fn a_failed_move_stays_in_its_step_and_can_be_tried_again() {
        let mut app = app();
        let run = start_a_move(&mut app);
        let _ = app.update_account(AccountMsg::MoveSubmit);
        let no = Err(BackendError("no".into()));
        let _ = app.update_account(AccountMsg::MoveDone(run, no));
        let mv = &app.account.mv;
        assert!(mv.step == 2 && !mv.busy && mv.error.as_deref() == Some("no"));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(app.account.mv.busy && app.account.mv.error.is_none());
    }

    #[test]
    fn closing_while_a_move_waits_for_the_browser_leaves_nothing_busy() {
        let backend = Arc::new(MockBackend::new());
        let (mut app, _) = App::boot(
            backend.clone(),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let run = start_a_move(&mut app);
        let _ = app.update_account(AccountMsg::MoveSubmit);
        let _ = app.update(Msg::CloseDialog);
        assert_eq!(backend.cancelled(), 1);
        assert!(!app.account.mv.busy);
        // It went through all the same: what is left is said.
        let _ = app.update_account(AccountMsg::MoveDone(run, Ok(moved(false))));
        assert!(matches!(app.dialog, Some(Dialog::MoveAccount(false))));
        assert_eq!(app.account.mv.step, 3);
        // An answer to an earlier dialog leaves a new one alone.
        let _ = app.update_account(AccountMsg::OpenMove(false));
        let _ = app.update_account(AccountMsg::MoveDone(run, Ok(moved(false))));
        assert!(app.account.mv.step == 1 && app.account.mv.input.is_empty());
    }

    #[test]
    fn finishing_a_move_is_one_question_and_its_answer() {
        let mut app = app();
        let _ = app.update_account(AccountMsg::OpenMove(true));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(!app.account.mv.busy);
        let _ = app.update_account(AccountMsg::MoveInput("alice@old.example".into()));
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(app.account.mv.busy);
        let run = app.account.mv.run;
        let _ = app.update_account(AccountMsg::MoveDone(run, Ok(moved(false))));
        assert!(app.account.mv.step == 2 && !app.account.mv.active);
        let _ = app.update_account(AccountMsg::MoveSubmit);
        assert!(app.dialog.is_none());
    }

    #[test]
    fn why_a_move_was_refused_is_said_in_plain_words() {
        for refusal in [
            "the server answered 403: the key trial for certificate 9 is missing or does not verify",
            "Forbidden (403): the key trial for certificate 12 is missing or does not verify",
        ] {
            assert_eq!(move_error(refusal), OTHER_DEVICES);
        }
        assert_eq!(
            move_error("the server answered 409: the source confirmed another target"),
            "The source confirmed another target."
        );
        assert_eq!(move_error("cancelled"), "cancelled");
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
