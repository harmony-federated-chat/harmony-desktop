// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The moderation screen of a community: reports, the audit log, the content rules and slow
//! mode per channel. State, messages and what they do; the widgets are in
//! [`crate::view_moderation`].

use std::collections::HashMap;

use iced::Task;

use crate::app::{App, Msg};
use crate::backend::{
    AuditPage, BackendError, ChannelId, CommunityId, ModPerms, ReportAction, ReportItem, RuleSpec,
};

type Res<T> = Result<T, BackendError>;

/// Longest slow mode, as the host allows (spec §2.13).
pub const MAX_SLOWMODE: u32 = 21_600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModTab {
    Reports,
    Audit,
    Rules,
    Channels,
    Roles,
    /// Custom emoji and stickers (harmony-chat §2.16).
    Expressions,
    /// Webhooks (harmony-chat §2.20.1).
    Webhooks,
}

#[allow(clippy::struct_excessive_bools)]
pub struct ModState {
    pub community: CommunityId,
    pub tab: ModTab,
    pub reports: Option<Vec<ReportItem>>,
    /// Only the open ones.
    pub only_open: bool,
    pub selected: Option<String>,
    pub audit: Option<AuditPage>,
    pub rules: Option<Vec<RuleSpec>>,
    /// The rule being written: name, patterns (one per line).
    pub new_rule: (String, String),
    pub new_regex: bool,
    pub new_block: bool,
    pub new_flag: bool,
    /// Slow mode fields by channel, as typed.
    pub slow: HashMap<ChannelId, String>,
    /// The Roles tab, once loaded.
    pub roles: Option<crate::roles::RolesTab>,
    /// The Emoji & stickers tab.
    pub expr: crate::expressions::ExprTab,
    /// The Webhooks tab.
    pub hooks: crate::integrations::HooksTab,
    pub busy: bool,
    pub notice: Option<String>,
}

impl ModState {
    fn new(community: CommunityId, tab: ModTab) -> Self {
        Self {
            community,
            tab,
            reports: None,
            only_open: true,
            selected: None,
            audit: None,
            rules: None,
            new_rule: (String::new(), String::new()),
            new_regex: false,
            new_block: true,
            new_flag: true,
            slow: HashMap::new(),
            roles: None,
            expr: crate::expressions::ExprTab::default(),
            hooks: crate::integrations::HooksTab::default(),
            busy: false,
            notice: None,
        }
    }

    pub fn selected_report(&self) -> Option<&ReportItem> {
        let id = self.selected.as_ref()?;
        self.reports.as_ref()?.iter().find(|r| &r.id == id)
    }

    /// The reports shown, after the filter.
    pub fn visible_reports(&self) -> Vec<&ReportItem> {
        self.reports
            .iter()
            .flatten()
            .filter(|r| !self.only_open || r.open())
            .collect()
    }
}

#[derive(Debug, Clone)]
pub enum ModMsg {
    Open(CommunityId),
    Close,
    Tab(ModTab),
    ReportsLoaded(Res<Vec<ReportItem>>),
    AuditLoaded(Res<AuditPage>, bool),
    AuditMore,
    OnlyOpen(bool),
    Select(String),
    Act(ReportAction),
    Acted(Res<()>),
    RulesLoaded(Res<Vec<RuleSpec>>),
    RuleName(String),
    RulePatterns(String),
    RuleRegex(bool),
    RuleBlock(bool),
    RuleFlag(bool),
    AddRule,
    RemoveRule(usize),
    SaveRules,
    RulesSaved(Res<()>),
    SlowInput(ChannelId, String),
    SetSlow(ChannelId),
    SlowSet(ChannelId, u32, Res<()>),
    Roles(crate::roles::RolesMsg),
    Hooks(crate::integrations::HooksMsg),
}

impl From<ModMsg> for Msg {
    fn from(m: ModMsg) -> Self {
        Self::Moderation(m)
    }
}

