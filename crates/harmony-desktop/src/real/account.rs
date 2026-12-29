// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Account self-service and administration of the real backend: the SDK's [`AccountClient`]
//! mapped to the UI's types.

use harmony_client::chat::CreationPolicy;
use harmony_client::login::{
    AccessLink as SdkLink, AccountClient, AccountUser, Hsat, LoginError, Passkey, ServerRecord,
    ServerSettings, SignupLink,
};
use harmony_client::login::{AdminCommunity, OperatorReport, OperatorReportDetail};

use super::{Live, RealBackend, map};
use crate::backend::{
    AccessLink, AdminCommunityInfo, AdminSettings, AdminUser, BackendError, Blocked, ClosedInfo,
    CommunityId, Millis, PasskeyInfo, ReportDetail, ReportInfo, ReportKind, ReportStatus,
    ReportedIn, ReportedText, ServerInfo, SignupLinkInfo,
};

pub fn bad(err: impl std::fmt::Display + 'static) -> BackendError {
    match (&err as &dyn std::any::Any).downcast_ref::<LoginError>() {
        Some(refused) => BackendError(super::login_text(refused)),
        None => BackendError(err.to_string()),
    }
}

impl RealBackend {
    pub(super) fn account(&self) -> crate::backend::Result<AccountClient> {
        let live = self.live()?;
        Self::account_client(&live)
    }

    pub(super) fn personas_client(
        live: &Live,
    ) -> crate::backend::Result<harmony_client::personas::PersonasClient> {
        harmony_client::personas::PersonasClient::new(
            live.http.clone(),
            &live.saved.server,
            Hsat::new(live.saved.hsat.clone()),
        )
        .map_err(bad)
    }

    pub(super) fn account_client(live: &Live) -> crate::backend::Result<AccountClient> {
        AccountClient::new(
            live.http.clone(),
            &live.saved.server,
            Hsat::new(live.saved.hsat.clone()),
        )
        .map_err(bad)
    }
}

pub fn server(s: ServerRecord) -> ServerInfo {
    ServerInfo {
        domain: s.domain,
        people: s.people,
        members: s.members,
        reports: s.reports,
        last_seen: s
            .last_seen_at
            .and_then(|t| Millis::try_from(t.saturating_mul(1000)).ok()),
        blocked: match s.blocked.as_str() {
            "no" => Blocked::No,
            "config" => Blocked::Config,
            _ => Blocked::Admin,
        },
        covered_by: s.covered_by,
        note: s.note.filter(|n| !n.is_empty()),
    }
}

fn millis(seconds: u64) -> Millis {
    Millis::try_from(seconds.saturating_mul(1000)).unwrap_or_default()
}

pub fn report_kind(kind: ReportKind) -> &'static str {
    match kind {
        ReportKind::Message => "message",
        ReportKind::Request => "request",
        ReportKind::Server => "server",
    }
}

pub fn report_status(status: ReportStatus) -> &'static str {
    match status {
        ReportStatus::Open => "open",
        ReportStatus::Resolved => "resolved",
        ReportStatus::Dismissed => "dismissed",
    }
}

pub fn report(r: OperatorReport) -> ReportInfo {
    ReportInfo {
        id: r.id,
        kind: match r.kind.as_str() {
            "message" => ReportKind::Message,
            "request" => ReportKind::Request,
            _ => ReportKind::Server,
        },
        reason: r.reason,
        created: millis(r.created_at),
        reporter: r.reporter,
        author: r.author,
        domain: r.domain,
        community: r.community.map(|c| ReportedIn {
            id: CommunityId::new(c.id),
            name: c.name,
            deleted: c.deleted,
        }),
        status: match r.status.as_str() {
            "resolved" => ReportStatus::Resolved,
            "dismissed" => ReportStatus::Dismissed,
            _ => ReportStatus::Open,
        },
    }
}

