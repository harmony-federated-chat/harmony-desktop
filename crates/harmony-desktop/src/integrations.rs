// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Webhooks and bot slash commands (harmony-chat §2.20): the pure logic (command typing,
//! parsing, the lists kept live by events) and the "Webhooks" tab of the moderation screen.
//! The widgets are in [`crate::view_integrations`].

use iced::Task;

use crate::app::{App, Msg};
use crate::backend::{
    BackendError, BotCommandInfo, ChannelId, CommandOptionKind, CommandUseInfo, CommandValue,
    CommunityId, CreatedWebhookInfo, Event, Integrations, UserId, WebhookInfo,
};
use crate::moderation::ModMsg;

type Res<T> = Result<T, BackendError>;

/// Longest webhook name, and longest picture address (spec §2.20.1).
pub const NAME_MAX: usize = 80;
pub const AVATAR_MAX: usize = 512;

/// Most commands the popup lists.
pub const POPUP_LIMIT: usize = 8;

/// What is being typed if the text before the cursor is `/word` at the very start of the
/// composer: the word after the slash.
pub fn command_query(text_before_cursor: &str) -> Option<&str> {
    let rest = text_before_cursor.strip_prefix('/')?;
    (!rest.contains(char::is_whitespace)).then_some(rest)
}

/// The commands whose name starts with `query`, then those that contain it, at most `limit`.
pub fn filter_commands(
    commands: &[BotCommandInfo],
    query: &str,
    limit: usize,
) -> Vec<BotCommandInfo> {
    let q = query.to_lowercase();
    let starts = commands.iter().filter(|c| c.name.starts_with(&q));
    let has = commands
        .iter()
        .filter(|c| !c.name.starts_with(&q) && c.name.contains(&q));
    starts.chain(has).take(limit).cloned().collect()
}

/// Reads `/name key:value ...` as an invocation of a known command. `None` when the text is not
/// a known command (then it is sent as normal text). Only `key:` words that are options of the
/// command start a value; the words after one belong to it, so text values can have spaces.
/// Number options must be numbers, otherwise the text is sent as it is.
pub fn parse_command(commands: &[BotCommandInfo], text: &str) -> Option<CommandUseInfo> {
    let text = text.trim();
    let rest = text.strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let command = commands.iter().find(|c| c.name == name)?;
    let mut given: Vec<(String, String)> = Vec::new();
    for word in args.split_whitespace() {
        let key = word
            .split_once(':')
            .map(|(k, v)| (k, v))
            .filter(|(k, _)| command.options.iter().any(|o| o.name == *k));
        match (key, given.last_mut()) {
            (Some((k, v)), _) => given.push((k.to_owned(), v.to_owned())),
            (None, Some((_, last))) => {
                last.push(' ');
                last.push_str(word);
            }
            (None, None) => return None,
        }
    }
    let mut options = Vec::new();
    for (key, value) in given {
        let kind = command.options.iter().find(|o| o.name == key)?.kind;
        let value = match kind {
            CommandOptionKind::Number => CommandValue::Number(value.parse().ok()?),
            _ => CommandValue::Text(value),
        };
        options.push((key, value));
    }
    Some(CommandUseInfo {
        bot: command.bot.clone(),
        name: command.name.clone(),
        options,
    })
}

impl Integrations {
    /// A webhook was made or renamed.
    pub fn upsert_webhook(&mut self, hook: WebhookInfo) {
        match self.webhooks.iter_mut().find(|h| h.id == hook.id) {
            Some(old) => *old = hook,
            None => self.webhooks.push(hook),
        }
    }

    pub fn remove_webhook(&mut self, id: &str) {
        self.webhooks.retain(|h| h.id != id);
    }

    /// Replaces all the commands of one bot.
    pub fn set_bot_commands(&mut self, bot: &UserId, commands: Vec<BotCommandInfo>) {
        self.commands.retain(|c| &c.bot != bot);
        self.commands.extend(commands);
    }
}

/// Checks what was typed for a new webhook: the trimmed name and the picture address, if any.
pub fn check_new(name: &str, avatar: &str) -> Result<(String, Option<String>), String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > NAME_MAX {
        return Err(format!("Give it a name of 1 to {NAME_MAX} characters."));
    }
    let avatar = avatar.trim();
    if avatar.is_empty() {
        return Ok((name.to_owned(), None));
    }
    if !avatar.starts_with("https://") || avatar.len() > AVATAR_MAX {
        return Err(format!(
            "The picture must be an https address of at most {AVATAR_MAX} characters."
        ));
    }
    Ok((name.to_owned(), Some(avatar.to_owned())))
}

/// The "Webhooks" tab of the moderation screen.
#[derive(Debug, Default)]
pub struct HooksTab {
    /// The channel a new webhook posts into.
    pub channel: Option<ChannelId>,
    pub name: String,
    pub avatar: String,
    /// The webhook just made, whose link is shown once.
    pub created: Option<CreatedWebhookInfo>,
    /// The webhook being renamed, and the name typed.
    pub renaming: Option<(String, String)>,
    /// The webhook asked about deleting.
    pub confirm_delete: Option<String>,
    pub busy: bool,
    pub notice: Option<String>,
}