/// The tabs of the moderation screen this user sees, in their order.
pub fn mod_tabs(p: ModPerms) -> Vec<ModTab> {
    [
        (ModTab::Reports, p.reports),
        (ModTab::Audit, p.audit_log),
        (ModTab::Rules, p.manage_community),
        (ModTab::Channels, p.manage_channels),
    ]
    .into_iter()
    .filter_map(|(t, shown)| shown.then_some(t))
    .collect()
}

/// The seconds typed for slow mode: empty or `0` is off.
pub fn parse_slowmode(s: &str) -> Result<u32, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(0);
    }
    match s.parse::<u32>() {
        Ok(n) if n <= MAX_SLOWMODE => Ok(n),
        Ok(_) => Err(format!("At most {MAX_SLOWMODE} seconds (6 hours).")),
        Err(_) => Err("Type a number of seconds.".to_owned()),
    }
}

impl App {
    fn load_mod_tab(&self) -> Task<Msg> {
        let Some(m) = &self.moderation else {
            return Task::none();
        };
        let c = m.community.clone();
        match m.tab {
            ModTab::Reports => self.call(
                move |b| Box::pin(async move { b.list_reports(c).await }),
                |r| ModMsg::ReportsLoaded(r).into(),
            ),
            ModTab::Audit => self.call(
                move |b| Box::pin(async move { b.audit_log(c, None).await }),
                |r| ModMsg::AuditLoaded(r, false).into(),
            ),
            ModTab::Rules => self.call(
                move |b| Box::pin(async move { b.content_rules(c).await }),
                |r| ModMsg::RulesLoaded(r).into(),
            ),
            ModTab::Channels => Task::none(),
            ModTab::Roles => self.load_roles(c),
            // The lists come with the community.
            ModTab::Expressions | ModTab::Webhooks => {
                self.run_effects(vec![crate::state::Effect::LoadCommunity(c)])
            }
        }
    }

