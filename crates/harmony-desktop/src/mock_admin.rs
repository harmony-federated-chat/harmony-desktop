// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Demo data of the account self-service and the administration, for `--mock`.

use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::backend::{
    AccessLink, AccountInfo, AdminCommunityInfo, AdminCommunityPage, AdminSettings, AdminUser,
    AdminUserDetail, BackendError, Blocked, ClosedInfo, CommunityId, Millis, PasskeyInfo,
    ReportDetail, ReportInfo, ReportKind, ReportPage, ReportStatus, ReportedIn, ReportedText,
    ServerInfo, ServerList, SignupLinkInfo, now_ms,
};

type Res<T> = Result<T, BackendError>;

const HOUR: Millis = 3_600_000;
const DAY: Millis = 24 * HOUR;

/// (id, device, last active)
type Session = (String, String, Millis);

struct Inner {
    me: AccountInfo,
    users: Vec<AdminUser>,
    passkeys: Vec<(String, Vec<PasskeyInfo>)>,
    sessions: Vec<(String, Vec<Session>)>,
    links: Vec<SignupLinkInfo>,
    settings: AdminSettings,
    servers: Vec<ServerInfo>,
    reports: Vec<ReportDetail>,
    /// Filled when first asked for, with the mock's own communities.
    communities: Option<Vec<AdminCommunityInfo>>,
}

/// The items of a page (from 1) of twenty, and how many pages there are.
fn page_of<T>(found: Vec<T>, page: u64) -> (Vec<T>, u64) {
    let pages = found.len().div_ceil(20).max(1) as u64;
    let skip = usize::try_from(page.saturating_sub(1)).unwrap_or(usize::MAX);
    let items = found
        .into_iter()
        .skip(skip.saturating_mul(20))
        .take(20)
        .collect();
    (items, pages)
}

pub struct MockAdmin(Mutex<Inner>);

fn demo_servers(now: Millis) -> Vec<ServerInfo> {
    let server = |domain: &str, people, members, reports, seen: Option<Millis>| ServerInfo {
        domain: domain.into(),
        people,
        members,
        reports,
        last_seen: seen.map(|ago| now - ago),
        ..ServerInfo::default()
    };
    let blocked = |mut s: ServerInfo, covered_by: &str, note: Option<&str>| {
        s.blocked = Blocked::Admin;
        s.covered_by = Some(covered_by.into());
        s.note = note.map(Into::into);
        s
    };
    let mut fixed = server("bad.example", 0, 0, 0, None);
    fixed.blocked = Blocked::Config;
    vec![
        blocked(
            server("spam.example", 12, 0, 5, Some(3 * DAY)),
            "spam.example",
            Some("Advertising"),
        ),
        server("elsewhere.example", 2, 2, 2, Some(5 * HOUR)),
        server("chat.example.net", 2, 2, 0, Some(60_000)),
        blocked(
            server("cdn.spam.example", 1, 0, 0, None),
            "spam.example",
            None,
        ),
        fixed,
    ]
}