#[derive(Debug, Clone)]
pub enum HooksMsg {
    Channel(ChannelId),
    Name(String),
    Avatar(String),
    Create,
    Created(Res<CreatedWebhookInfo>),
    /// Forget the link shown.
    Hide,
    Copy,
    Rename(String, String),
    RenameInput(String),
    CancelRename,
    SaveRename,
    Renamed(Res<WebhookInfo>),
    AskDelete(String),
    CancelDelete,
    Delete(String),
    Deleted(String, Res<()>),
}

impl From<HooksMsg> for Msg {
    fn from(m: HooksMsg) -> Self {
        Self::Moderation(ModMsg::Hooks(m))
    }
}

impl App {
    pub(crate) fn update_hooks(&mut self, msg: HooksMsg) -> Task<Msg> {
        use HooksMsg as H;
        let Some(m) = &mut self.moderation else {
            return Task::none();
        };
        let community: CommunityId = m.community.clone();
        let t = &mut m.hooks;
        match msg {
            H::Channel(c) => t.channel = Some(c),
            H::Name(n) => t.name = n,
            H::Avatar(a) => t.avatar = a,
            H::Create => {
                let channel = t.channel.clone().or_else(|| {
                    self.chat
                        .as_ref()
                        .and_then(|c| first_text_channel(c.detail(&community)?))
                });
                let (Some(channel), false) = (channel, t.busy) else {
                    t.notice = Some("Choose a channel.".to_owned());
                    return Task::none();
                };
                let (name, avatar) = match check_new(&t.name, &t.avatar) {
                    Ok(v) => v,
                    Err(e) => {
                        t.notice = Some(e);
                        return Task::none();
                    }
                };
                t.busy = true;
                t.notice = None;
                return self.call(
                    move |b| {
                        Box::pin(
                            async move { b.create_webhook(community, channel, name, avatar).await },
                        )
                    },
                    |r| H::Created(r).into(),
                );
            }
            H::Created(r) => {
                t.busy = false;
                match r {
                    Ok(made) => {
                        t.name.clear();
                        t.avatar.clear();
                        t.notice = None;
                        let hook = made.webhook.clone();
                        t.created = Some(made);
                        if let Some(chat) = &mut self.chat {
                            chat.on_event(Event::WebhookUpdated(hook), crate::backend::now_ms());
                        }
                    }
                    Err(e) => t.notice = Some(format!("Could not make the webhook: {e}")),
                }
            }
            H::Hide => t.created = None,
            H::Copy => {
                if let Some(c) = &t.created {
                    return iced::clipboard::write(c.url.clone());
                }
            }
            H::Rename(id, name) => t.renaming = Some((id, name)),
            H::RenameInput(n) => {
                if let Some((_, name)) = &mut t.renaming {
                    *name = n;
                }
            }
            H::CancelRename => t.renaming = None,
            H::SaveRename => {
                let Some((id, name)) = t.renaming.clone() else {
                    return Task::none();
                };
                let Ok((name, _)) = check_new(&name, "") else {
                    t.notice = Some(format!("Give it a name of 1 to {NAME_MAX} characters."));
                    return Task::none();
                };
                return self.call(
                    move |b| Box::pin(async move { b.rename_webhook(community, id, name).await }),
                    |r| H::Renamed(r).into(),
                );
            }
            H::Renamed(r) => match r {
                Ok(hook) => {
                    t.renaming = None;
                    t.notice = None;
                    if let Some(chat) = &mut self.chat {
                        chat.on_event(Event::WebhookUpdated(hook), crate::backend::now_ms());
                    }
                }
                Err(e) => t.notice = Some(format!("Could not rename it: {e}")),
            },
            H::AskDelete(id) => t.confirm_delete = Some(id),
            H::CancelDelete => t.confirm_delete = None,
            H::Delete(id) => {
                t.confirm_delete = None;
                let again = id.clone();
                return self.call(
                    move |b| Box::pin(async move { b.delete_webhook(community, again).await }),
                    move |r| H::Deleted(id.clone(), r).into(),
                );
            }
            H::Deleted(id, r) => match r {
                Ok(()) => {
                    if t.created.as_ref().is_some_and(|c| c.webhook.id == id) {
                        t.created = None;
                    }
                    if let Some(chat) = &mut self.chat {
                        chat.on_event(
                            Event::WebhookDeleted { community, id },
                            crate::backend::now_ms(),
                        );
                    }
                }
                Err(e) => t.notice = Some(format!("Could not delete it: {e}")),
            },
        }
        Task::none()
    }
}

/// The first text channel of a community, where a new webhook goes unless another is chosen.
pub fn first_text_channel(d: &crate::backend::CommunityDetail) -> Option<ChannelId> {
    text_channels(d).first().map(|c| c.id.clone())
}

