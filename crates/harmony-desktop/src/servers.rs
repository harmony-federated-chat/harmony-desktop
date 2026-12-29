// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Blocking other servers (Settings → Administration → Servers, server administrators) and a community's own
//! choice of servers (community settings → Servers). The state, the messages and what they
//! do; the pages are in `view_servers`.

use iced::Task;

use crate::account::AccountMsg;
use crate::app::{App, Dialog, Msg};
use crate::backend::{
    BackendError, CommunityId, FederationMode, FederationPolicy, Page, ServerInfo, ServerList,
};
use crate::moderation::ModMsg;

type Res<T> = Result<T, BackendError>;

pub const NOT_A_DOMAIN: &str = "That is not a domain name, like example.org.";

/// A domain as typed, in the form the server compares: lowercase, without `https://` around it,
/// an international name in its ASCII form; a port stays. `None` when it is no domain name.
pub fn clean_domain(typed: &str) -> Option<String> {
    let mut text = typed.trim();
    for scheme in ["https://", "http://"] {
        if text
            .get(..scheme.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(scheme))
        {
            text = &text[scheme.len()..];
            break;
        }
    }
    let text = text.strip_suffix('/').unwrap_or(text);
    let (host, port) = match text.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (text, None),
    };
    if port.is_some_and(|p| !(1..=5).contains(&p.len()) || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    if host.contains(|c: char| c.is_whitespace() || "/\\?#@*%[]".contains(c)) {
        return None;
    }
    // The URL parser lowercases and makes punycode, as the browser does for the web app.
    let url = reqwest::Url::parse(&format!("http://{host}")).ok()?;
    let host = url.host_str()?;
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    };
    if !host.contains('.') || !host.split('.').all(label) || host.len() > 253 {
        return None;
    }
    Some(match port {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// Whether people of `domain` may take part in a community of the server `home`: its own
/// always may, and an entry without a port covers every port.
pub fn permits(policy: &FederationPolicy, home: &str, domain: &str) -> bool {
    let host = domain.to_lowercase();
    if host == home.to_lowercase() || policy.mode == FederationMode::Open {
        return true;
    }
    let bare = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => &host,
    };
    let listed = policy.domains.iter().any(|d| *d == host || d == bare);
    (policy.mode == FederationMode::Blocklist) != listed
}

/// How many of the members (by their servers) may take part under `now` but not under `next`.
pub fn shut_out(
    members: &[String],
    home: &str,
    now: &FederationPolicy,
    next: &FederationPolicy,
) -> usize {
    members
        .iter()
        .filter(|d| permits(now, home, d) && !permits(next, home, d))
        .count()
}

/// The administration's "Servers" page.
#[derive(Default)]
pub struct ServersState {
    pub search: String,
    /// The page shown, from 1.
    pub page: u64,
    pub pages: u64,
    pub list: Option<Vec<ServerInfo>>,
    /// The server whose details show in place of the list.
    pub selected: Option<ServerInfo>,
    /// A block or unblock is under way, perhaps waiting for the browser.
    pub busy: bool,
    /// The request under way is an unblock.
    pub unblocking: bool,
    pub notice: Option<String>,
    /// Only the answer to the last question counts.
    pub asked: u64,
}

/// The "Block a server" dialog; `fixed` when it was opened from a server's details.
#[derive(Debug, Clone)]
pub struct BlockForm {
    pub domain: String,
    pub fixed: bool,
    pub subdomains: bool,
    pub note: String,
    pub error: Option<String>,
    pub busy: bool,
}

/// The community settings' "Servers" tab.
#[derive(Default)]
pub struct CommunityServers {
    /// The policy the community has; `None` while it loads.
    pub saved: Option<FederationPolicy>,
    pub mode: FederationMode,
    pub domains: Vec<String>,
    /// The domain being typed.
    pub typed: String,
    pub busy: bool,
    pub error: Option<String>,
    pub note: Option<String>,
}

impl CommunityServers {
    /// What the form says; "Everyone" keeps no list.
    pub fn draft(&self) -> FederationPolicy {
        FederationPolicy {
            mode: self.mode,
            domains: if self.mode == FederationMode::Open {
                vec![]
            } else {
                self.domains.clone()
            },
        }
    }

    pub fn dirty(&self) -> bool {
        let Some(s) = &self.saved else { return false };
        let draft = self.draft();
        s.mode != draft.mode
            || (draft.mode != FederationMode::Open
                && (s.domains.len() != draft.domains.len()
                    || draft.domains.iter().any(|d| !s.domains.contains(d))))
    }

    pub fn can_save(&self) -> bool {
        !self.busy
            && (self.dirty()
                || (self.mode != FederationMode::Open && !self.typed.trim().is_empty()))
    }

    fn reset(&mut self) {
        let Some(s) = &self.saved else { return };
        self.mode = s.mode;
        self.domains.clone_from(&s.domains);
        self.typed.clear();
        self.error = None;
        self.note = None;
    }

    /// Takes the typed domain into the list; `false` when it is none.
    fn add(&mut self) -> bool {
        let Some(domain) = clean_domain(&self.typed) else {
            self.error = Some(NOT_A_DOMAIN.into());
            return false;
        };
        if !self.domains.contains(&domain) {
            self.domains.push(domain);
        }
        self.typed.clear();
        self.error = None;
        self.note = None;
        true
    }
}

/// Messages of the administration's page; they travel as `AccountMsg::Servers`, so that the
/// answers to an earlier sign-in are dropped.
#[derive(Debug, Clone)]
pub enum ServersMsg {
    Search(String),
    Turn(u64),
    Loaded(u64, Res<ServerList>),
    Open(Option<ServerInfo>),
    /// Asks about blocking the server, or with none about one that is typed in.
    Ask(Option<String>),
    Domain(String),
    Subdomains(bool),
    Note(String),
    Submit,
    Blocked(Res<ServerInfo>),
    Unblock,
    /// The domain that was shown, and what is left of it.
    Unblocked(String, Res<Option<ServerInfo>>),
    /// "Cancel" while the browser is waited for.
    Cancel,
}

impl From<ServersMsg> for Msg {
    fn from(m: ServersMsg) -> Self {
        Self::Account(AccountMsg::Servers(m))
    }
}

/// Messages of the community's tab.
#[derive(Debug, Clone)]
pub enum CommunityServersMsg {
    Loaded(CommunityId, Res<FederationPolicy>),
    Choose(FederationMode),
    Type(String),
    Add,
    Remove(String),
    Save,
    Reset,
    Saved(CommunityId, FederationPolicy, Res<()>),
}

impl From<CommunityServersMsg> for Msg {
    fn from(m: CommunityServersMsg) -> Self {
        Self::Moderation(ModMsg::Servers(m))
    }
}

impl App {
    /// Opening the page starts at the list again.
    pub(crate) fn open_servers(&mut self) -> Task<Msg> {
        let s = &mut self.account.servers;
        if !s.busy {
            *s = ServersState {
                asked: s.asked,
                ..ServersState::default()
            };
        }
        s.page = s.page.max(1);
        self.load_servers()
    }

    fn load_servers(&mut self) -> Task<Msg> {
        let s = &mut self.account.servers;
        s.asked += 1;
        let (ask, search, page) = (s.asked, s.search.clone(), s.page.max(1));
        self.account_call(
            move |b| Box::pin(async move { b.admin_servers(search, page).await }),
            move |r| ServersMsg::Loaded(ask, r).into(),
        )
    }

    pub(crate) fn update_servers(&mut self, msg: ServersMsg) -> Task<Msg> {
        use ServersMsg as M;
        let s = &mut self.account.servers;
        match msg {
            M::Search(q) => {
                s.search = q;
                s.page = 1;
                return self.load_servers();
            }
            M::Turn(page) => {
                s.page = page.max(1);
                return self.load_servers();
            }
            M::Loaded(ask, r) if ask == s.asked => match r {
                // The last one of the last page went away.
                Ok(list) if s.page > list.pages.max(1) => {
                    s.page = list.pages.max(1);
                    return self.load_servers();
                }
                Ok(list) => {
                    s.list = Some(list.servers);
                    s.pages = list.pages;
                }
                Err(e) => s.notice = Some(format!("Could not load the servers: {e}")),
            },
            M::Loaded(..) => {}
            M::Open(server) => {
                s.selected = server;
                s.notice = None;
            }
            M::Ask(domain) => {
                return self.update(Msg::OpenDialog(Dialog::BlockServer(BlockForm {
                    fixed: domain.is_some(),
                    domain: domain.unwrap_or_default(),
                    subdomains: true,
                    note: String::new(),
                    error: None,
                    busy: false,
                })));
            }
            M::Domain(v) => {
                if let Some(Dialog::BlockServer(f)) = &mut self.dialog {
                    f.domain = v;
                }
            }
            M::Subdomains(v) => {
                if let Some(Dialog::BlockServer(f)) = &mut self.dialog {
                    f.subdomains = v;
                }
            }
            M::Note(v) => {
                if let Some(Dialog::BlockServer(f)) = &mut self.dialog {
                    f.note = v;
                }
            }
            M::Submit => return self.block_server(),
            M::Blocked(r) => {
                s.busy = false;
                match r {
                    Ok(server) => {
                        if self.account.operator.tab == crate::operator::AdminTab::Reports {
                            let done = format!("Blocked {}.", server.domain);
                            self.account.operator.reports.done = Some(done);
                        }
                        s.selected = Some(server);
                        s.notice = None;
                        if matches!(self.dialog, Some(Dialog::BlockServer(_))) {
                            self.dialog = None;
                        }
                        return self.load_servers();
                    }
                    Err(e) => match &mut self.dialog {
                        Some(Dialog::BlockServer(f)) => {
                            f.busy = false;
                            f.error = Some(e.0);
                        }
                        _ => s.notice = Some(e.0),
                    },
                }
            }
            M::Unblock => {
                let Some(server) = &s.selected else {
                    return Task::none();
                };
                // The block may be one on a domain above the server.
                let Some(covered_by) = server.covered_by.clone() else {
                    return Task::none();
                };
                if s.busy {
                    return Task::none();
                }
                s.busy = true;
                s.unblocking = true;
                s.notice = None;
                let domain = server.domain.clone();
                let asked = domain.clone();
                return self.account_call(
                    move |b| {
                        Box::pin(async move {
                            b.admin_unblock_server(covered_by).await?;
                            // Asked for by name: what is left of it, if it is still listed.
                            let list = b.admin_servers(asked.clone(), 1).await?;
                            Ok(list.servers.into_iter().find(|s| s.domain == asked))
                        })
                    },
                    move |r| ServersMsg::Unblocked(domain.clone(), r).into(),
                );
            }
            M::Unblocked(domain, r) => {
                s.busy = false;
                s.unblocking = false;
                match r {
                    Ok(left) => {
                        if s.selected.as_ref().is_some_and(|x| x.domain == domain) {
                            s.selected = left;
                        }
                        return self.load_servers();
                    }
                    Err(e) => s.notice = Some(e.0),
                }
            }
            M::Cancel => self.backend.cancel_confirmation(Some(Page::Admin)),
        }
        Task::none()
    }

    fn block_server(&mut self) -> Task<Msg> {
        let Some(Dialog::BlockServer(form)) = &mut self.dialog else {
            return Task::none();
        };
        if self.account.servers.busy {
            return Task::none();
        }
        let domain = if form.fixed {
            Some(form.domain.clone())
        } else if form.domain.trim().is_empty() {
            return Task::none();
        } else {
            clean_domain(&form.domain)
        };
        let Some(domain) = domain else {
            form.error = Some(NOT_A_DOMAIN.into());
            return Task::none();
        };
        form.busy = true;
        form.error = None;
        let (subdomains, note) = (form.subdomains, form.note.clone());
        self.account.servers.busy = true;
        self.account_call(
            move |b| Box::pin(async move { b.admin_block_server(domain, subdomains, note).await }),
            |r| ServersMsg::Blocked(r).into(),
        )
    }

    pub(crate) fn load_community_servers(&self) -> Task<Msg> {
        let Some(m) = &self.moderation else {
            return Task::none();
        };
        // What was chosen and not saved stays when the tab is chosen again.
        if m.servers.dirty() {
            return Task::none();
        }
        let c = m.community.clone();
        let asked = c.clone();
        self.call(
            move |b| Box::pin(async move { b.federation_policy(asked).await }),
            move |r| CommunityServersMsg::Loaded(c.clone(), r).into(),
        )
    }

    pub(crate) fn update_community_servers(&mut self, msg: CommunityServersMsg) -> Task<Msg> {
        use CommunityServersMsg as M;
        let Some(m) = &mut self.moderation else {
            return Task::none();
        };
        let community = m.community.clone();
        let tab = &mut m.servers;
        match msg {
            M::Loaded(c, r) if c == community => match r {
                Ok(policy) if !tab.dirty() => {
                    tab.saved = Some(policy);
                    tab.reset();
                }
                Ok(_) => {}
                Err(e) => tab.error = Some(format!("Could not load the servers: {e}")),
            },
            M::Choose(mode) => {
                tab.mode = mode;
                tab.note = None;
            }
            M::Type(v) => tab.typed = v,
            M::Add => {
                tab.add();
            }
            M::Remove(domain) => {
                tab.domains.retain(|d| *d != domain);
                tab.note = None;
            }
            M::Reset => tab.reset(),
            M::Save => {
                if tab.busy {
                    return Task::none();
                }
                // A domain still in the field is meant too.
                if tab.mode != FederationMode::Open && !tab.typed.trim().is_empty() && !tab.add() {
                    return Task::none();
                }
                let policy = tab.draft();
                tab.busy = true;
                tab.error = None;
                let (sent, saved) = (policy.clone(), policy);
                let asked = community.clone();
                return self.call(
                    move |b| Box::pin(async move { b.set_federation_policy(asked, sent).await }),
                    move |r| CommunityServersMsg::Saved(community.clone(), saved.clone(), r).into(),
                );
            }
            M::Saved(c, policy, r) if c == community => {
                tab.busy = false;
                match r {
                    Ok(()) => {
                        tab.saved = Some(policy);
                        tab.reset();
                        tab.note = Some("Saved.".into());
                    }
                    Err(e) => tab.error = Some(e.0),
                }
            }
            M::Loaded(..) | M::Saved(..) => {}
        }
        Task::none()
    }
}
