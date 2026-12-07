// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Moderation on the real backend: audit log and reports mapped to the UI's types, and the
//! enforcement of the community's encrypted content rules (chat spec §2.15b): a sender's client
//! refuses a blocked message, a moderator's client reports what matches.

use std::sync::Arc;

use harmony_client::chat::{
    self as sdk, CompiledRules, ContentRule, ContentRules, RuleAction, RuleKind,
};

use super::live::Live;
use super::{fail, map, sdk as call};
use crate::backend::{
    AuditItem, AuditPage, ChannelId, CommunityId, MessageId, ReportAction, ReportItem, Result,
    RuleSpec, UserId,
};

/// One line about what an audit entry changed.
pub fn detail(e: &sdk::AuditEntry) -> String {
    let Some(changes) = e.changes.as_ref().and_then(|c| c.as_object()) else {
        return String::new();
    };
    let show = |v: &serde_json::Value| match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => "none".to_owned(),
        other => other.to_string(),
    };
    changes
        .iter()
        .map(|(k, v)| match (v.get("old"), v.get("new")) {
            (Some(o), Some(n)) => format!("{k}: {} -> {}", show(o), show(n)),
            _ => format!("{k}: {}", show(v)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn audit_item(e: sdk::AuditEntry) -> AuditItem {
    let detail = detail(&e);
    AuditItem {
        id: e.id,
        actor: UserId::new(e.actor),
        action: e.action,
        target: e.target_id,
        reason: e.reason,
        detail,
        at: i64::try_from(e.created_at).unwrap_or(0),
    }
}

pub fn report_item(r: &sdk::Report) -> ReportItem {
    let view = r.evidence_view();
    ReportItem {
        id: r.id.clone(),
        community: CommunityId::new(r.community_id.clone().unwrap_or_default()),
        channel: ChannelId::new(&r.channel_id),
        message: view
            .as_ref()
            .and_then(|v| v.message_id.clone())
            .map(MessageId::new),
        reporter: UserId::new(&r.reporter),
        author: view.as_ref().map(|v| UserId::new(&v.author)),
        reason: r.reason.clone(),
        comment: r.comment.clone().unwrap_or_default(),
        status: r.status.clone(),
        rule: r.automod_rule.clone(),
        evidence: view.map(|v| v.text),
        created_at: i64::try_from(r.created_at).unwrap_or(0),
    }
}

pub fn to_spec(r: &ContentRule) -> RuleSpec {
    RuleSpec {
        id: r.id.clone(),
        name: r.name.clone(),
        regex: r.kind == RuleKind::Regex,
        patterns: r.patterns.clone(),
        block: r.actions.contains(&RuleAction::Block),
        flag: r.actions.contains(&RuleAction::Flag),
    }
}

pub fn from_spec(s: &RuleSpec) -> ContentRule {
    let mut actions = Vec::new();
    if s.block {
        actions.push(RuleAction::Block);
    }
    if s.flag {
        actions.push(RuleAction::Flag);
    }
    ContentRule {
        id: s.id.clone(),
        name: s.name.clone(),
        kind: if s.regex {
            RuleKind::Regex
        } else {
            RuleKind::Keyword
        },
        patterns: s.patterns.clone(),
        case_sensitive: false,
        actions,
        timeout_seconds: None,
        exempt_roles: vec![],
    }
}

impl Live {
    fn community_of_channel(&self, channel: &str) -> Option<sdk::CommunityView> {
        self.views()
            .into_iter()
            .find(|v| v.channels.iter().any(|c| c.id == channel))
    }

    /// The compiled content rules of a channel, read once and kept until they change.
    async fn compiled(&self, channel: &str) -> Option<Arc<CompiledRules>> {
        if let Some(known) = self.cached_rules(channel) {
            return known;
        }
        let rules = match self.client.content_rules(channel).await {
            Ok(r) => r.map(|r| Arc::new(r.compile())),
            // Not known: do not remember, try again next time.
            Err(_) => return None,
        };
        self.cache_rules(channel, rules.clone());
        rules
    }

    fn my_roles(&self, channel: &str) -> Vec<String> {
        self.community_of_channel(channel)
            .and_then(|v| v.me)
            .map(|m| m.roles)
            .unwrap_or_default()
    }

    /// Refuses text a blocking rule matches, naming the rule.
    pub async fn check_outgoing(&self, channel: &str, text: &str) -> Result<()> {
        let Some(rules) = self.compiled(channel).await else {
            return Ok(());
        };
        let mine = self.my_roles(channel);
        match rules.blocking_match(text, &mine) {
            Some(rule) => fail(format!(
                "Blocked by the community rule \"{}\". Change the message and send it again.",
                rule.name
            )),
            None => Ok(()),
        }
    }

    /// A moderator's client reports a message a flagging rule matches (once per message; the
    /// host merges the reports of several moderators).
    pub async fn flag_incoming(&self, m: &sdk::Message) {
        let Some(view) = self.community_of_channel(&m.channel_id) else {
            return;
        };
        if m.author == self.saved.fid || !map::perms(&view).reports {
            return;
        }
        let Some(text) = m.text() else { return };
        let Some(rules) = self.compiled(&m.channel_id).await else {
            return;
        };
        let none: Vec<String> = Vec::new();
        if let Some(rule) = rules.matches(text, &none).into_iter().find(|r| r.flags()) {
            let _ = self
                .client
                .report_automod_match(&m.channel_id, &m.id, &rule.name)
                .await;
        }
    }

    pub async fn audit(&self, community: &str, before: Option<String>) -> Result<AuditPage> {
        let page = call(
            self.client
                .audit_log(
                    community,
                    &sdk::AuditQuery {
                        before,
                        limit: Some(50),
                        ..sdk::AuditQuery::default()
                    },
                )
                .await,
        )?;
        Ok(AuditPage {
            next: page
                .next
                .as_ref()
                .and_then(|v| v.as_str().map(str::to_owned)),
            items: page.items.into_iter().map(audit_item).collect(),
        })
    }

    pub async fn reports(&self, community: &str) -> Result<Vec<ReportItem>> {
        let page = call(self.client.list_reports(community, None).await)?;
        let mut items: Vec<ReportItem> = page.items.iter().map(report_item).collect();
        items.sort_by_key(|r| std::cmp::Reverse(r.created_at));
        Ok(items)
    }

    pub async fn act(&self, r: &ReportItem, action: ReportAction) -> Result<()> {
        let c = &self.client;
        let (resolved, note) = match action {
            ReportAction::Dismiss => (false, "Dismissed".to_owned()),
            ReportAction::Resolve => (true, "Dealt with".to_owned()),
            ReportAction::DeleteMessage => {
                let Some(m) = &r.message else {
                    return fail("The report does not name a message.");
                };
                call(c.delete_message(&r.channel.0, &m.0).await)?;
                (true, "Message deleted".to_owned())
            }
            ReportAction::Kick | ReportAction::Ban | ReportAction::Timeout(_) => {
                let Some(author) = &r.author else {
                    return fail("The report does not say who wrote the message.");
                };
                match action {
                    ReportAction::Kick => call(c.kick_member(&r.community.0, &author.0).await)?,
                    ReportAction::Ban => {
                        call(
                            c.ban_member(&r.community.0, &author.0, Some("Reported message"))
                                .await,
                        )?;
                    }
                    ReportAction::Timeout(secs) => {
                        let until =
                            u64::try_from(crate::backend::now_ms()).unwrap_or(0) + secs * 1000;
                        call(
                            c.timeout_member(
                                &r.community.0,
                                &author.0,
                                until,
                                Some("Reported message"),
                            )
                            .await,
                        )?;
                    }
                    _ => {}
                }
                (
                    true,
                    match action {
                        ReportAction::Kick => "Author kicked",
                        ReportAction::Ban => "Author banned",
                        _ => "Author timed out",
                    }
                    .to_owned(),
                )
            }
        };
        call(c.resolve_report(&r.id, resolved, Some(&note)).await)?;
        Ok(())
    }

    pub async fn moderate_member(
        &self,
        community: &CommunityId,
        user: &UserId,
        action: crate::backend::MemberAction,
        reason: Option<&str>,
    ) -> Result<()> {
        use crate::backend::MemberAction;
        let c = &self.client;
        match action {
            MemberAction::Kick => call(c.kick_member(&community.0, &user.0).await)?,
            MemberAction::Ban => {
                call(c.ban_member(&community.0, &user.0, reason).await).map(drop)?;
            }
            MemberAction::Timeout(secs) => {
                let until = u64::try_from(crate::backend::now_ms()).unwrap_or(0) + secs * 1000;
                call(c.timeout_member(&community.0, &user.0, until, reason).await).map(drop)?;
            }
        }
        Ok(())
    }

    pub async fn rules_of(&self, community: &str) -> Result<Vec<RuleSpec>> {
        let view = self.view_or_fetch(community).await?;
        let Some(ch) = view.channels.iter().find(|c| c.kind == "text") else {
            return Ok(vec![]);
        };
        let rules = call(self.client.content_rules(&ch.id).await)?;
        Ok(rules
            .map(|r| r.rules.iter().map(to_spec).collect())
            .unwrap_or_default())
    }

    pub async fn set_rules(&self, community: &str, specs: &[RuleSpec]) -> Result<()> {
        let view = self.view_or_fetch(community).await?;
        let rules = ContentRules {
            version: 1,
            rules: specs.iter().map(from_spec).collect(),
        };
        if let Err(e) = rules.validate() {
            return fail(e);
        }
        let channels: Vec<String> = view
            .channels
            .iter()
            .filter(|c| matches!(c.kind.as_str(), "text" | "announcement"))
            .map(|c| c.id.clone())
            .collect();
        call(self.client.set_content_rules(&channels, &rules).await)
    }
}