    pub(crate) fn update_moderation(&mut self, msg: ModMsg) -> Task<Msg> {
        use ModMsg as M;
        if let M::Open(c) = msg {
            let perms = self
                .chat
                .as_ref()
                .and_then(|chat| chat.detail(&c))
                .map(|d| d.perms)
                .unwrap_or_default();
            let tab = if perms.reports {
                ModTab::Reports
            } else if perms.audit_log {
                ModTab::Audit
            } else if perms.manage_community {
                ModTab::Rules
            } else if perms.manage_roles {
                ModTab::Roles
            } else if perms.manage_expressions {
                ModTab::Expressions
            } else {
                ModTab::Webhooks
            };
            self.moderation = Some(ModState::new(c, tab));
            return self.load_mod_tab();
        }
        if let M::Roles(r) = msg {
            return self.update_roles_tab(r);
        }
        if let M::Hooks(h) = msg {
            return self.update_hooks(h);
        }
        let Some(m) = &mut self.moderation else {
            return Task::none();
        };
        match msg {
            M::Open(_) | M::Roles(_) | M::Hooks(_) => {}
            M::Close => self.moderation = None,
            M::Tab(t) => {
                m.tab = t;
                m.notice = None;
                return self.load_mod_tab();
            }
            M::ReportsLoaded(Ok(list)) => {
                if m.selected.is_none() {
                    m.selected = list.iter().find(|r| r.open()).map(|r| r.id.clone());
                }
                m.reports = Some(list);
            }
            M::ReportsLoaded(Err(e)) => m.notice = Some(format!("Could not load reports: {e}")),
            M::AuditLoaded(Ok(page), append) => match (&mut m.audit, append) {
                (Some(old), true) => {
                    old.items.extend(page.items);
                    old.next = page.next;
                }
                _ => m.audit = Some(page),
            },
            M::AuditLoaded(Err(e), _) => {
                m.notice = Some(format!("Could not load the audit log: {e}"));
            }
            M::AuditMore => {
                let Some(next) = m.audit.as_ref().and_then(|a| a.next.clone()) else {
                    return Task::none();
                };
                let c = m.community.clone();
                return self.call(
                    move |b| Box::pin(async move { b.audit_log(c, Some(next)).await }),
                    |r| ModMsg::AuditLoaded(r, true).into(),
                );
            }
            M::OnlyOpen(v) => m.only_open = v,
            M::Select(id) => m.selected = Some(id),
            M::Act(action) => {
                let Some(report) = m.selected_report().cloned() else {
                    return Task::none();
                };
                if m.busy || !report.open() {
                    return Task::none();
                }
                m.busy = true;
                m.notice = None;
                return self.call(
                    move |b| Box::pin(async move { b.act_on_report(report, action).await }),
                    |r| ModMsg::Acted(r).into(),
                );
            }
            M::Acted(r) => {
                m.busy = false;
                match r {
                    Ok(()) => m.notice = Some("Done. The audit log has it.".into()),
                    Err(e) => m.notice = Some(e.0),
                }
                return self.load_mod_tab();
            }
            M::RulesLoaded(Ok(r)) => m.rules = Some(r),
            M::RulesLoaded(Err(e)) => m.notice = Some(format!("Could not load the rules: {e}")),
            M::RuleName(s) => m.new_rule.0 = s,
            M::RulePatterns(s) => m.new_rule.1 = s,
            M::RuleRegex(v) => m.new_regex = v,
            M::RuleBlock(v) => m.new_block = v,
            M::RuleFlag(v) => m.new_flag = v,
            M::AddRule => {
                let patterns: Vec<String> = m
                    .new_rule
                    .1
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(str::to_owned)
                    .collect();
                if m.new_rule.0.trim().is_empty() || patterns.is_empty() {
                    m.notice = Some("Give the rule a name and at least one pattern.".into());
                    return Task::none();
                }
                if !m.new_block && !m.new_flag {
                    m.notice = Some("Choose what the rule does: block, flag or both.".into());
                    return Task::none();
                }
                let rule = RuleSpec {
                    id: format!("rule-{}", crate::backend::now_ms()),
                    name: m.new_rule.0.trim().to_owned(),
                    regex: m.new_regex,
                    patterns,
                    block: m.new_block,
                    flag: m.new_flag,
                };
                m.rules.get_or_insert_with(Vec::new).push(rule);
                m.new_rule = (String::new(), String::new());
                m.notice = Some("Rule added. Save to apply it.".into());
            }
            M::RemoveRule(i) => {
                if let Some(r) = m.rules.as_mut().filter(|r| i < r.len()) {
                    r.remove(i);
                    m.notice = Some("Rule removed. Save to apply it.".into());
                }
            }
            M::SaveRules => {
                let Some(rules) = m.rules.clone() else {
                    return Task::none();
                };
                m.busy = true;
                let c = m.community.clone();
                return self.call(
                    move |b| Box::pin(async move { b.set_content_rules(c, rules).await }),
                    |r| ModMsg::RulesSaved(r).into(),
                );
            }
            M::RulesSaved(r) => {
                m.busy = false;
                m.notice = Some(match r {
                    Ok(()) => "Rules saved. Members' apps pick them up now.".into(),
                    Err(e) => e.0,
                });
            }
            M::SlowInput(ch, s) => {
                m.slow.insert(ch, s);
            }
            M::SetSlow(ch) => {
                let typed = m.slow.get(&ch).cloned().unwrap_or_default();
                match parse_slowmode(&typed) {
                    Err(e) => m.notice = Some(e),
                    Ok(secs) => {
                        let c2 = ch.clone();
                        return self.call(
                            move |b| Box::pin(async move { b.set_slowmode(c2, secs).await }),
                            move |r| ModMsg::SlowSet(ch.clone(), secs, r).into(),
                        );
                    }
                }
            }
            M::SlowSet(ch, secs, r) => match r {
                Ok(()) => {
                    m.notice = Some(if secs == 0 {
                        "Slow mode is off.".into()
                    } else {
                        format!("Slow mode is {secs} seconds.")
                    });
                    m.slow.remove(&ch);
                    if let Some(chat) = &mut self.chat {
                        chat.set_slowmode(&ch, secs);
                    }
                }
                Err(e) => m.notice = Some(e.0),
            },
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::backend::{Backend, LoginStatus};
    use crate::mock::MockBackend;

    async fn signed_in() -> App {
        let backend = Arc::new(MockBackend::new());
        let (mut app, _) = App::boot(
            backend.clone(),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let user = backend.start_login(None).await.unwrap();
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedIn(user))));
        let list = backend.list_communities().await.unwrap();
        let c = list[0].id.clone();
        let detail = backend.community_detail(c.clone()).await.unwrap();
        app.chat.as_mut().unwrap().set_communities(list);
        app.chat.as_mut().unwrap().set_detail(detail);
        app
    }