pub fn report_detail(d: OperatorReportDetail) -> ReportDetail {
    ReportDetail {
        report: report(d.report),
        comment: d.comment.filter(|c| !c.is_empty()),
        note: d.note.filter(|n| !n.is_empty()),
        by: d.by,
        messages: d
            .messages
            .into_iter()
            .map(|m| ReportedText {
                author: m.author,
                at: m.at.map(millis),
                text: m.text,
                attachments: m.attachments,
            })
            .collect(),
        sealed: d.sealed,
    }
}

pub fn community(c: AdminCommunity) -> AdminCommunityInfo {
    AdminCommunityInfo {
        id: CommunityId::new(c.id),
        name: c.name,
        owner: c.owner,
        members: c.members,
        reports: c.reports,
        created: millis(c.created_at),
        closed: c.closed.map(|x| ClosedInfo {
            by: x.by,
            at: millis(x.at),
            note: x.note.filter(|n| !n.is_empty()),
        }),
    }
}

pub fn signup(l: SignupLink) -> SignupLinkInfo {
    SignupLinkInfo {
        id: l.id,
        url: l.url,
        expires: l.expires_at,
        uses_left: l.usage_limit.saturating_sub(l.usage_count),
    }
}

pub fn settings(s: ServerSettings) -> AdminSettings {
    AdminSettings {
        signups: s.allow_signups != "disabled",
        email_login_codes: s.email_login_codes,
        smtp_configured: s.smtp_configured,
        local_creation: s.community_creation.local,
        foreign_creation: s.community_creation.foreign,
        foreign_allow: s.community_creation.foreign_allow.join(", "),
    }
}

/// The policy the settings form describes; the allowlist is typed as comma separated domains.
pub fn creation_policy(s: &AdminSettings) -> CreationPolicy {
    CreationPolicy {
        local: s.local_creation.clone(),
        foreign: s.foreign_creation.clone(),
        foreign_allow: s
            .foreign_allow
            .split([',', ' ', ';'])
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(str::to_lowercase)
            .collect(),
    }
}

pub fn passkey(p: Passkey) -> PasskeyInfo {
    PasskeyInfo {
        id: p.id,
        name: p.name,
        created: p.created_at,
    }
}

pub fn user(u: AccountUser) -> AdminUser {
    AdminUser {
        id: u.id,
        username: u.username,
        name: u.display_name,
        email: u.email.unwrap_or_default(),
        is_admin: u.is_admin,
        admin_by_config: u.admin_by_config,
        disabled: u.disabled,
        last_seen: u.last_seen_at.map(|s| map::millis(s.saturating_mul(1000))),
    }
}

pub fn link(l: SdkLink) -> AccessLink {
    AccessLink {
        url: l.url,
        code: l.token,
        expires_at: Millis::try_from(l.expires_at.saturating_mul(1000)).unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_allowlist_is_typed_as_domains_and_comes_back_joined() {
        let s = AdminSettings {
            local_creation: "admins".into(),
            foreign_creation: "allowlist".into(),
            foreign_allow: "B.test, c.test ;d.test".into(),
            ..AdminSettings::default()
        };
        let p = creation_policy(&s);
        assert_eq!(p.foreign_allow, ["b.test", "c.test", "d.test"]);
        assert_eq!(p.local, "admins");
    }

    #[test]
    fn users_map_times_to_milliseconds_and_missing_emails_to_empty() {
        let u = user(AccountUser {
            id: "u".into(),
            username: "a".into(),
            display_name: "A".into(),
            email: None,
            is_admin: true,
            admin_by_config: true,
            disabled: false,
            last_seen_at: Some(1_700_000_000),
        });
        assert!(u.is_admin && u.admin_by_config);
        assert_eq!(u.email, "");
        assert_eq!(u.last_seen, Some(1_700_000_000_000));
        let l = link(SdkLink {
            url: "http://x/lc/1".into(),
            token: "1".into(),
            expires_at: 10,
        });
        assert_eq!(l.expires_at, 10_000);
        assert_eq!(l.code, "1");
    }
}
