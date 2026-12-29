// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The administration's "Reports" and "Communities" tabs, and reporting another server. The
//! state, the messages and what they do; the pages are in `view_operator`.

use iced::Task;

use crate::account::AccountMsg;
use crate::app::{App, Dialog, Msg, REPORT_REASONS};
use crate::backend::{
    AdminCommunityInfo, AdminCommunityPage, AdminUser, BackendError, CommunityId, Page,
    ReportDetail, ReportInfo, ReportKind, ReportPage, ReportStatus,
};
use crate::theme::ToastKind;

type Res<T> = Result<T, BackendError>;

/// The domain of an address `name@domain`, without port; empty without one.
pub fn domain_of(address: &str) -> String {
    let Some((_, domain)) = address.rsplit_once('@') else {
        return String::new();
    };
    let domain = domain.to_lowercase();
    match domain.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name.to_owned(),
        _ => domain,
    }
}

/// The server of somebody at `address`, when it is another one than `mine`'s.
pub fn other_server(address: &str, mine: &str) -> Option<String> {
    let (theirs, own) = (domain_of(address), domain_of(mine));
    (!theirs.is_empty() && !own.is_empty() && theirs != own).then_some(theirs)
}

pub fn report_title(r: &ReportInfo) -> String {
    match &r.reason {
        Some(reason) if r.kind != ReportKind::Request => REPORT_REASONS
            .iter()
            .find(|(key, _)| key == reason)
            .map_or_else(|| reason.clone(), |(_, label)| (*label).to_owned()),
        _ => "Message request".to_owned(),
    }
}

pub fn report_about(r: &ReportInfo) -> &str {
    r.author
        .as_deref()
        .or(r.domain.as_deref())
        .unwrap_or("unknown")
}

pub fn report_place(r: &ReportInfo) -> &str {
    if r.kind == ReportKind::Server {
        return "The whole server";
    }
    r.community
        .as_ref()
        .map_or("Direct message", |c| c.name.as_str())
}

/// The tabs of the administration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AdminTab {
    #[default]
    People,
    Reports,
    Communities,
    Servers,
}

/// The report inbox.
#[derive(Default)]
pub struct Reports {
    /// The closed ones show, not the open ones.
    pub closed: bool,
    /// The page shown, from 1.
    pub page: u64,
    pub pages: u64,
    /// All open reports.
    pub open: u64,
    pub list: Option<Vec<ReportInfo>>,
    /// The report that shows in place of the list.
    pub selected: Option<ReportDetail>,
    pub busy: bool,
    pub notice: Option<String>,
    /// What was done from the report on the screen.
    pub done: Option<String>,
    /// Only the answer to the last question counts, for the list and for a report.
    pub asked: u64,
    pub shown: u64,
}

/// The server's communities.
#[derive(Default)]
pub struct Communities {
    pub search: String,
    pub page: u64,
    pub pages: u64,
    pub list: Option<Vec<AdminCommunityInfo>>,
    /// The community whose details show in place of the list.
    pub selected: Option<AdminCommunityInfo>,
    /// "Open again" is under way, perhaps waiting for the browser.
    pub busy: bool,
    pub notice: Option<String>,
    pub asked: u64,
}

#[derive(Default)]
pub struct OperatorState {
    pub tab: AdminTab,
    pub reports: Reports,
    pub communities: Communities,
}

/// The "Close community" dialog.
#[derive(Debug, Clone)]
pub struct CloseForm {
    pub id: CommunityId,
    pub name: String,
    pub note: String,
    pub error: Option<String>,
    pub busy: bool,
}

/// The "Delete for good" dialog, which wants the name typed.
#[derive(Debug, Clone)]
pub struct DeleteForm {
    pub id: CommunityId,
    pub name: String,
    pub typed: String,
    pub error: Option<String>,
    pub busy: bool,
}

impl DeleteForm {
    pub fn ready(&self) -> bool {
        !self.busy && self.typed.trim() == self.name
    }
}

/// The "Report this server" dialog; `reason` is an index into [`REPORT_REASONS`].
#[derive(Debug, Clone)]
pub struct ServerReportForm {
    pub domain: String,
    /// The own server, whose administrator gets it.
    pub own: String,
    pub reason: usize,
    pub comment: String,
    pub error: Option<String>,
    pub busy: bool,
}