    fn report(id: &str, status: &str) -> ReportItem {
        ReportItem {
            id: id.into(),
            community: CommunityId::new("g"),
            channel: ChannelId::new("c"),
            message: None,
            reporter: crate::backend::UserId::new("a"),
            author: None,
            reason: "spam".into(),
            comment: String::new(),
            status: status.into(),
            rule: None,
            evidence: Some("hello".into()),
            created_at: 0,
        }
    }

    fn send(app: &mut App, m: ModMsg) {
        let _ = app.update(Msg::Moderation(m));
    }

    #[test]
    fn slow_mode_input_is_checked() {
        assert_eq!(parse_slowmode(""), Ok(0));
        assert_eq!(parse_slowmode(" 30 "), Ok(30));
        assert_eq!(parse_slowmode("21600"), Ok(21_600));
        assert!(parse_slowmode("21601").is_err());
        assert!(parse_slowmode("abc").is_err());
        assert!(parse_slowmode("-1").is_err());
    }

    #[tokio::test]
    async fn the_first_open_report_is_selected_and_closed_ones_are_filtered() {
        let mut app = signed_in().await;
        let c = app.chat.as_ref().unwrap().communities[0].id.clone();
        send(&mut app, ModMsg::Open(c));
        send(
            &mut app,
            ModMsg::ReportsLoaded(Ok(vec![report("r1", "resolved"), report("r2", "open")])),
        );
        let m = app.moderation.as_ref().unwrap();
        assert_eq!(m.selected.as_deref(), Some("r2"));
        assert_eq!(m.visible_reports().len(), 1);
        send(&mut app, ModMsg::OnlyOpen(false));
        assert_eq!(app.moderation.as_ref().unwrap().visible_reports().len(), 2);
    }

    #[tokio::test]
    async fn a_new_rule_needs_a_name_patterns_and_an_action() {
        let mut app = signed_in().await;
        let c = app.chat.as_ref().unwrap().communities[0].id.clone();
        send(&mut app, ModMsg::Open(c));
        send(&mut app, ModMsg::RulesLoaded(Ok(vec![])));
        send(&mut app, ModMsg::AddRule);
        assert!(
            app.moderation
                .as_ref()
                .unwrap()
                .rules
                .as_ref()
                .unwrap()
                .is_empty()
        );
        send(&mut app, ModMsg::RuleName("No ads".into()));
        send(
            &mut app,
            ModMsg::RulePatterns("buy now\n\n  cheap*  ".into()),
        );
        send(&mut app, ModMsg::AddRule);
        let m = app.moderation.as_ref().unwrap();
        let rules = m.rules.as_ref().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].patterns, ["buy now", "cheap*"]);
        assert!(rules[0].block && rules[0].flag && !rules[0].regex);
        assert!(m.new_rule.0.is_empty());
        send(&mut app, ModMsg::RemoveRule(0));
        assert!(
            app.moderation
                .as_ref()
                .unwrap()
                .rules
                .as_ref()
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn closing_a_report_marks_it_busy_until_the_answer() {
        let mut app = signed_in().await;
        let c = app.chat.as_ref().unwrap().communities[0].id.clone();
        send(&mut app, ModMsg::Open(c));
        send(
            &mut app,
            ModMsg::ReportsLoaded(Ok(vec![report("r2", "open")])),
        );
        send(&mut app, ModMsg::Act(ReportAction::Dismiss));
        assert!(app.moderation.as_ref().unwrap().busy);
        send(&mut app, ModMsg::Acted(Ok(())));
        assert!(!app.moderation.as_ref().unwrap().busy);
        send(&mut app, ModMsg::Close);
        assert!(app.moderation.is_none());
    }
}