/// The channels a webhook can post into.
pub fn text_channels(d: &crate::backend::CommunityDetail) -> Vec<&crate::backend::Channel> {
    d.categories
        .iter()
        .flat_map(|c| c.channels.iter())
        .filter(|c| c.kind == crate::backend::ChannelKind::Text)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{ChannelId, CommandOptionInfo, CommunityId};

    fn opt(name: &str, kind: CommandOptionKind) -> CommandOptionInfo {
        CommandOptionInfo {
            name: name.into(),
            description: String::new(),
            kind,
            required: false,
        }
    }

    pub fn cmd(bot: &str, name: &str, options: Vec<CommandOptionInfo>) -> BotCommandInfo {
        BotCommandInfo {
            bot: UserId::new(bot),
            name: name.into(),
            description: format!("does {name}"),
            options,
        }
    }

    fn hook(id: &str, name: &str) -> WebhookInfo {
        WebhookInfo {
            id: id.into(),
            community: CommunityId::new("g1"),
            channel: ChannelId::new("c1"),
            name: name.into(),
            avatar_url: None,
        }
    }

    #[test]
    fn the_popup_opens_only_for_a_slash_word_at_the_start() {
        assert_eq!(command_query("/"), Some(""));
        assert_eq!(command_query("/ro"), Some("ro"));
        assert_eq!(command_query("/roll sides"), None);
        assert_eq!(command_query("hi /ro"), None);
        assert_eq!(command_query(""), None);
    }

    #[test]
    fn filtering_puts_prefix_matches_first_and_respects_the_limit() {
        let all = vec![
            cmd("b", "reroll", vec![]),
            cmd("b", "roll", vec![]),
            cmd("b", "help", vec![]),
        ];
        let names = |q: &str, n| -> Vec<String> {
            filter_commands(&all, q, n)
                .into_iter()
                .map(|c| c.name)
                .collect()
        };
        assert_eq!(names("ro", 8), ["roll", "reroll"]);
        assert_eq!(names("", 2), ["reroll", "roll"]);
        assert_eq!(names("ROLL", 8), ["roll", "reroll"]);
        assert_eq!(names("help", 8), ["help"]);
        assert!(names("zzz", 8).is_empty());
    }

    #[test]
    fn a_command_is_read_with_its_options() {
        let all = vec![cmd(
            "bot",
            "roll",
            vec![
                opt("sides", CommandOptionKind::Number),
                opt("note", CommandOptionKind::Text),
            ],
        )];
        let u = parse_command(&all, "/roll sides:6 note:for the dragon").unwrap();
        assert_eq!(u.bot, UserId::new("bot"));
        assert_eq!(u.name, "roll");
        assert_eq!(
            u.options,
            [
                ("sides".to_owned(), CommandValue::Number(6.0)),
                (
                    "note".to_owned(),
                    CommandValue::Text("for the dragon".into())
                ),
            ]
        );
        assert_eq!(u.text(), "/roll sides:6 note:for the dragon");
        assert!(parse_command(&all, "/roll").unwrap().options.is_empty());
    }

    #[test]
    fn unknown_or_malformed_commands_are_normal_text() {
        let all = vec![cmd(
            "bot",
            "roll",
            vec![opt("sides", CommandOptionKind::Number)],
        )];
        assert!(parse_command(&all, "/nope").is_none());
        assert!(parse_command(&all, "roll").is_none());
        assert!(parse_command(&all, "/roll sides:many").is_none());
        // Words that are not options of the command cannot be values of nothing.
        assert!(parse_command(&all, "/roll please").is_none());
        assert!(parse_command(&all, "/roll color:red").is_none());
    }

    #[test]
    fn a_new_webhook_needs_a_name_and_an_https_picture() {
        assert_eq!(check_new(" CI ", ""), Ok(("CI".to_owned(), None)));
        assert_eq!(
            check_new("CI", " https://ci.example/a.png "),
            Ok(("CI".to_owned(), Some("https://ci.example/a.png".to_owned())))
        );
        assert!(check_new("  ", "").is_err());
        assert!(check_new(&"x".repeat(81), "").is_err());
        assert!(check_new("CI", "http://ci.example/a.png").is_err());
        assert!(check_new("CI", &format!("https://{}", "a".repeat(510))).is_err());
    }

    #[test]
    fn webhooks_and_commands_follow_the_events() {
        let mut i = Integrations::default();
        i.upsert_webhook(hook("w1", "CI"));
        i.upsert_webhook(hook("w2", "Deploy"));
        i.upsert_webhook(hook("w1", "Builds"));
        assert_eq!(i.webhooks.len(), 2);
        assert_eq!(i.webhooks[0].name, "Builds");
        i.remove_webhook("w2");
        assert_eq!(i.webhooks.len(), 1);

        i.set_bot_commands(
            &UserId::new("a"),
            vec![cmd("a", "x", vec![]), cmd("a", "y", vec![])],
        );
        i.set_bot_commands(&UserId::new("b"), vec![cmd("b", "z", vec![])]);
        i.set_bot_commands(&UserId::new("a"), vec![cmd("a", "w", vec![])]);
        let names: Vec<_> = i.commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["z", "w"]);
    }
}