/// The administrator's inbox, as the web app's mock has it: a few of each kind, one closed.
fn demo_reports(now: Millis) -> Vec<ReportDetail> {
    let report = |id: &str, kind, hours: Millis, about: (Option<&str>, &str)| ReportDetail {
        report: ReportInfo {
            id: id.into(),
            kind,
            reason: None,
            created: now - hours * HOUR,
            reporter: "bo@harmony.example".into(),
            author: about.0.map(Into::into),
            domain: Some(about.1.into()),
            community: None,
            status: ReportStatus::Open,
        },
        comment: None,
        note: None,
        by: None,
        messages: vec![],
        sealed: false,
    };
    let said = |r: &mut ReportDetail, hours: Millis, text: &str, attachments| {
        r.messages.push(ReportedText {
            author: r.report.author.clone(),
            at: Some(now - hours * HOUR),
            text: text.into(),
            attachments,
        });
    };
    let within = |r: &mut ReportDetail, id: &str, name: &str| {
        r.report.community = Some(ReportedIn {
            id: CommunityId::new(id),
            name: name.into(),
            deleted: false,
        });
    };
    let gus = (Some("gus@elsewhere.example"), "elsewhere.example");
    let mut spam = report("or-1", ReportKind::Message, 1, gus);
    spam.report.reason = Some("spam".into());
    spam.comment = Some("He posts this in every channel.".into());
    within(&mut spam, "co-cafe", "Fediverse Café");
    said(
        &mut spam,
        2,
        "Free prizes for everyone, sign in with your passkey at https://prizes-for-you.example/claim",
        1,
    );
    let ada = (Some("ada@harmony.example"), "harmony.example");
    let mut rude = report("or-2", ReportKind::Message, 5, ada);
    rude.report.reason = Some("harassment".into());
    rude.report.reporter = "fay@harmony.example".into();
    within(&mut rude, "co-hw", "Open Hardware Club");
    said(&mut rude, 6, "Nobody wants you here. Leave.", 0);
    let eli = (Some("eli@chat.example.net"), "chat.example.net");
    let mut request = report("or-3", ReportKind::Request, 9, eli);
    request.sealed = true;
    let mut server = report("or-4", ReportKind::Server, 26, (None, "elsewhere.example"));
    server.report.reason = Some("spam".into());
    server.comment = Some("Many new accounts from there send the same advertisement.".into());
    let hana = (Some("hana@elsewhere.example"), "elsewhere.example");
    let mut old = report("or-5", ReportKind::Message, 80, hana);
    old.report.reason = Some("other".into());
    old.report.status = ReportStatus::Dismissed;
    old.by = Some("sam@harmony.example".into());
    said(&mut old, 81, "Meet me at the workshop.", 0);
    vec![spam, rude, request, server, old]
}

/// The mock's own communities and three more, two of them closed.
fn demo_communities(mut list: Vec<AdminCommunityInfo>) -> Vec<AdminCommunityInfo> {
    let now = now_ms();
    let more =
        |id: &str, name: &str, owner: &str, members, reports, days: Millis| AdminCommunityInfo {
            id: CommunityId::new(id),
            name: name.into(),
            owner: owner.into(),
            members,
            reports,
            created: now - days * DAY,
            closed: None,
        };
    let closed = |mut c: AdminCommunityInfo, days: Millis, note: Option<&str>| {
        c.closed = Some(ClosedInfo {
            by: "sam@harmony.example".into(),
            at: now - days * DAY,
            note: note.map(Into::into),
        });
        c
    };
    list.push(more(
        "co-prizes",
        "Free Prizes and Giveaways Every Single Day",
        "winner@spam.example",
        41,
        7,
        4,
    ));
    let coin = more(
        "co-old",
        "Coin Doubling",
        "rich@elsewhere.example",
        3,
        2,
        20,
    );
    list.push(closed(coin, 1, Some("Fraud")));
    list.push(closed(
        more("co-empty", "Left Behind", "", 0, 1, 30),
        3,
        None,
    ));
    list
}

fn pk(id: &str, name: &str) -> PasskeyInfo {
    PasskeyInfo {
        id: id.into(),
        name: name.into(),
        created: "2026-11-20T10:00:00Z".into(),
    }
}

fn user(id: &str, username: &str, name: &str, email: &str, seen: Option<Millis>) -> AdminUser {
    AdminUser {
        id: id.into(),
        username: username.into(),
        name: name.into(),
        email: email.into(),
        is_admin: false,
        admin_by_config: false,
        disabled: false,
        last_seen: seen,
    }
}