/// Messages of these pages; they travel as `AccountMsg::Operator`, so that the answers to an
/// earlier sign-in are dropped.
#[derive(Debug, Clone)]
pub enum OperatorMsg {
    Tab(AdminTab),
    /// "Open" or "Closed" reports.
    View(bool),
    Turn(u64),
    Listed(u64, Res<ReportPage>),
    Show(ReportKind, String),
    Shown(u64, Res<ReportDetail>),
    Back,
    Status(ReportStatus),
    StatusSet(Res<ReportDetail>),
    /// "Show person", by username.
    Person(String),
    PersonFound(String, Res<Vec<AdminUser>>),
    Search(String),
    TurnCommunities(u64),
    CommunitiesListed(u64, Res<AdminCommunityPage>),
    Open(Option<AdminCommunityInfo>),
    AskClose(CommunityId, String),
    Note(String),
    Close,
    Closed(Res<AdminCommunityInfo>),
    Reopen,
    Reopened(CommunityId, Res<()>),
    AskDelete,
    Typed(String),
    Delete,
    Deleted(Res<()>),
    /// "Cancel" while the browser is waited for.
    Cancel,
    /// Asks about reporting the server of this domain.
    ReportServer(String),
    Reason(usize),
    Comment(String),
    SendServerReport,
    ServerReported(Res<()>),
}

impl From<OperatorMsg> for Msg {
    fn from(m: OperatorMsg) -> Self {
        Self::Account(AccountMsg::Operator(m))
    }
}

impl App {
    /// Opening the administration starts at "People"; the reports are read for their number.
    pub(crate) fn open_admin(&mut self) -> Task<Msg> {
        let o = &mut self.account.operator;
        *o = OperatorState {
            reports: Reports {
                asked: o.reports.asked,
                shown: o.reports.shown,
                open: o.reports.open,
                page: 1,
                ..Reports::default()
            },
            communities: Communities {
                asked: o.communities.asked,
                page: 1,
                ..Communities::default()
            },
            ..OperatorState::default()
        };
        Task::batch([self.load_admin(), self.load_reports()])
    }

    fn load_reports(&mut self) -> Task<Msg> {
        let r = &mut self.account.operator.reports;
        r.asked += 1;
        let (ask, closed, page) = (r.asked, r.closed, r.page.max(1));
        self.account_call(
            move |b| Box::pin(async move { b.admin_reports(closed, page).await }),
            move |r| OperatorMsg::Listed(ask, r).into(),
        )
    }

    fn load_communities(&mut self) -> Task<Msg> {
        let c = &mut self.account.operator.communities;
        c.asked += 1;
        let (ask, search, page) = (c.asked, c.search.clone(), c.page.max(1));
        self.account_call(
            move |b| Box::pin(async move { b.admin_communities(search, page).await }),
            move |r| OperatorMsg::CommunitiesListed(ask, r).into(),
        )
    }