impl MockAdmin {
    pub fn new() -> Self {
        let now = now_ms();
        let mut admin = user("u0", "sam", "Sam Rivera", "sam@example.org", Some(now));
        admin.is_admin = true;
        let mut dora = user(
            "u4",
            "dora",
            "Dora Quinn",
            "dora@example.org",
            Some(now - 40 * DAY),
        );
        dora.disabled = true;
        // Ada is the ADMIN_EMAIL user: administrator whatever the flag.
        let mut ada = user(
            "u5",
            "ada",
            "Ada Lovelace",
            "ada@example.org",
            Some(now - 5 * 60_000),
        );
        ada.is_admin = true;
        ada.admin_by_config = true;
        let is_admin = !std::env::var("HARMONY_MOCK_ADMIN").is_ok_and(|v| v == "0");
        Self(Mutex::new(Inner {
            servers: demo_servers(now),
            reports: demo_reports(now),
            communities: None,
            me: AccountInfo {
                username: "sam".into(),
                name: "Sam Rivera".into(),
                email: "sam@example.org".into(),
                is_admin,
                passkeys: vec![pk("p1", "Laptop"), pk("p2", "Phone")],
            },
            users: vec![
                admin,
                ada,
                user(
                    "u1",
                    "ben",
                    "Ben Okafor",
                    "ben@example.org",
                    Some(now - 2 * HOUR),
                ),
                user(
                    "u2",
                    "carol",
                    "Carol Diaz",
                    "carol@example.org",
                    Some(now - 3 * DAY),
                ),
                user("u3", "chen", "Chen Wei", "chen@example.org", None),
                dora,
            ],
            passkeys: vec![
                ("u1".into(), vec![pk("b1", "Pixel"), pk("b2", "YubiKey")]),
                ("u2".into(), vec![pk("c1", "MacBook")]),
            ],
            sessions: vec![(
                "u1".into(),
                vec![
                    (
                        "s1".into(),
                        "Harmony Desktop on Linux".into(),
                        now - 2 * HOUR,
                    ),
                    ("s2".into(), "Firefox on Windows".into(), now - 30 * HOUR),
                ],
            )],
            links: vec![SignupLinkInfo {
                id: "l1".into(),
                url: "http://localhost:1411/st/Xy7kQ2pLm9aB".into(),
                expires: "2026-12-11T09:00:00Z".into(),
                uses_left: 3,
            }],
            settings: AdminSettings {
                signups: true,
                email_login_codes: true,
                smtp_configured: false,
                local_creation: "everyone".into(),
                foreign_creation: "nobody".into(),
                foreign_allow: String::new(),
            },
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn account(&self) -> AccountInfo {
        self.lock().me.clone()
    }

    pub fn update_profile(&self, name: String, email: String) -> Res<()> {
        let mut s = self.lock();
        if !email.contains('@') {
            return Err(BackendError("That is not an email address.".into()));
        }
        s.me.name = name;
        s.me.email = email;
        Ok(())
    }

    pub fn link(&self, who: &str) -> AccessLink {
        AccessLink {
            url: format!("http://localhost:1411/lc/Q7x2Kd{who}"),
            code: "Q7x2Kd".into(),
            expires_at: now_ms() + 15 * 60_000,
        }
    }

    pub fn remove_my_passkey(&self, id: &str) -> Res<()> {
        let mut s = self.lock();
        if s.me.passkeys.len() < 2 {
            return Err(BackendError(
                "This is your only passkey; add another one first.".into(),
            ));
        }
        s.me.passkeys.retain(|p| p.id != id);
        Ok(())
    }

    pub fn users(&self, search: &str) -> Vec<AdminUser> {
        let q = search.to_lowercase();
        self.lock()
            .users
            .iter()
            .filter(|u| {
                q.is_empty()
                    || u.username.to_lowercase().contains(&q)
                    || u.name.to_lowercase().contains(&q)
                    || u.email.to_lowercase().contains(&q)
            })
            .cloned()
            .collect()
    }

    pub fn detail(&self, id: &str) -> Res<AdminUserDetail> {
        let s = self.lock();
        let user = s
            .users
            .iter()
            .find(|u| u.id == id)
            .cloned()
            .ok_or_else(|| BackendError("No such user.".into()))?;
        Ok(AdminUserDetail {
            passkeys: s
                .passkeys
                .iter()
                .find(|(u, _)| u == id)
                .map(|(_, p)| p.clone())
                .unwrap_or_default(),
            sessions: s
                .sessions
                .iter()
                .find(|(u, _)| u == id)
                .map(|(_, v)| v.clone())
                .unwrap_or_default(),
            user,
        })
    }

    pub fn create(&self, username: &str, email: &str, name: &str) -> Res<AdminUser> {
        let mut s = self.lock();
        if s.users.iter().any(|u| u.username == username) {
            return Err(BackendError("That username is already in use.".into()));
        }
        let u = user(
            &format!("u{}", s.users.len() + 10),
            username,
            name,
            email,
            None,
        );
        s.users.push(u.clone());
        Ok(u)
    }

    pub fn update(&self, id: &str, name: String, email: String) -> Res<AdminUser> {
        let mut s = self.lock();
        let u = s
            .users
            .iter_mut()
            .find(|u| u.id == id)
            .ok_or_else(|| BackendError("No such user.".into()))?;
        u.name = name;
        u.email = email;
        Ok(u.clone())
    }

    pub fn set_disabled(&self, id: &str, disabled: bool) -> Res<AdminUser> {
        let mut s = self.lock();
        if id == "u0" {
            return Err(BackendError(
                "You cannot do this to your own account.".into(),
            ));
        }
        let u = s
            .users
            .iter_mut()
            .find(|u| u.id == id)
            .ok_or_else(|| BackendError("No such user.".into()))?;
        u.disabled = disabled;
        let u = u.clone();
        if disabled {
            s.sessions.retain(|(user, _)| user != id);
        }
        Ok(u)
    }

    pub fn servers(&self, search: &str, page: u64) -> ServerList {
        let q = search.trim().to_lowercase();
        let mut found: Vec<ServerInfo> = self
            .lock()
            .servers
            .iter()
            .filter(|s| s.domain.contains(&q))
            .cloned()
            .collect();
        found.sort_by_key(|s| (std::cmp::Reverse(s.reports), std::cmp::Reverse(s.people)));
        let pages = found.len().div_ceil(20).max(1) as u64;
        let skip = usize::try_from(page.saturating_sub(1)).unwrap_or(usize::MAX);
        ServerList {
            servers: found
                .into_iter()
                .skip(skip.saturating_mul(20))
                .take(20)
                .collect(),
            pages,
        }
    }

    pub fn reports(&self, closed: bool, page: u64) -> ReportPage {
        let s = self.lock();
        let mut found: Vec<ReportInfo> = s
            .reports
            .iter()
            .map(|d| d.report.clone())
            .filter(|r| (r.status != ReportStatus::Open) == closed)
            .collect();
        found.sort_by_key(|r| std::cmp::Reverse(r.created));
        let open = s
            .reports
            .iter()
            .filter(|d| d.report.status == ReportStatus::Open)
            .count() as u64;
        let (reports, pages) = page_of(found, page);
        ReportPage {
            reports,
            open,
            pages,
        }
    }

    pub fn report(&self, kind: ReportKind, id: &str) -> Res<ReportDetail> {
        self.lock()
            .reports
            .iter()
            .find(|d| d.report.kind == kind && d.report.id == id)
            .cloned()
            .ok_or_else(|| BackendError("That report is gone.".into()))
    }

    pub fn set_report_status(
        &self,
        kind: ReportKind,
        id: &str,
        status: ReportStatus,
    ) -> Res<ReportDetail> {
        let mut s = self.lock();
        let by = format!("{}@harmony.example", s.me.username);
        let d = s
            .reports
            .iter_mut()
            .find(|d| d.report.kind == kind && d.report.id == id)
            .ok_or_else(|| BackendError("That report is gone.".into()))?;
        d.report.status = status;
        d.by = Some(by);
        Ok(d.clone())
    }

    pub fn report_server(&self, domain: &str, reason: &str, comment: &str) {
        let name = domain.split(':').next().unwrap_or_default().to_owned();
        let mut s = self.lock();
        let id = format!("or-{}", s.reports.len() + 1);
        let reporter = format!("{}@harmony.example", s.me.username);
        s.reports.push(ReportDetail {
            report: ReportInfo {
                id,
                kind: ReportKind::Server,
                reason: Some(reason.into()),
                created: now_ms(),
                reporter,
                author: None,
                domain: Some(name.clone()),
                community: None,
                status: ReportStatus::Open,
            },
            comment: (!comment.is_empty()).then(|| comment.into()),
            note: None,
            by: None,
            messages: vec![],
            sealed: false,
        });
        if let Some(server) = s.servers.iter_mut().find(|x| x.domain == name) {
            server.reports += 1;
        }
    }

    pub fn communities(
        &self,
        own: Vec<AdminCommunityInfo>,
        search: &str,
        page: u64,
    ) -> AdminCommunityPage {
        let q = search.trim().to_lowercase();
        let mut s = self.lock();
        let mut found: Vec<AdminCommunityInfo> = s
            .communities
            .get_or_insert_with(|| demo_communities(own))
            .iter()
            .filter(|c| c.name.to_lowercase().contains(&q))
            .cloned()
            .collect();
        found.sort_by_key(|c| (std::cmp::Reverse(c.reports), std::cmp::Reverse(c.members)));
        let (communities, pages) = page_of(found, page);
        AdminCommunityPage { communities, pages }
    }

    /// Does `change` to the community of this ID.
    fn with_community<T>(
        &self,
        own: Vec<AdminCommunityInfo>,
        id: &CommunityId,
        change: impl FnOnce(&mut AdminCommunityInfo) -> Res<T>,
    ) -> Res<T> {
        let mut s = self.lock();
        let c = s
            .communities
            .get_or_insert_with(|| demo_communities(own))
            .iter_mut()
            .find(|c| c.id == *id)
            .ok_or_else(|| BackendError("That community is gone.".into()))?;
        change(c)
    }

    pub fn close_community(
        &self,
        own: Vec<AdminCommunityInfo>,
        id: &CommunityId,
        note: &str,
    ) -> Res<AdminCommunityInfo> {
        let by = format!("{}@harmony.example", self.lock().me.username);
        self.with_community(own, id, |c| {
            let note = note.trim();
            c.closed = Some(ClosedInfo {
                by,
                at: now_ms(),
                note: (!note.is_empty()).then(|| note.to_owned()),
            });
            Ok(c.clone())
        })
    }

    pub fn open_community(&self, own: Vec<AdminCommunityInfo>, id: &CommunityId) -> Res<()> {
        self.with_community(own, id, |c| {
            if c.owner.is_empty() {
                return Err(BackendError("Nobody is left in it.".into()));
            }
            c.closed = None;
            Ok(())
        })
    }

    pub fn delete_community(&self, own: Vec<AdminCommunityInfo>, id: &CommunityId) -> Res<()> {
        self.with_community(own, id, |c| {
            if c.closed.is_none() {
                return Err(BackendError("Close it first.".into()));
            }
            Ok(())
        })?;
        if let Some(list) = &mut self.lock().communities {
            list.retain(|c| c.id != *id);
        }
        Ok(())
    }

    pub fn block_server(&self, domain: &str, subdomains: bool, note: &str) -> Res<ServerInfo> {
        let name = domain.split(':').next().unwrap_or_default().to_owned();
        if name == "harmony.example" {
            return Err(BackendError("This server cannot block itself.".into()));
        }
        let mut s = self.lock();
        if !s.servers.iter().any(|x| x.domain == name) {
            s.servers.push(ServerInfo {
                domain: name.clone(),
                ..ServerInfo::default()
            });
        }
        let below = format!(".{name}");
        let note = (!note.is_empty()).then(|| note.to_owned());
        for x in &mut s.servers {
            if x.domain == name
                || (subdomains && x.blocked == Blocked::No && x.domain.ends_with(&below))
            {
                x.blocked = Blocked::Admin;
                x.covered_by = Some(name.clone());
                x.note.clone_from(&note);
            }
        }
        s.servers
            .iter()
            .find(|x| x.domain == name)
            .cloned()
            .ok_or_else(|| BackendError("No such server.".into()))
    }

    pub fn unblock_server(&self, domain: &str) -> Res<()> {
        let mut s = self.lock();
        let covered =
            |x: &ServerInfo| x.blocked == Blocked::Admin && x.covered_by.as_deref() == Some(domain);
        if !s.servers.iter().any(covered) {
            return Err(BackendError("That server is not blocked.".into()));
        }
        for x in &mut s.servers {
            if covered(x) {
                x.blocked = Blocked::No;
                x.covered_by = None;
                x.note = None;
            }
        }
        // One that was never seen was only listed for its block.
        s.servers
            .retain(|x| x.blocked != Blocked::No || x.people > 0 || x.last_seen.is_some());
        Ok(())
    }

    pub fn set_admin(&self, id: &str, admin: bool) -> Res<AdminUser> {
        let mut s = self.lock();
        let others = s.users.iter().any(|u| u.id != id && u.is_admin);
        let u = s
            .users
            .iter_mut()
            .find(|u| u.id == id)
            .ok_or_else(|| BackendError("No such user.".into()))?;
        if u.admin_by_config {
            return Ok(u.clone());
        }
        if !admin && !others {
            return Err(BackendError(
                "The last server administrator cannot be removed.".into(),
            ));
        }
        u.is_admin = admin;
        let u = u.clone();
        if id == "u0" {
            s.me.is_admin = admin;
        }
        Ok(u)
    }

    pub fn delete(&self, id: &str) -> Res<()> {
        let mut s = self.lock();
        if id == "u0" {
            return Err(BackendError(
                "You cannot do this to your own account.".into(),
            ));
        }
        s.users.retain(|u| u.id != id);
        Ok(())
    }

    pub fn remove_passkey(&self, id: &str, passkey: &str) {
        let mut s = self.lock();
        if let Some((_, list)) = s.passkeys.iter_mut().find(|(u, _)| u == id) {
            list.retain(|p| p.id != passkey);
        }
    }

    pub fn revoke(&self, id: &str, session: Option<&str>) {
        let mut s = self.lock();
        if let Some((_, list)) = s.sessions.iter_mut().find(|(u, _)| u == id) {
            match session {
                Some(session) => list.retain(|(s, ..)| s != session),
                None => list.clear(),
            }
        }
    }

    pub fn signup_links(&self) -> Vec<SignupLinkInfo> {
        self.lock().links.clone()
    }

    pub fn create_link(&self, hours: u64, uses: u64) -> SignupLinkInfo {
        let mut s = self.lock();
        let link = SignupLinkInfo {
            id: format!("l{}", s.links.len() + 2),
            url: format!("http://localhost:1411/st/New{}x", s.links.len() + 2),
            expires: format!("in {hours} hours"),
            uses_left: uses,
        };
        s.links.push(link.clone());
        link
    }

    pub fn delete_link(&self, id: &str) {
        self.lock().links.retain(|l| l.id != id);
    }

    pub fn settings(&self) -> AdminSettings {
        self.lock().settings.clone()
    }

    pub fn set_settings(&self, settings: AdminSettings) -> AdminSettings {
        let mut s = self.lock();
        s.settings = AdminSettings {
            smtp_configured: s.settings.smtp_configured,
            ..settings
        };
        s.settings.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_name_username_and_email() {
        let m = MockAdmin::new();
        assert_eq!(m.users("").len(), 6);
        assert_eq!(m.users("CHEN")[0].username, "chen");
        assert_eq!(m.users("example.org").len(), 6);
        assert!(m.users("nobody").is_empty());
    }

    #[test]
    fn disabling_ends_sessions_and_you_cannot_disable_yourself() {
        let m = MockAdmin::new();
        assert_eq!(m.detail("u1").unwrap().sessions.len(), 2);
        assert!(m.set_disabled("u1", true).unwrap().disabled);
        assert!(m.detail("u1").unwrap().sessions.is_empty());
        assert!(m.set_disabled("u0", true).is_err());
        assert!(m.delete("u0").is_err());
    }

    #[test]
    fn server_admin_is_granted_and_removed_but_never_for_the_config_admin() {
        let m = MockAdmin::new();
        assert!(m.set_admin("u1", true).unwrap().is_admin);
        assert!(!m.set_admin("u1", false).unwrap().is_admin);
        // The ADMIN_EMAIL user stays an administrator whatever the flag.
        let ada = m.set_admin("u5", false).unwrap();
        assert!(ada.is_admin && ada.admin_by_config);
        // Removing yourself works while someone else is an administrator, and the panel closes.
        assert!(!m.set_admin("u0", false).unwrap().is_admin);
        assert!(!m.account().is_admin);
        assert!(m.set_admin("nobody", true).is_err());
    }

    #[test]
    fn the_last_administrator_cannot_be_removed() {
        let m = MockAdmin::new();
        m.set_admin("u0", false).unwrap();
        m.set_admin("u1", true).unwrap();
        // Ada is by config, so ben is not the last one; take ada out of the picture.
        m.0.lock().unwrap().users.retain(|u| u.id != "u5");
        assert!(m.set_admin("u1", false).is_err());
    }

    #[test]
    fn the_last_own_passkey_stays() {
        let m = MockAdmin::new();
        m.remove_my_passkey("p1").unwrap();
        assert!(m.remove_my_passkey("p2").is_err());
        assert_eq!(m.account().passkeys.len(), 1);
    }

    #[test]
    fn usernames_are_unique() {
        let m = MockAdmin::new();
        assert!(m.create("ben", "x@y.z", "B").is_err());
        assert!(m.create("eve", "e@y.z", "Eve").is_ok());
        assert_eq!(m.users("eve").len(), 1);
    }
}