    pub(crate) fn update_operator(&mut self, msg: OperatorMsg) -> Task<Msg> {
        use OperatorMsg as M;
        let o = &mut self.account.operator;
        match msg {
            M::Tab(tab) => {
                o.tab = tab;
                match tab {
                    AdminTab::People => return self.load_admin(),
                    AdminTab::Reports => {
                        o.reports.selected = None;
                        o.reports.notice = None;
                        o.reports.done = None;
                        o.reports.shown += 1;
                        return self.load_reports();
                    }
                    AdminTab::Communities => {
                        o.communities.selected = None;
                        o.communities.notice = None;
                        return self.load_communities();
                    }
                    AdminTab::Servers => return self.open_servers(),
                }
            }
            M::View(closed) => {
                let r = &mut o.reports;
                r.closed = closed;
                r.page = 1;
                r.list = None;
                r.selected = None;
                r.notice = None;
                r.done = None;
                r.shown += 1;
                return self.load_reports();
            }
            M::Turn(page) => {
                o.reports.page = page.max(1);
                return self.load_reports();
            }
            M::Listed(ask, answer) if ask == o.reports.asked => match answer {
                // The last one of the last page went away.
                Ok(list) if o.reports.page > list.pages.max(1) => {
                    o.reports.page = list.pages.max(1);
                    return self.load_reports();
                }
                Ok(list) => {
                    o.reports.list = Some(list.reports);
                    o.reports.pages = list.pages;
                    o.reports.open = list.open;
                }
                Err(e) => o.reports.notice = Some(format!("Could not load the reports: {e}")),
            },
            M::Show(kind, id) => {
                o.reports.notice = None;
                o.reports.done = None;
                o.reports.shown += 1;
                let ask = o.reports.shown;
                return self.account_call(
                    move |b| Box::pin(async move { b.admin_report(kind, id).await }),
                    move |r| OperatorMsg::Shown(ask, r).into(),
                );
            }
            M::Shown(ask, answer) if ask == o.reports.shown => match answer {
                Ok(detail) => o.reports.selected = Some(detail),
                Err(e) => o.reports.notice = Some(e.0),
            },
            M::Back => {
                o.reports.selected = None;
                o.reports.notice = None;
                o.reports.done = None;
                o.reports.shown += 1;
            }
            M::Status(status) => {
                let r = &mut o.reports;
                let Some(detail) = &r.selected else {
                    return Task::none();
                };
                if r.busy {
                    return Task::none();
                }
                let (kind, id) = (detail.report.kind, detail.report.id.clone());
                r.busy = true;
                r.notice = None;
                return self.account_call(
                    move |b| {
                        Box::pin(async move { b.admin_set_report_status(kind, id, status).await })
                    },
                    |r| OperatorMsg::StatusSet(r).into(),
                );
            }
            M::StatusSet(answer) => {
                let r = &mut o.reports;
                r.busy = false;
                match answer {
                    Ok(changed) => {
                        let same = r.selected.as_ref().is_some_and(|d| {
                            d.report.id == changed.report.id && d.report.kind == changed.report.kind
                        });
                        if same {
                            r.selected = Some(changed);
                        }
                        return self.load_reports();
                    }
                    Err(e) => r.notice = Some(e.0),
                }
            }
            M::Person(username) => {
                o.tab = AdminTab::People;
                self.account.admin.search.clone_from(&username);
                let asked = username.clone();
                return Task::batch([
                    self.load_admin(),
                    self.account_call(
                        move |b| Box::pin(async move { b.admin_users(asked).await }),
                        move |r| OperatorMsg::PersonFound(username.clone(), r).into(),
                    ),
                ]);
            }
            M::PersonFound(username, answer) => {
                let found = answer
                    .ok()
                    .and_then(|users| users.into_iter().find(|u| u.username == username));
                if let Some(user) = found {
                    return self.update_account(AccountMsg::Select(user.id));
                }
            }
            M::Search(search) => {
                o.communities.search = search;
                o.communities.page = 1;
                return self.load_communities();
            }
            M::TurnCommunities(page) => {
                o.communities.page = page.max(1);
                return self.load_communities();
            }
            M::CommunitiesListed(ask, answer) if ask == o.communities.asked => match answer {
                Ok(list) if o.communities.page > list.pages.max(1) => {
                    o.communities.page = list.pages.max(1);
                    return self.load_communities();
                }
                Ok(list) => {
                    o.communities.list = Some(list.communities);
                    o.communities.pages = list.pages;
                }
                Err(e) => {
                    o.communities.notice = Some(format!("Could not load the communities: {e}"));
                }
            },
            M::Listed(..) | M::Shown(..) | M::CommunitiesListed(..) => {}
            M::Open(community) => {
                o.communities.selected = community;
                o.communities.notice = None;
            }
            M::AskClose(id, name) => {
                return self.update(Msg::OpenDialog(Dialog::CloseCommunity(CloseForm {
                    id,
                    name,
                    note: String::new(),
                    error: None,
                    busy: false,
                })));
            }
            M::Note(note) => {
                if let Some(Dialog::CloseCommunity(f)) = &mut self.dialog {
                    f.note = note;
                }
            }
            M::Close => {
                let Some(Dialog::CloseCommunity(f)) = &mut self.dialog else {
                    return Task::none();
                };
                if f.busy {
                    return Task::none();
                }
                f.busy = true;
                f.error = None;
                let (id, note) = (f.id.clone(), f.note.clone());
                return self.account_call(
                    move |b| Box::pin(async move { b.admin_close_community(id, note).await }),
                    |r| OperatorMsg::Closed(r).into(),
                );
            }
            M::Closed(answer) => match answer {
                Ok(closed) => {
                    if matches!(&self.dialog, Some(Dialog::CloseCommunity(f)) if f.id == closed.id)
                    {
                        self.dialog = None;
                    }
                    if o.tab == AdminTab::Reports {
                        o.reports.done = Some(format!("Closed {}.", closed.name));
                    }
                    if o.communities
                        .selected
                        .as_ref()
                        .is_some_and(|c| c.id == closed.id)
                    {
                        o.communities.selected = Some(closed);
                    }
                    return self.load_communities();
                }
                Err(e) => match &mut self.dialog {
                    Some(Dialog::CloseCommunity(f)) => {
                        f.busy = false;
                        f.error = Some(e.0);
                    }
                    _ => o.communities.notice = Some(e.0),
                },
            },
            M::Reopen => {
                let c = &mut o.communities;
                let Some(community) = &c.selected else {
                    return Task::none();
                };
                if c.busy {
                    return Task::none();
                }
                let id = community.id.clone();
                c.busy = true;
                c.notice = None;
                let asked = id.clone();
                return self.account_call(
                    move |b| Box::pin(async move { b.admin_open_community(asked).await }),
                    move |r| OperatorMsg::Reopened(id.clone(), r).into(),
                );
            }
            M::Reopened(id, answer) => {
                let c = &mut o.communities;
                c.busy = false;
                match answer {
                    Ok(()) => {
                        if let Some(shown) = c.selected.as_mut().filter(|s| s.id == id) {
                            shown.closed = None;
                        }
                        return self.load_communities();
                    }
                    Err(e) => c.notice = Some(e.0),
                }
            }
            M::AskDelete => {
                let Some(c) = &o.communities.selected else {
                    return Task::none();
                };
                let form = DeleteForm {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    typed: String::new(),
                    error: None,
                    busy: false,
                };
                return self.update(Msg::OpenDialog(Dialog::DeleteForGood(form)));
            }
            M::Typed(typed) => {
                if let Some(Dialog::DeleteForGood(f)) = &mut self.dialog {
                    f.typed = typed;
                }
            }
            M::Delete => {
                let Some(Dialog::DeleteForGood(f)) = &mut self.dialog else {
                    return Task::none();
                };
                if !f.ready() {
                    return Task::none();
                }
                f.busy = true;
                f.error = None;
                let id = f.id.clone();
                return self.account_call(
                    move |b| Box::pin(async move { b.admin_delete_community(id).await }),
                    |r| OperatorMsg::Deleted(r).into(),
                );
            }
            M::Deleted(answer) => match answer {
                Ok(()) => {
                    if matches!(self.dialog, Some(Dialog::DeleteForGood(_))) {
                        self.dialog = None;
                    }
                    o.communities.selected = None;
                    return self.load_communities();
                }
                Err(e) => match &mut self.dialog {
                    Some(Dialog::DeleteForGood(f)) => {
                        f.busy = false;
                        f.error = Some(e.0);
                    }
                    _ => o.communities.notice = Some(e.0),
                },
            },
            M::Cancel => self.backend.cancel_confirmation(Some(Page::Admin)),
            M::ReportServer(domain) => {
                let own = self
                    .chat
                    .as_ref()
                    .map(|c| domain_of(&c.me.handle))
                    .unwrap_or_default();
                return self.update(Msg::OpenDialog(Dialog::ReportServer(ServerReportForm {
                    domain,
                    own,
                    reason: 0,
                    comment: String::new(),
                    error: None,
                    busy: false,
                })));
            }
            M::Reason(reason) => {
                if let Some(Dialog::ReportServer(f)) = &mut self.dialog {
                    f.reason = reason.min(REPORT_REASONS.len() - 1);
                }
            }
            M::Comment(comment) => {
                if let Some(Dialog::ReportServer(f)) = &mut self.dialog {
                    f.comment = comment;
                }
            }
            M::SendServerReport => {
                let Some(Dialog::ReportServer(f)) = &mut self.dialog else {
                    return Task::none();
                };
                if f.busy {
                    return Task::none();
                }
                f.busy = true;
                f.error = None;
                let domain = f.domain.clone();
                let reason = REPORT_REASONS[f.reason].0.to_owned();
                let comment = f.comment.trim().to_owned();
                return self.account_call(
                    move |b| {
                        Box::pin(async move { b.report_server(domain, reason, comment).await })
                    },
                    |r| OperatorMsg::ServerReported(r).into(),
                );
            }
            M::ServerReported(answer) => match answer {
                Ok(()) => {
                    if matches!(self.dialog, Some(Dialog::ReportServer(_))) {
                        self.dialog = None;
                    }
                    self.toast_as(ToastKind::Info, "Reported.".to_owned());
                }
                Err(e) => match &mut self.dialog {
                    Some(Dialog::ReportServer(f)) => {
                        f.busy = false;
                        f.error = Some(e.0);
                    }
                    _ => self.toast_as(ToastKind::Warning, e.0),
                },
            },
        }
        Task::none()
    }
}
