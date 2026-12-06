// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The Elm-style shell: application state, messages and `update`. Anything with real logic
//! lives in [`crate::state`]; this module wires it to the backend and to iced.

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use iced::futures::StreamExt;
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{operation, scrollable, text_editor};
use iced::{Subscription, Task, event, window};

use crate::account::AccountMsg;
use crate::backend::{
    Attachment, Backend, BackendError, ChannelId, Community, CommunityDetail, CommunityId,
    DmChannel, DmInvite, Event, FolderId, Invite, InviteInfo, Joined, LoginStatus,
    Message as ChatMessage, MessageId, MessagePage, Millis, Presence, RailEntry, SecurityInfo,
    SessionId, SessionInfo, User, UserId, now_ms,
};
use crate::files::{self, Files};
use crate::images::{self, Decoded, ImageCache};
use crate::picker::{self, ChosenImage, FilePicker, PickError, Picked};
use crate::rail::RailItem;
use crate::richtext::{self, Mentionable};
use crate::state::{Chat, Effect, Nav};

pub const TIMELINE: &str = "timeline";
pub const PAGE_SIZE: usize = 40;
const TOAST_MS: Millis = 6_000;

type Res<T> = Result<T, BackendError>;

#[derive(Debug, Clone)]
pub struct Initial {
    pub communities: Vec<Community>,
    pub details: Vec<CommunityDetail>,
    pub dms: Vec<DmChannel>,
    pub rail: Vec<RailEntry>,
}

#[derive(Debug, Clone)]
pub enum DialogOk {
    Community(Community),
    /// Joined with an invite: a community, or the DM of a personal link.
    Joined(Joined),
    Channel(CommunityId),
    Invite(Invite),
    /// Finished; the text is shown as a notice.
    Note(String),
    /// The persona of a DM changed: show the lists again.
    DmsChanged,
    /// A recovery code, to be shown once.
    Code(String),
}

#[derive(Debug, Clone)]
pub enum Msg {
    // startup and login
    LoginChecked(Res<LoginStatus>),
    ServerInput(String),
    ToggleServerField,
    SignIn,
    LoggedIn(Res<User>),
    // "Join with an invite" on the sign-in screen
    LoginInviteToggle,
    LoginInviteInput(String),
    LoginInviteCheck,
    LoginInviteChecked(Res<InviteInfo>),
    /// Opens the invite's page in the browser, where the account is created.
    LoginInviteSignup,
    // "Sign in with a code from another device"
    LoginCodeToggle,
    LoginCodeInput(String),
    /// Opens the one-time link in the browser.
    LoginCodeOpen,
    LoginCodeOpened(Res<()>),
    /// The browser shows the user is signed in: run the normal login.
    LoginCodeContinue,
    /// After signing in with a code: add a passkey on this device (or not).
    PasskeyOfferAccept,
    /// The invite pending since sign-in was joined (or not).
    InviteJoined(Res<Joined>),
    /// A test hook (`HARMONY_DESKTOP_SHOT`): open a profile page, then save a screenshot.
    Shot(u8),
    ShotTaken(iced::window::Screenshot),
    // profiles and personas
    /// Opens the profile page of somebody (from a name, an avatar or the member list).
    OpenProfile(UserId),
    ProfileLoaded(UserId, Res<crate::backend::ProfileView>),
    /// Asks which identity to use, if the account has personas.
    AskPersona(PersonaFor),
    PersonasFor(PersonaFor, Res<Vec<crate::backend::PersonaInfo>>),
    PickPersona(Option<String>),
    /// Opens the bio editor with the current bio.
    EditBio,
    BioLoaded(Res<crate::backend::MyProfile>),
    // personal invite links (DM)
    DmInvitesLoaded(Res<Vec<DmInvite>>),
    DmInviteNew,
    RequestsLoaded(Res<Vec<crate::backend::DmRequestInfo>>),
    RequestAccept(String),
    RequestIgnore(String, bool),
    RequestBlock(String, bool),
    RequestDone(Res<()>),
    PrivacyLoaded(Res<crate::backend::DmPrivacy>),
    SetDmFrom(String),
    SetCommunityDms(CommunityId, Option<bool>),
    DmInviteRevoke(String),
    Initial(Res<Initial>),
    // navigation
    GoHome,
    SelectCommunity(CommunityId),
    SelectChannel(CommunityId, ChannelId),
    SelectDm(ChannelId),
    ToggleCategory(crate::backend::CategoryId),
    ToggleMembers,
    // the server rail: folders, dragging, menus
    /// The mouse went down on a rail item: a click, or the start of a drag.
    RailPress(RailItem),
    /// The pointer entered a rail item.
    RailEnter(RailItem),
    /// The mouse went up over a rail item: ends a click or a drag.
    RailRelease(RailItem),
    /// The mouse went up over the empty space of the rail: drops the dragged item last.
    RailReleaseEnd,
    /// The mouse went up somewhere else.
    RailCancelDrag,
    /// Right click on a rail item; the number is where the menu goes (pixels from the top).
    RailMenu(RailItem, f32),
    CloseRailMenu,
    RailAction(RailAction),
    RailLoaded(Res<Vec<RailEntry>>),
    RailSaved(Res<()>),
    ImageLoaded(String, Result<Decoded, String>),
    // data coming back
    Page {
        channel: ChannelId,
        older: bool,
        result: Res<MessagePage>,
    },
    DetailLoaded(Res<CommunityDetail>, bool),
    DmsLoaded(Res<Vec<DmChannel>>),
    /// Read receipts of a channel (harmony-chat §2.10.1), and the user's own sharing settings.
    ReceiptsLoaded(ChannelId, Res<Vec<crate::backend::ReadReceipt>>),
    ReceiptSettingsLoaded(Res<crate::backend::ReceiptSettings>),
    SetReceipts(bool),
    /// The DM's own choice: `None` follows the setting.
    SetDmReceipts(ChannelId, Option<bool>),
    /// Everyone who read up to this message, in a dialog.
    ShowReaders(MessageId),
    Scrolled(scrollable::Viewport),
    Event(Event),
    Tick,
    // composer and messages
    Composer(text_editor::Action),
    /// An edit in the bio dialog.
    BioEdit(text_editor::Action),
    Submit,
    SendDone {
        channel: ChannelId,
        client_id: MessageId,
        result: Res<ChatMessage>,
    },
    Retry(MessageId),
    Hover(Option<MessageId>),
    /// A test hook (`HARMONY_DESKTOP_SCREENSHOT`): the window as a picture.
    Screenshot(iced::window::Screenshot),
    /// A link in a message was clicked (only valid targets are opened).
    OpenLink(String),
    /// A spoiler (its number in the message) was clicked.
    RevealSpoiler(MessageId, usize),
    /// A formatting shortcut of the composer.
    Format(crate::compose_keys::Fmt),
    /// The pointer left this message. Ignored if another message is hovered by now: moving up,
    /// the next message's enter arrives before this one's exit.
    Unhover(MessageId),
    /// The pointer is over a reaction: fetch who reacted if that is not known yet.
    ReactionHover(MessageId, String),
    ReactorsLoaded {
        channel: ChannelId,
        id: MessageId,
        emoji: String,
        result: Res<Vec<User>>,
    },
    CaughtUp {
        channel: ChannelId,
        result: Res<MessagePage>,
    },
    // attachments
    PreviewLoaded(String, Res<Vec<u8>>),
    ViewImage(Attachment),
    SaveFile(Attachment),
    /// Where the save dialog put the file (`Ok(None)`: cancelled).
    SavePathChosen(Attachment, Result<Option<PathBuf>, PickError>),
    Saved(String, Res<std::path::PathBuf>),
    OpenFile(std::path::PathBuf),
    // mentions
    MentionPick(usize),
    Reply(MessageId),
    Edit(MessageId),
    Delete(MessageId),
    React(MessageId, String),
    FileDropped(PathBuf),
    /// The paperclip: ask for files to attach.
    AttachPick,
    AttachPicked(Result<Picked, PickError>),
    /// The "Choose a picture" button of the avatar and icon dialogs.
    PickImage,
    /// A picture chosen or dropped for the avatar or icon (`Ok(None)`: cancelled).
    ImagePicked(Result<Option<ChosenImage>, PickError>),
    Uploaded(Res<Attachment>),
    RemoveAttachment(usize),
    CancelCompose,
    // dialogs
    OpenDialog(Dialog),
    DialogInput(usize, String),
    DialogSubmit,
    DialogDone(Res<DialogOk>),
    CloseDialog,
    CopyText(String),
    SwitcherQuery(String),
    SwitcherMove(i32),
    Jump(Nav),
    OpenDm(UserId),
    DmOpened(Res<DmChannel>),
    // settings
    OpenSettings,
    CloseSettings,
    SettingsTab(SettingsTab),
    /// Account self-service and administration.
    Account(crate::account::AccountMsg),
    /// Bots, approving sign-ins and signing in with another device.
    Automation(crate::automation::AutomationMsg),
    /// The moderation screen of a community.
    Moderation(crate::moderation::ModMsg),
    /// The role checklist on a profile.
    MemberRoles(crate::roles::MemberRolesMsg),
    /// Device approval: new-sign-in notices, the waiting screen.
    Approval(crate::approval::ApprovalMsg),
    SessionsLoaded(Res<Vec<SessionInfo>>),
    SecurityLoaded(Res<SecurityInfo>),
    /// The reason chosen in the report dialog.
    ReportReason(usize),
    Revoke(SessionId),
    Revoked(SessionId, Res<()>),
    SetPresence(Presence),
    SetAccent(usize),
    SetThemeMode(crate::theme::ThemeMode),
    SignOut,
    SignedOut,
    // misc
    Escape,
    DismissToast,
    Ignored(Res<()>),
    /// A typing notice was sent. Typing is best effort, so a failure shows no error.
    TypingSent(Res<()>),
}

/// What the context menu of the rail can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailAction {
    NewFolder(CommunityId),
    AddTo(CommunityId, FolderId),
    RemoveFromFolder(CommunityId),
    Move(RailItem, i32),
    Rename(FolderId),
    Color(FolderId, Option<[u8; 3]>),
    Dissolve(FolderId),
}

/// The open context menu of the rail.
#[derive(Debug, Clone, PartialEq)]
pub struct RailMenuState {
    pub item: RailItem,
    /// Pixels from the top of the window.
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Account,
    Sessions,
    Security,
    Appearance,
    /// The person's automated actors.
    Bots,
    /// Approve the sign-in of another device by its code.
    Approve,
    /// Server administrators only.
    Admin,
}

#[derive(Debug, Clone, Default)]
pub struct Form {
    pub a: String,
    pub b: String,
    /// The picture chosen in the avatar and icon dialogs, shown before it is uploaded.
    pub preview: Option<iced::widget::image::Handle>,
    /// No file dialog could be shown, so the dialog asks for a typed path.
    pub typed_path: bool,
    pub busy: bool,
    pub error: Option<String>,
    /// Create dialog: the community goes to another server (its domain is `b`).
    pub other: bool,
}

#[derive(Debug, Clone)]
pub enum Dialog {
    Add,
    /// Who read up to a message, with the times (read receipts).
    Readers(MessageId),
    Create(Form),
    Join(Form),
    NewChannel(CommunityId, Form),
    Invite(CommunityId, Option<String>),
    /// The user's personal invite links (`None` while loading) and the last error.
    DmInvites(Option<Vec<DmInvite>>, Option<String>),
    /// The message requests (harmony-chat §3.3.1) and the last error.
    DmRequests,
    /// Who may message the user without a request (`None` while loading) and the last error.
    DmPrivacy(Option<crate::backend::DmPrivacy>, Option<String>),
    Switcher {
        query: String,
        selected: usize,
    },
    /// An image at full size.
    Image(Attachment),
    /// Choose the account's avatar (`a` is the image's path, `preview` the picture).
    Avatar(Form),
    /// Community settings: the icon (`a` is the image's path).
    CommunitySettings(CommunityId, Form),
    /// Report a message: the reason (index into [`REPORT_REASONS`]) and a comment (`b`).
    Report {
        channel: ChannelId,
        id: MessageId,
        reason: usize,
        form: Form,
    },
    /// Asks before a sensitive action; the browser confirms it afterwards.
    Confirm(Confirm, Form),
    /// Name a folder (`a` is the name).
    FolderName(FolderId, Form),
    /// The recovery code, shown once (`None` while it is being made).
    Recovery(Option<String>, Form),
    /// A new persona (`a` is its ID, `b` its display name); afterwards its secret, shown once.
    NewPersona(Option<String>, Form),
    /// Asks before a persona is deleted.
    DeletePersona(String, Form),
    /// Offered once after signing in with a code: add a passkey on this device.
    PasskeyOffer,
    /// "Move my account" (`false`) or "Finish a move" to this account (`true`); the state is
    /// in [`crate::account::AccountState::mv`].
    MoveAccount(bool),
    /// A profile page (harmony-chat §2.11.2).
    Profile(Box<ProfilePage>),
    /// Which identity to use: the root or one of the personas.
    ChoosePersona {
        purpose: PersonaFor,
        personas: Vec<crate::backend::PersonaInfo>,
        selected: Option<String>,
        form: Form,
    },
    /// Edit the account's bio (`a`).
    Bio(Form),
    /// Choose the account's banner (`a` is the image's path).
    Banner(Form),
    /// Choose a community's banner.
    CommunityBanner(CommunityId, Form),
    /// Edit a persona: its ID, the name (`a`) and the bio (`b`).
    EditPersona(String, Form),
    /// Choose a persona's avatar (`false`) or banner (`true`).
    PersonaPicture(String, bool, Form),
}

/// A profile page being shown: what is known at once, and the full view once loaded.
#[derive(Debug, Clone)]
pub struct ProfilePage {
    pub user: UserId,
    /// Where it was opened (the pointer, in window coordinates): it opens there as a card.
    /// `None` opens it in the middle.
    pub at: Option<iced::Point>,
    pub scope: crate::backend::ProfileScope,
    pub view: Option<crate::backend::ProfileView>,
    pub error: Option<String>,
    /// The role checklist, while it is open.
    pub roles: Option<crate::roles::MemberRoles>,
}

/// What a persona choice is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersonaFor {
    /// Joining with this invite code.
    Join(String),
    /// Creating a community (name, other server).
    Create(String, Option<String>),
    /// Opening a DM with these people.
    OpenDm(Vec<UserId>),
    /// Changing the persona of a community.
    Community(CommunityId),
    /// Changing the persona of a DM.
    Dm(ChannelId),
}

/// What a [`Dialog::Confirm`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    SignOutOthers,
    DeleteBackup,
}

/// The reasons of a report, as the server names them, with the words shown.
pub const REPORT_REASONS: [(&str, &str); 5] = [
    ("spam", "Spam"),
    ("harassment", "Harassment"),
    ("illegal", "Illegal content"),
    ("self_harm", "Self harm"),
    ("other", "Something else"),
];

/// The suggestions shown above the composer while the user types `@name`.
#[derive(Debug, Clone, PartialEq)]
pub struct MentionPopup {
    pub query: String,
    pub candidates: Vec<Mentionable>,
    pub selected: usize,
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Login {
    pub server: String,
    pub show_server: bool,
    pub busy: bool,
    pub error: Option<String>,
    /// The "Join with an invite" box is open.
    pub invite_open: bool,
    pub invite_input: String,
    pub invite_busy: bool,
    /// What the pasted invite is for.
    pub invite: Option<InviteInfo>,
    /// A line of guidance, for example after the browser was opened for the signup.
    pub note: Option<String>,
    /// The invite to join right after signing in.
    pub pending: Option<String>,
    /// "Sign in with a code from another device".
    pub code_step: CodeStep,
    pub code_input: String,
    /// The login in progress follows a code, so a passkey is offered afterwards.
    pub via_code: bool,
}

/// Where "Sign in with a code from another device" is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CodeStep {
    #[default]
    Closed,
    /// The code or link is typed.
    Entering,
    /// The link is being opened.
    Opening,
    /// The browser has the link. The user presses Continue once it shows they are signed in.
    Opened,
}

#[allow(clippy::large_enum_variant)]
pub enum Screen {
    Boot,
    Login(Login),
    Main,
}

pub struct Settings {
    pub tab: SettingsTab,
    pub sessions: Option<Vec<SessionInfo>>,
    pub security: Option<SecurityInfo>,
}

pub struct App {
    pub backend: Arc<dyn Backend>,
    picker: Arc<dyn FilePicker>,
    pub screen: Screen,
    pub chat: Option<Chat>,
    pub now: Millis,
    pub tz_offset_min: i32,
    pub composer: text_editor::Content,
    /// The text of the bio dialog (several lines).
    pub bio_editor: text_editor::Content,
    pub reply_to: Option<MessageId>,
    pub editing: Option<MessageId>,
    pub attachments: Vec<Attachment>,
    pub uploading: usize,
    pub files: Files,
    pub mention: Option<MentionPopup>,
    /// Reactions whose users are being fetched.
    asking: std::collections::HashSet<(MessageId, String)>,
    pub hovered: Option<MessageId>,
    /// The spoilers the user clicked open: the message and the spoiler's number in it.
    pub revealed: std::collections::HashSet<(MessageId, usize)>,
    pub dialog: Option<Dialog>,
    /// The message requests, newest last.
    pub dm_requests: Vec<crate::backend::DmRequestInfo>,
    pub settings: Option<Settings>,
    pub account: crate::account::AccountState,
    pub automation: crate::automation::AutomationState,
    pub moderation: Option<crate::moderation::ModState>,
    /// A test hook (`HARMONY_DESKTOP_OPEN_MODERATION=reports|audit|rules|roles`): open that tab of
    /// the first community once, for screenshots in a virtual display.
    demo_moderation: Option<crate::moderation::ModTab>,
    /// A test hook (`HARMONY_DESKTOP_OPEN_MEMBER_ROLES=<user id>`): open that member's profile
    /// in the open community once, with the role checklist.
    demo_member_roles: Option<UserId>,
    pub approval: crate::approval::ApprovalUi,
    pub show_members: bool,
    pub accent: usize,
    pub theme_mode: crate::theme::ThemeMode,
    pub toast: Option<(String, Millis)>,
    /// An invite pasted on the sign-in screen, joined once the lists are loaded.
    pending_join: Option<String>,
    /// Pictures of avatars and icons by id.
    pub images: ImageCache,
    /// The rail item being dragged.
    pub drag: Option<RailItem>,
    /// The rail item the pointer is over while dragging.
    pub drag_over: Option<RailItem>,
    pub rail_menu: Option<RailMenuState>,
    /// A save of the rail is under way; changes made meanwhile are saved after it.
    rail_saving: bool,
    rail_dirty: bool,
    /// Where the test hook saves its screenshot.
    profile_shot: Option<PathBuf>,
}

/// Identifies the event subscription; one per backend instance.
struct EventSource(Arc<dyn Backend>);

impl Hash for EventSource {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (Arc::as_ptr(&self.0).cast::<()>() as usize).hash(state);
    }
}

fn local_offset_minutes() -> i32 {
    let Ok(out) = std::process::Command::new("date").arg("+%z").output() else {
        return 0;
    };
    let s = String::from_utf8_lossy(&out.stdout);
    let s = s.trim();
    let (sign, digits) = match s.as_bytes().first() {
        Some(b'-') => (-1, &s[1..]),
        Some(b'+') => (1, &s[1..]),
        _ => return 0,
    };
    let (Some(h), Some(m)) = (digits.get(0..2), digits.get(2..4)) else {
        return 0;
    };
    sign * (h.parse::<i32>().unwrap_or(0) * 60 + m.parse::<i32>().unwrap_or(0))
}

impl App {
    pub fn boot(backend: Arc<dyn Backend>, picker: Arc<dyn FilePicker>) -> (Self, Task<Msg>) {
        let saved = crate::prefs::load();
        let theme_mode = std::env::var("HARMONY_DESKTOP_THEME")
            .ok()
            .and_then(|v| crate::theme::ThemeMode::parse(&v))
            .unwrap_or(saved.theme);
        crate::theme::set_mode(theme_mode);
        let app = Self {
            backend: Arc::clone(&backend),
            picker,
            screen: Screen::Boot,
            chat: None,
            now: now_ms(),
            tz_offset_min: local_offset_minutes(),
            composer: text_editor::Content::new(),
            bio_editor: text_editor::Content::new(),
            reply_to: None,
            editing: None,
            attachments: vec![],
            uploading: 0,
            files: Files::default(),
            mention: None,
            asking: std::collections::HashSet::new(),
            hovered: None,
            revealed: std::collections::HashSet::new(),
            dialog: None,
            dm_requests: Vec::new(),
            settings: None,
            account: crate::account::AccountState::default(),
            automation: crate::automation::AutomationState::default(),
            moderation: None,
            demo_moderation: std::env::var("HARMONY_DESKTOP_OPEN_MODERATION")
                .ok()
                .and_then(|v| match v.as_str() {
                    "reports" => Some(crate::moderation::ModTab::Reports),
                    "audit" => Some(crate::moderation::ModTab::Audit),
                    "rules" => Some(crate::moderation::ModTab::Rules),
                    "roles" => Some(crate::moderation::ModTab::Roles),
                    _ => None,
                }),
            demo_member_roles: std::env::var("HARMONY_DESKTOP_OPEN_MEMBER_ROLES")
                .ok()
                .map(UserId::new),
            approval: crate::approval::ApprovalUi::default(),
            show_members: true,
            accent: saved.accent.min(crate::theme::ACCENT_NAMES.len() - 1),
            // A test hook (`HARMONY_DESKTOP_THEME`) wins over the saved choice.
            theme_mode,
            toast: None,
            profile_shot: std::env::var_os("HARMONY_DESKTOP_SHOT").map(PathBuf::from),
            pending_join: None,
            images: ImageCache::default(),
            drag: None,
            drag_over: None,
            rail_menu: None,
            rail_saving: false,
            rail_dirty: false,
        };
        let task = Task::perform(
            async move { backend.login_status().await },
            Msg::LoginChecked,
        );
        (app, task)
    }

    pub fn title(&self) -> String {
        match self.backend.profile_name() {
            Some(p) => format!("Harmony ({p})"),
            None => "Harmony".to_owned(),
        }
    }

    pub fn theme(&self) -> iced::Theme {
        crate::theme::app_theme(self.accent)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        let mut subs = vec![
            iced::time::every(Duration::from_secs(1)).map(|_| Msg::Tick),
            event::listen_with(|event, status, _id| match event {
                iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    match key.as_ref() {
                        Key::Named(Named::Escape) => Some(Msg::Escape),
                        Key::Named(Named::ArrowDown) => Some(Msg::SwitcherMove(1)),
                        Key::Named(Named::ArrowUp) => Some(Msg::SwitcherMove(-1)),
                        Key::Character("k") if modifiers.control() => {
                            Some(Msg::OpenDialog(Dialog::Switcher {
                                query: String::new(),
                                selected: 0,
                            }))
                        }
                        _ => None,
                    }
                }
                // A release that no rail item took ends a drag.
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                    iced::mouse::Button::Left,
                )) if status == event::Status::Ignored => Some(Msg::RailCancelDrag),
                // Remembered without a message, so moving the pointer redraws nothing.
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                    crate::pointer::moved(position);
                    None
                }
                iced::Event::Window(window::Event::Resized(size)) => {
                    crate::pointer::resized(size);
                    None
                }
                iced::Event::Window(window::Event::FileDropped(path)) => {
                    Some(Msg::FileDropped(path))
                }
                _ => None,
            }),
        ];
        if self.chat.is_some() {
            subs.push(Subscription::run_with(
                EventSource(Arc::clone(&self.backend)),
                |src| src.0.events().map(Msg::Event).boxed(),
            ));
        }
        Subscription::batch(subs)
    }

    /// The sign-in screen. A backend with a default server starts with it filled in and shown.
    fn new_login(&self, error: Option<String>) -> Login {
        let server = self.backend.default_server();
        Login {
            show_server: server.is_some(),
            server: server.unwrap_or_default(),
            error,
            ..Login::default()
        }
    }

    pub(crate) fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), self.now));
    }

    pub(crate) fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(Arc<dyn Backend>) -> iced::futures::future::BoxFuture<'static, Res<T>>
        + Send
        + 'static,
        map: impl Fn(Res<T>) -> Msg + Send + 'static,
    ) -> Task<Msg> {
        Task::perform(f(Arc::clone(&self.backend)), map)
    }

    /// Uploads files for the message being written; the limits were checked by the caller for
    /// picked files, and here for dropped ones.
    fn attach_paths(&mut self, paths: Vec<PathBuf>) -> Task<Msg> {
        let mut tasks = vec![];
        for path in paths {
            if let Err(e) = files::may_attach(self.attachments.len(), self.uploading, 0) {
                self.toast(e);
                break;
            }
            self.uploading += 1;
            tasks.push(self.call(
                move |b| Box::pin(async move { b.upload_attachment(path).await }),
                Msg::Uploaded,
            ));
        }
        Task::batch(tasks)
    }

    /// Turns state-machine effects into backend calls.
    pub(crate) fn run_effects(&self, effects: Vec<Effect>) -> Task<Msg> {
        Task::batch(effects.into_iter().map(|fx| match fx {
            Effect::LoadMessages { channel, before } => {
                let older = before.is_some();
                let ch = channel.clone();
                self.call(
                    move |b| Box::pin(async move { b.load_messages(ch, before, PAGE_SIZE).await }),
                    move |result| Msg::Page {
                        channel: channel.clone(),
                        older,
                        result,
                    },
                )
            }
            Effect::CatchUp { channel } => {
                let ch = channel.clone();
                self.call(
                    move |b| Box::pin(async move { b.load_messages(ch, None, PAGE_SIZE).await }),
                    move |result| Msg::CaughtUp {
                        channel: channel.clone(),
                        result,
                    },
                )
            }
            Effect::LoadCommunity(id) => self.call(
                move |b| Box::pin(async move { b.community_detail(id).await }),
                |r| Msg::DetailLoaded(r, false),
            ),
            Effect::LoadDms => Task::batch([
                self.call(
                    |b| Box::pin(async move { b.list_dms().await }),
                    Msg::DmsLoaded,
                ),
                self.call(
                    |b| Box::pin(async move { b.list_dm_requests().await }),
                    Msg::RequestsLoaded,
                ),
            ]),
            Effect::LoadReceipts { channel } => Task::batch([
                self.call(
                    {
                        let channel = channel.clone();
                        move |b| Box::pin(async move { b.load_read_receipts(channel).await })
                    },
                    move |r| Msg::ReceiptsLoaded(channel.clone(), r),
                ),
                self.call(
                    |b| Box::pin(async move { b.receipt_settings().await }),
                    Msg::ReceiptSettingsLoaded,
                ),
            ]),
            Effect::MarkRead { channel, up_to } => self.call(
                move |b| Box::pin(async move { b.mark_read(channel, up_to).await }),
                Msg::Ignored,
            ),
        }))
    }

    fn after_navigation(&mut self, effects: Vec<Effect>) -> Task<Msg> {
        self.backend.focus(
            self.chat
                .as_ref()
                .and_then(|c| c.current_community().cloned()),
        );
        self.reply_to = None;
        self.editing = None;
        self.hovered = None;
        self.attachments.clear();
        self.composer = text_editor::Content::new();
        self.mention = None;
        Task::batch([
            self.run_effects(effects),
            self.fetch_previews(),
            operation::snap_to(TIMELINE, scrollable::RelativeOffset::START),
        ])
    }

    /// Starts fetching the images in the open channel that have no preview yet.
    fn fetch_previews(&mut self) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        let Some(tl) = chat.current_channel().and_then(|c| chat.timeline(c)) else {
            return Task::none();
        };
        let wanted = self.files.start_previews(&tl.messages);
        Task::batch(wanted.into_iter().map(|a| self.fetch_image(a)))
    }

    fn fetch_image(&self, a: Attachment) -> Task<Msg> {
        let id = a.id.clone();
        self.call(
            move |b| Box::pin(async move { b.download_attachment(a).await }),
            move |r| Msg::PreviewLoaded(id.clone(), r),
        )
    }

    fn save_appearance(&self) {
        crate::prefs::save(crate::prefs::Appearance {
            theme: self.theme_mode,
            accent: self.accent,
        });
    }

    /// Recomputes the mention suggestions from the text before the cursor.
    fn refresh_mention(&mut self) {
        let popup = (|| {
            let chat = self.chat.as_ref()?;
            let pos = self.composer.cursor().position;
            let line = self.composer.line(pos.line)?;
            let before = line.text.get(..pos.column.min(line.text.len()))?;
            let (_, query) = richtext::mention_query(before)?;
            let candidates = chat.mention_candidates(query);
            (!candidates.is_empty()).then(|| MentionPopup {
                query: query.to_owned(),
                candidates,
                selected: 0,
            })
        })();
        self.mention = popup;
    }

    fn start_main(&mut self, me: User) -> Task<Msg> {
        self.chat = Some(Chat::new(me));
        self.screen = Screen::Main;
        self.approval = crate::approval::ApprovalUi::default();
        let approval = self.load_approval();
        let lists = self.call(
            |b| {
                Box::pin(async move {
                    let communities = b.list_communities().await?;
                    let details = iced::futures::future::join_all(
                        communities.iter().map(|c| b.community_detail(c.id.clone())),
                    )
                    .await
                    .into_iter()
                    .collect::<Res<Vec<_>>>()?;
                    let dms = b.list_dms().await?;
                    // The arrangement is a nicety: the rail works without it.
                    let rail = b.load_rail().await.unwrap_or_default();
                    Ok(Initial {
                        communities,
                        details,
                        dms,
                        rail,
                    })
                })
            },
            Msg::Initial,
        );
        let requests = self.call(
            |b| Box::pin(async move { b.list_dm_requests().await }),
            Msg::RequestsLoaded,
        );
        Task::batch([lists, approval, requests])
    }

    pub fn update(&mut self, msg: Msg) -> Task<Msg> {
        let task = self.update_msg(msg);
        Task::batch([task, self.fetch_images()])
    }

    /// The form of the open dialog that chooses a picture.
    fn picture_form(&mut self) -> Option<&mut Form> {
        match &mut self.dialog {
            Some(
                Dialog::Avatar(f)
                | Dialog::CommunitySettings(_, f)
                | Dialog::Banner(f)
                | Dialog::PersonaPicture(_, _, f)
                | Dialog::CommunityBanner(_, f),
            ) => Some(f),
            _ => None,
        }
    }

    /// The pictures a profile page shows, with where they are kept: the actor's own server.
    fn profile_images(&self) -> Vec<(Option<CommunityId>, String)> {
        let Some(Dialog::Profile(page)) = &self.dialog else {
            return vec![];
        };
        let Some(v) = &page.view else {
            return vec![];
        };
        let home = CommunityId::new(format!("@{}", v.root));
        let mut out = vec![];
        for id in [&v.banner, &v.user.avatar].into_iter().flatten() {
            out.push((Some(home.clone()), id.clone()));
        }
        out
    }

    /// Starts fetching the pictures in view that are not loaded yet.
    fn fetch_images(&mut self) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        let mut wanted = chat.wanted_images();
        wanted.extend(self.profile_images());
        if let Some(Dialog::Profile(page)) = &self.dialog
            && let (Some(g), Some(v)) = (&page.scope.community, &page.view)
            && let Some(id) = chat.detail(g).and_then(|d| d.community.banner.clone())
        {
            let _ = v;
            wanted.push((Some(g.clone()), id));
        }
        let mut tasks = vec![];
        for (scope, id) in wanted {
            if !self.images.request(&id) {
                continue;
            }
            let backend = Arc::clone(&self.backend);
            let key = id.clone();
            tasks.push(Task::perform(
                async move {
                    let bytes = backend.load_image(scope, id).await.map_err(|e| e.0)?;
                    tokio::task::spawn_blocking(move || images::decode(&bytes))
                        .await
                        .map_err(|e| e.to_string())?
                },
                move |r| Msg::ImageLoaded(key.clone(), r),
            ));
        }
        Task::batch(tasks)
    }

    /// Saves the arrangement of the rail; one save at a time.
    fn save_rail(&mut self) -> Task<Msg> {
        let Some(chat) = &self.chat else {
            return Task::none();
        };
        if self.rail_saving {
            self.rail_dirty = true;
            return Task::none();
        }
        self.rail_saving = true;
        let layout = chat.rail.layout();
        self.call(
            move |b| Box::pin(async move { b.save_rail(layout).await }),
            Msg::RailSaved,
        )
    }

    fn rail_action(&mut self, action: RailAction) -> Task<Msg> {
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        let changed = match action {
            RailAction::NewFolder(c) => chat.rail.new_folder(&c).is_some(),
            RailAction::AddTo(c, f) => chat.rail.add_to_folder(&c, &f, None),
            RailAction::RemoveFromFolder(c) => chat.rail.remove_from_folder(&c),
            RailAction::Move(item, delta) => chat.rail.move_item(&item, delta),
            RailAction::Color(f, color) => chat.rail.recolor(&f, color),
            RailAction::Dissolve(f) => chat.rail.dissolve(&f),
            RailAction::Rename(f) => {
                let name = chat.rail.folder(&f).and_then(|f| f.name.clone());
                self.dialog = Some(Dialog::FolderName(
                    f,
                    Form {
                        a: name.unwrap_or_default(),
                        ..Form::default()
                    },
                ));
                return operation::focus("dialog-input");
            }
        };
        if changed {
            return self.save_rail();
        }
        Task::none()
    }

    #[allow(clippy::too_many_lines)]
    fn update_msg(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::LoginChecked(Ok(LoginStatus::SignedIn(me))) | Msg::LoggedIn(Ok(me)) => {
                let mut offer = false;
                if let Screen::Login(l) = &mut self.screen {
                    self.pending_join = l.pending.take();
                    offer = l.via_code;
                }
                let task = self.start_main(me);
                if offer {
                    self.dialog = Some(Dialog::PasskeyOffer);
                }
                return task;
            }
            Msg::LoginChecked(Ok(LoginStatus::SignedOut)) => {
                self.screen = Screen::Login(self.new_login(None));
            }
            Msg::LoginChecked(Err(e)) => {
                self.screen = Screen::Login(self.new_login(Some(e.0)));
            }
            Msg::ServerInput(s) => {
                if let Screen::Login(l) = &mut self.screen {
                    l.server = s;
                }
            }
            Msg::ToggleServerField => {
                if let Screen::Login(l) = &mut self.screen {
                    l.show_server = !l.show_server;
                }
            }
            Msg::LoginInviteToggle => {
                if let Screen::Login(l) = &mut self.screen {
                    l.invite_open = !l.invite_open;
                }
            }
            Msg::LoginInviteInput(text) => {
                if let Screen::Login(l) = &mut self.screen {
                    l.invite_input = text;
                    l.invite = None;
                    l.note = None;
                }
            }
            Msg::LoginInviteCheck => {
                if let Screen::Login(l) = &mut self.screen
                    && !l.invite_busy
                {
                    l.invite_busy = true;
                    l.error = None;
                    l.note = None;
                    let (input, server) = (
                        l.invite_input.clone(),
                        Some(l.server.trim().to_owned()).filter(|s| !s.is_empty()),
                    );
                    return self.call(
                        move |b| Box::pin(async move { b.preview_invite(input, server).await }),
                        Msg::LoginInviteChecked,
                    );
                }
            }
            Msg::LoginInviteChecked(result) => {
                if let Screen::Login(l) = &mut self.screen {
                    l.invite_busy = false;
                    match result {
                        Ok(info) => {
                            // The account is made on the invite's server: sign in there.
                            l.server.clone_from(&info.server);
                            l.show_server = true;
                            l.invite = Some(info);
                        }
                        Err(e) => {
                            l.invite = None;
                            l.error = Some(e.0);
                        }
                    }
                }
            }
            Msg::LoginInviteSignup => {
                if let Screen::Login(l) = &mut self.screen
                    && let Some(info) = &l.invite
                {
                    self.backend.open_url(info.page_url.clone());
                    l.note = Some(
                        "Finish creating your account in the browser, then press \"Sign in and join\" here."
                            .to_owned(),
                    );
                }
            }
            Msg::LoginCodeToggle => {
                if let Screen::Login(l) = &mut self.screen {
                    l.code_step = if l.code_step == CodeStep::Closed {
                        CodeStep::Entering
                    } else {
                        CodeStep::Closed
                    };
                    l.error = None;
                }
            }
            Msg::LoginCodeInput(text) => {
                if let Screen::Login(l) = &mut self.screen
                    && l.code_step != CodeStep::Opening
                {
                    l.code_input = text;
                    l.error = None;
                    // A changed code needs its link opened again.
                    l.code_step = CodeStep::Entering;
                }
            }
            Msg::LoginCodeOpen => {
                if let Screen::Login(l) = &mut self.screen
                    && l.code_step == CodeStep::Entering
                    && !l.code_input.trim().is_empty()
                {
                    l.code_step = CodeStep::Opening;
                    l.error = None;
                    let (input, server) = (
                        l.code_input.clone(),
                        Some(l.server.trim().to_owned()).filter(|s| !s.is_empty()),
                    );
                    return self.call(
                        move |b| Box::pin(async move { b.open_signin_code(server, input).await }),
                        Msg::LoginCodeOpened,
                    );
                }
            }
            Msg::LoginCodeOpened(result) => {
                if let Screen::Login(l) = &mut self.screen
                    && l.code_step == CodeStep::Opening
                {
                    match result {
                        Ok(()) => l.code_step = CodeStep::Opened,
                        Err(e) => {
                            l.code_step = CodeStep::Entering;
                            l.error = Some(e.0);
                        }
                    }
                }
            }
            Msg::LoginCodeContinue => {
                if let Screen::Login(l) = &mut self.screen
                    && l.code_step == CodeStep::Opened
                    && !l.busy
                {
                    l.busy = true;
                    l.via_code = true;
                    l.error = None;
                    let server = Some(l.server.trim().to_owned()).filter(|s| !s.is_empty());
                    return self.call(
                        move |b| Box::pin(async move { b.start_login(server).await }),
                        Msg::LoggedIn,
                    );
                }
            }
            Msg::PasskeyOfferAccept => {
                self.dialog = None;
                return self.call(
                    |b| Box::pin(async move { b.manage_passkeys().await }),
                    Msg::Ignored,
                );
            }
            Msg::InviteJoined(Ok(joined)) => match joined {
                Joined::Community(c) => {
                    let id = c.id;
                    return self.call(
                        move |b| Box::pin(async move { b.community_detail(id).await }),
                        |r| Msg::DetailLoaded(r, true),
                    );
                }
                Joined::Dm(dm) => return self.update(Msg::DmOpened(Ok(dm))),
            },
            Msg::DmInvitesLoaded(result) => {
                if let Some(Dialog::DmInvites(links, error)) = &mut self.dialog {
                    match result {
                        Ok(list) => {
                            *links = Some(list);
                            *error = None;
                        }
                        Err(e) => {
                            links.get_or_insert_with(Vec::new);
                            *error = Some(e.0);
                        }
                    }
                }
            }
            Msg::RequestsLoaded(result) => {
                if let Ok(list) = result {
                    self.dm_requests = list;
                }
            }
            Msg::RequestAccept(id) => {
                return self.call(
                    move |b| Box::pin(async move { b.accept_dm_request(id).await }),
                    Msg::DmOpened,
                );
            }
            Msg::RequestIgnore(id, ignored) => {
                return self.call(
                    move |b| Box::pin(async move { b.ignore_dm_request(id, ignored).await }),
                    Msg::RequestDone,
                );
            }
            Msg::RequestBlock(id, report) => {
                return self.call(
                    move |b| Box::pin(async move { b.block_dm_request(id, report).await }),
                    Msg::RequestDone,
                );
            }
            Msg::RequestDone(result) => {
                if let Err(e) = result {
                    self.toast = Some((e.0, self.now));
                }
                return self.call(
                    |b| Box::pin(async move { b.list_dm_requests().await }),
                    Msg::RequestsLoaded,
                );
            }
            Msg::PrivacyLoaded(result) => {
                if let Some(Dialog::DmPrivacy(p, error)) = &mut self.dialog {
                    match result {
                        Ok(v) => {
                            *p = Some(v);
                            *error = None;
                        }
                        Err(e) => {
                            p.get_or_insert_with(Default::default);
                            *error = Some(e.0);
                        }
                    }
                }
            }
            Msg::SetDmFrom(value) => {
                return self.call(
                    move |b| Box::pin(async move { b.set_dm_from(value).await }),
                    Msg::PrivacyLoaded,
                );
            }
            Msg::SetCommunityDms(id, allow) => {
                return self.call(
                    move |b| Box::pin(async move { b.set_community_dms(id, allow).await }),
                    Msg::PrivacyLoaded,
                );
            }
            Msg::DmInviteNew => {
                return self.call(
                    |b| {
                        Box::pin(async move {
                            b.create_dm_invite().await?;
                            b.list_dm_invites().await
                        })
                    },
                    Msg::DmInvitesLoaded,
                );
            }
            Msg::DmInviteRevoke(code) => {
                return self.call(
                    move |b| {
                        Box::pin(async move {
                            b.revoke_dm_invite(code).await?;
                            b.list_dm_invites().await
                        })
                    },
                    Msg::DmInvitesLoaded,
                );
            }
            Msg::SignIn => {
                if let Screen::Login(l) = &mut self.screen {
                    l.busy = true;
                    l.error = None;
                    l.pending = l
                        .invite
                        .as_ref()
                        .map(|_| l.invite_input.trim().to_owned())
                        .filter(|c| !c.is_empty());
                    let server = Some(l.server.trim().to_owned()).filter(|s| !s.is_empty());
                    return self.call(
                        move |b| Box::pin(async move { b.start_login(server).await }),
                        Msg::LoggedIn,
                    );
                }
            }
            Msg::LoggedIn(Err(e)) => {
                if let Screen::Login(l) = &mut self.screen {
                    l.busy = false;
                    l.error = Some(e.0);
                }
            }
            Msg::Initial(Ok(init)) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                chat.set_communities(init.communities);
                for d in init.details {
                    chat.set_detail(d);
                }
                chat.set_dms(init.dms);
                chat.set_rail_layout(init.rail);
                let shot = self.profile_shot.is_some().then(|| {
                    Task::perform(tokio::time::sleep(Duration::from_secs(2)), |()| {
                        Msg::Shot(0)
                    })
                });
                let first = chat.communities.first().map(|c| c.id.clone());
                let fx = first.map_or_else(Vec::new, |id| chat.select_community(&id));
                let navigation = self.after_navigation(fx);
                // Test hooks for screenshots of the mock: `HARMONY_MOCK_OPEN=requests`, `mention`,
                // `create-community`, `security` or `settings`.
                let mut hook = Task::none();
                match std::env::var("HARMONY_MOCK_OPEN").as_deref() {
                    Ok("requests") => self.dialog = Some(Dialog::DmRequests),
                    Ok("create-community") => {
                        hook = self.update(Msg::OpenDialog(Dialog::Create(Form::default())));
                    }
                    Ok("security") => {
                        // The mock has a key backup once a recovery code was made.
                        hook = self
                            .call(
                                |b| Box::pin(async move { b.create_recovery_code().await }),
                                |_| Msg::OpenSettings,
                            )
                            .chain(Task::done(Msg::SettingsTab(SettingsTab::Security)));
                    }
                    Ok("bio") => {
                        hook = Task::done(Msg::BioLoaded(Ok(crate::backend::MyProfile {
                            bio: Some("Line one\n\n**bold** and *italic*".into()),
                            ..Default::default()
                        })));
                    }
                    Ok("profile") => hook = self.update(Msg::OpenProfile(UserId::new("u-ada"))),
                    Ok("mention") => {
                        self.composer = text_editor::Content::with_text("@");
                        self.composer
                            .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                        self.refresh_mention();
                    }
                    Ok("settings") => {
                        self.settings = Some(Settings {
                            tab: SettingsTab::Account,
                            sessions: None,
                            security: None,
                        });
                    }
                    Ok("appearance") => {
                        self.settings = Some(Settings {
                            tab: SettingsTab::Appearance,
                            sessions: None,
                            security: None,
                        });
                    }
                    _ => {}
                }
                // The invite that was pasted before signing in is joined once the lists are in.
                if let Some(code) = self.pending_join.take() {
                    let join = self.call(
                        move |b| Box::pin(async move { b.join_invite(code).await }),
                        Msg::InviteJoined,
                    );
                    return Task::batch([navigation, join, hook]);
                }
                return Task::batch([navigation, hook].into_iter().chain(shot));
            }
            Msg::Initial(Err(e)) => self.toast(format!("Could not load your communities: {e}")),

            Msg::GoHome => {
                if let Some(chat) = &mut self.chat {
                    chat.go_home();
                    // Open the most recent conversation, like a chat list would.
                    let fx = chat
                        .dms
                        .first()
                        .map(|d| d.id.clone())
                        .map_or_else(Vec::new, |id| chat.select_dm(&id));
                    return self.after_navigation(fx);
                }
            }
            Msg::SelectCommunity(id) => {
                if let Some(chat) = &mut self.chat {
                    let fx = chat.select_community(&id);
                    return self.after_navigation(fx);
                }
            }
            Msg::SelectChannel(g, c) => {
                if let Some(chat) = &mut self.chat {
                    let fx = chat.select_channel(&g, &c);
                    return self.after_navigation(fx);
                }
            }
            Msg::SelectDm(c) => {
                if let Some(chat) = &mut self.chat {
                    let fx = chat.select_dm(&c);
                    return self.after_navigation(fx);
                }
            }
            Msg::ToggleCategory(id) => {
                if let Some(chat) = &mut self.chat {
                    chat.toggle_category(&id);
                }
            }
            Msg::ToggleMembers => self.show_members = !self.show_members,
            Msg::RailPress(item) => {
                self.rail_menu = None;
                self.drag_over = None;
                self.drag = Some(item);
            }
            Msg::RailEnter(item) => {
                if self.drag.is_some() {
                    self.drag_over = Some(item);
                }
            }
            Msg::RailRelease(item) => {
                self.drag_over = None;
                let Some(from) = self.drag.take() else {
                    return Task::none();
                };
                if from == item {
                    // No drag: a click.
                    return match item {
                        RailItem::Community(c) => self.update_msg(Msg::SelectCommunity(c)),
                        RailItem::Folder(f) => {
                            if let Some(chat) = &mut self.chat {
                                chat.rail.toggle_open(&f);
                            }
                            Task::none()
                        }
                    };
                }
                let dropped = self
                    .chat
                    .as_mut()
                    .is_some_and(|chat| chat.rail.drop_on(&from, &item));
                if dropped {
                    return self.save_rail();
                }
            }
            Msg::RailReleaseEnd => {
                self.drag_over = None;
                let Some(from) = self.drag.take() else {
                    return Task::none();
                };
                let dropped = self
                    .chat
                    .as_mut()
                    .is_some_and(|chat| chat.rail.drop_at_end(&from));
                if dropped {
                    return self.save_rail();
                }
            }
            Msg::RailCancelDrag => {
                self.drag = None;
                self.drag_over = None;
            }
            Msg::RailMenu(item, y) => {
                self.drag = None;
                self.drag_over = None;
                self.rail_menu = Some(RailMenuState { item, y });
            }
            Msg::CloseRailMenu => self.rail_menu = None,
            Msg::RailAction(action) => {
                self.rail_menu = None;
                return self.rail_action(action);
            }
            Msg::RailLoaded(Ok(layout)) => {
                if let Some(chat) = &mut self.chat {
                    if !self.rail_saving {
                        chat.set_rail_layout(layout);
                    }
                }
            }
            // Receipts are a nicety: a failure shows nothing.
            Msg::RailLoaded(Err(_))
            | Msg::ReceiptsLoaded(_, Err(_))
            | Msg::ReceiptSettingsLoaded(Err(_)) => {}
            Msg::RailSaved(result) => {
                self.rail_saving = false;
                if let Err(e) = result {
                    self.toast(format!("Could not save the folders: {e}"));
                }
                if std::mem::take(&mut self.rail_dirty) {
                    return self.save_rail();
                }
            }
            Msg::ImageLoaded(id, result) => {
                if let Err(e) = &result {
                    eprintln!("harmony-desktop: picture {id} could not be loaded: {e}");
                }
                self.images.loaded(&id, result);
            }

            Msg::Page {
                channel,
                older,
                result,
            } => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                match result {
                    Ok(page) => {
                        let fx = chat.on_page(&channel, page, older);
                        return Task::batch([self.run_effects(fx), self.fetch_previews()]);
                    }
                    Err(e) => {
                        chat.older_failed(&channel);
                        self.toast(format!("Could not load messages: {e}"));
                    }
                }
            }
            Msg::DetailLoaded(Ok(detail), select) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let id = detail.community.id.clone();
                chat.add_community(detail.community.clone());
                chat.set_detail(detail);
                if select {
                    let fx = chat.select_community(&id);
                    return self.after_navigation(fx);
                }
            }
            Msg::DetailLoaded(Err(e), _) => self.toast(format!("Could not load community: {e}")),
            Msg::DmsLoaded(Ok(dms)) => {
                if let Some(chat) = &mut self.chat {
                    chat.set_dms(dms);
                }
            }
            Msg::DmsLoaded(Err(e)) => self.toast(format!("Could not load conversations: {e}")),
            Msg::ReceiptsLoaded(channel, Ok(list)) => {
                if let Some(chat) = &mut self.chat {
                    chat.set_receipts(&channel, list);
                }
            }
            Msg::ReceiptSettingsLoaded(Ok(settings)) => {
                if let Some(chat) = &mut self.chat {
                    chat.set_receipt_settings(settings);
                }
            }
            Msg::SetReceipts(send) => {
                if let Some(chat) = &mut self.chat {
                    chat.receipts.send = send;
                }
                return self.call(
                    move |b| Box::pin(async move { b.set_receipts(send).await }),
                    Msg::Ignored,
                );
            }
            Msg::SetDmReceipts(channel, send) => {
                if let Some(chat) = &mut self.chat {
                    chat.receipts.set_choice(&channel, send);
                }
                return self.call(
                    move |b| Box::pin(async move { b.set_dm_receipts(channel, send).await }),
                    Msg::Ignored,
                );
            }
            Msg::ShowReaders(id) => self.dialog = Some(Dialog::Readers(id)),
            Msg::Scrolled(vp) => {
                if vp.absolute_offset_reversed().y < 160.0 {
                    if let Some(chat) = &mut self.chat {
                        if let Some(ch) = chat.current_channel().cloned() {
                            let fx = chat.request_older(&ch);
                            return self.run_effects(fx);
                        }
                    }
                }
            }
            Msg::Event(ev) if crate::approval::is_approval_event(&ev) => {
                return self.approval_event(ev);
            }
            Msg::Event(Event::Notice(text)) => self.toast(text),
            Msg::Event(Event::ReportsChanged(c)) => {
                if self.moderation.as_ref().is_some_and(|m| m.community == c) {
                    return self.update(Msg::Moderation(crate::moderation::ModMsg::Tab(
                        self.moderation
                            .as_ref()
                            .map_or(crate::moderation::ModTab::Reports, |m| m.tab),
                    )));
                }
            }
            Msg::Event(Event::SessionEnded(why)) => {
                self.chat = None;
                self.settings = None;
                self.dialog = None;
                self.screen = Screen::Login(self.new_login(Some(why)));
            }
            Msg::Event(ev) => {
                let now = now_ms();
                let mut extra = Task::none();
                if matches!(ev, Event::Resync) {
                    // Back online: pictures that failed may load now, and other devices may
                    // have rearranged the rail meanwhile.
                    self.images.retry_failed();
                    extra = self.call(
                        |b| Box::pin(async move { b.load_rail().await }),
                        Msg::RailLoaded,
                    );
                }
                if let Event::CommunityChanged(c) = &ev
                    && self.moderation.as_ref().is_some_and(|m| {
                        m.tab == crate::moderation::ModTab::Roles && &m.community == c
                    })
                {
                    // Someone changed the roles, or the member list: show them as they are now.
                    extra = Task::batch([extra, self.load_roles(c.clone())]);
                }
                let removed = matches!(ev, Event::CommunityRemoved(_));
                if let Some(chat) = &mut self.chat {
                    let fx = chat.on_event(ev, now);
                    if removed {
                        // The open community may be gone: show where we ended up.
                        self.dialog = None;
                        return Task::batch([self.after_navigation(fx), extra]);
                    }
                    return Task::batch([self.run_effects(fx), self.fetch_previews(), extra]);
                }
            }
            Msg::CaughtUp { channel, result } => {
                if let (Some(chat), Ok(page)) = (&mut self.chat, result) {
                    let fx = chat.on_caught_up(&channel, page);
                    return Task::batch([self.run_effects(fx), self.fetch_previews()]);
                }
            }
            Msg::ReactionHover(id, emoji) => {
                let Some(chat) = &self.chat else {
                    return Task::none();
                };
                let Some(ch) = chat.current_channel().cloned() else {
                    return Task::none();
                };
                let unresolved = chat
                    .timeline(&ch)
                    .and_then(|t| t.get(&id))
                    .and_then(|m| m.reactions.iter().find(|r| r.emoji == emoji))
                    .is_some_and(crate::backend::Reaction::unresolved);
                if unresolved && self.asking.insert((id.clone(), emoji.clone())) {
                    let (ch2, id2, emoji2) = (ch.clone(), id.clone(), emoji.clone());
                    return self.call(
                        move |b| Box::pin(async move { b.reaction_users(ch2, id2, emoji2).await }),
                        move |result| Msg::ReactorsLoaded {
                            channel: ch.clone(),
                            id: id.clone(),
                            emoji: emoji.clone(),
                            result,
                        },
                    );
                }
            }
            Msg::ReactorsLoaded {
                channel,
                id,
                emoji,
                result,
            } => {
                self.asking.remove(&(id.clone(), emoji.clone()));
                if let (Some(chat), Ok(users)) = (&mut self.chat, result) {
                    chat.set_reactors(&channel, &id, &emoji, users);
                }
            }
            Msg::PreviewLoaded(id, result) => {
                self.files.preview_done(&id, result.map_err(|e| e.0));
            }
            Msg::ViewImage(a) => {
                let fetch = self.files.start_one(&a);
                let task = if fetch {
                    self.fetch_image(a.clone())
                } else {
                    Task::none()
                };
                self.dialog = Some(Dialog::Image(a));
                return task;
            }
            Msg::SaveFile(a) => {
                if self.files.begin_save(&a.id) {
                    let picker = Arc::clone(&self.picker);
                    let name = a.name.clone();
                    return Task::perform(
                        async move {
                            picker::choose_save_path(&*picker, files::downloads_dir(), &name).await
                        },
                        move |r| Msg::SavePathChosen(a.clone(), r),
                    );
                }
            }
            Msg::SavePathChosen(a, chosen) => {
                let id = a.id.clone();
                let target = match chosen {
                    Ok(Some(path)) => Some(path),
                    Ok(None) => {
                        // Cancelled: back to the Save button.
                        self.files.cancel_save(&id);
                        return Task::none();
                    }
                    // No portal: save into Downloads as before, and say why nothing opened.
                    Err(PickError::Unavailable(why)) => {
                        self.toast(format!("{why} Saving to the Downloads folder."));
                        None
                    }
                    Err(e) => {
                        self.toast(format!("Could not save the file: {e}"));
                        self.files.cancel_save(&id);
                        return Task::none();
                    }
                };
                let name = a.name.clone();
                return self.call(
                    move |b| {
                        Box::pin(async move {
                            let bytes = b.download_attachment(a).await?;
                            match target {
                                Some(path) => tokio::fs::write(&path, &bytes)
                                    .await
                                    .map(|()| path)
                                    .map_err(|e| format!("Cannot save the file: {e}")),
                                None => {
                                    files::write_new(&files::downloads_dir(), &name, &bytes).await
                                }
                            }
                            .map_err(BackendError)
                        })
                    },
                    move |r| Msg::Saved(id.clone(), r),
                );
            }
            Msg::Saved(id, result) => {
                match &result {
                    Ok(path) => self.toast(format!("Saved to {}", path.display())),
                    Err(e) => self.toast(format!("Could not save the file: {e}")),
                }
                self.files.save_done(&id, result.map_err(|e| e.0));
            }
            Msg::OpenFile(path) => {
                if let Err(e) = files::open_file(&path) {
                    self.toast(e);
                }
            }
            Msg::MentionPick(i) => {
                let Some(pop) = self.mention.take() else {
                    return Task::none();
                };
                let Some(c) = pop.candidates.get(i) else {
                    return Task::none();
                };
                // Select the typed "@query" and replace it with the full name.
                for _ in 0..=pop.query.chars().count() {
                    self.composer
                        .perform(text_editor::Action::Select(text_editor::Motion::Left));
                }
                self.composer
                    .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                        Arc::new(format!("@{} ", c.name)),
                    )));
                return operation::focus("composer");
            }
            Msg::Tick => {
                self.now = now_ms();
                if let Some(user) = self.demo_member_roles.clone() {
                    match &self.dialog {
                        Some(Dialog::Profile(p)) if p.view.is_some() => {
                            self.demo_member_roles = None;
                            return self.update_member_roles(crate::roles::MemberRolesMsg::Open);
                        }
                        None if self.chat.as_ref().is_some_and(|c| {
                            matches!(c.nav, Nav::Channel(..)) && c.current_channel().is_some()
                        }) =>
                        {
                            return self.update(Msg::OpenProfile(user));
                        }
                        _ => {}
                    }
                }
                if let Some(tab) = self.demo_moderation {
                    let first = self
                        .chat
                        .as_ref()
                        .and_then(|c| c.communities.first().map(|g| g.id.clone()))
                        .filter(|g| self.chat.as_ref().is_some_and(|c| c.detail(g).is_some()));
                    if let Some(g) = first {
                        self.demo_moderation = None;
                        let open = self.update_moderation(crate::moderation::ModMsg::Open(g));
                        let tab = self.update_moderation(crate::moderation::ModMsg::Tab(tab));
                        return Task::batch([open, tab]);
                    }
                }
                if let Some(chat) = &mut self.chat {
                    chat.prune_typing(self.now);
                }
                if self
                    .toast
                    .as_ref()
                    .is_some_and(|(_, at)| self.now - at > TOAST_MS)
                {
                    self.toast = None;
                }
            }

            Msg::BioEdit(action) => self.bio_editor.perform(action),
            Msg::Composer(action) => {
                let is_edit = action.is_edit();
                self.composer.perform(action);
                self.refresh_mention();
                if is_edit {
                    let now = now_ms();
                    if let Some(chat) = &mut self.chat {
                        if let Some(ch) = chat.current_channel().cloned() {
                            if chat.should_send_typing(now)
                                && !self.composer.text().trim().is_empty()
                            {
                                return self.call(
                                    move |b| Box::pin(async move { b.send_typing(ch).await }),
                                    Msg::TypingSent,
                                );
                            }
                        }
                    }
                }
            }
            Msg::Submit => return self.submit(),
            Msg::SendDone {
                channel,
                client_id,
                result,
            } => {
                if let Some(chat) = &mut self.chat {
                    match &result {
                        Ok(_) => chat.note_sent(&channel, now_ms()),
                        Err(e) => chat.note_refused(&channel, &e.0, now_ms()),
                    }
                    let fx = chat.send_result(&channel, &client_id, result);
                    return self.run_effects(fx);
                }
            }
            Msg::Retry(id) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let Some(ch) = chat.current_channel().cloned() else {
                    return Task::none();
                };
                if let Some(out) = chat.retry(&ch, &id) {
                    return self.dispatch_send(out);
                }
            }
            Msg::Hover(id) => self.hovered = id,
            Msg::Screenshot(shot) => {
                // Only asked for by the hook below, which names the file.
                if let Some(path) = std::env::var_os("HARMONY_DESKTOP_SCREENSHOT") {
                    let size = shot.size;
                    if let Some(img) =
                        image::RgbaImage::from_raw(size.width, size.height, shot.rgba.to_vec())
                    {
                        let _ = img.save(path);
                    }
                }
                return iced::exit();
            }
            Msg::OpenLink(url) => {
                if !harmony_markdown::is_valid_target(&url) {
                    return Task::none();
                }
                if let Err(e) = files::open_url(&url) {
                    self.toast(e);
                }
            }
            Msg::RevealSpoiler(id, i) => {
                self.revealed.insert((id, i));
            }
            Msg::Format(fmt) => crate::compose_keys::apply(&mut self.composer, fmt),
            Msg::Unhover(id) => unhover(&mut self.hovered, &id),
            Msg::Reply(id) => {
                self.reply_to = Some(id);
                self.editing = None;
                return operation::focus("composer");
            }
            Msg::Edit(id) => {
                let Some(chat) = &self.chat else {
                    return Task::none();
                };
                let Some(ch) = chat.current_channel() else {
                    return Task::none();
                };
                if let Some(m) = chat.timeline(ch).and_then(|t| t.get(&id)) {
                    self.composer = text_editor::Content::with_text(&chat.mention_text(&m.content));
                    self.composer
                        .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                    self.editing = Some(id);
                    self.reply_to = None;
                    return operation::focus("composer");
                }
            }
            Msg::Delete(id) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let Some(ch) = chat.current_channel().cloned() else {
                    return Task::none();
                };
                chat.delete_local(&ch, &id);
                return self.call(
                    move |b| Box::pin(async move { b.delete_message(ch, id).await }),
                    Msg::Ignored,
                );
            }
            Msg::React(id, emoji) => {
                let Some(chat) = &mut self.chat else {
                    return Task::none();
                };
                let Some(ch) = chat.current_channel().cloned() else {
                    return Task::none();
                };
                if let Some(added) = chat.toggle_reaction(&ch, &id, &emoji) {
                    return self.call(
                        move |b| {
                            Box::pin(async move { b.set_reaction(ch, id, emoji, added).await })
                        },
                        Msg::Ignored,
                    );
                }
            }
            Msg::FileDropped(path) => {
                if let Some(f) = self.picture_form() {
                    // A picture dropped on the avatar or icon dialog is the choice.
                    f.error = None;
                    return Task::perform(
                        async move { picker::load_image(path).await.map(Some) },
                        Msg::ImagePicked,
                    );
                }
                if self.chat.is_some() && matches!(self.screen, Screen::Main) {
                    return self.attach_paths(vec![path]);
                }
            }
            Msg::AttachPick => {
                if self.chat.is_some() && matches!(self.screen, Screen::Main) {
                    let picker = Arc::clone(&self.picker);
                    let (attached, uploading) = (self.attachments.len(), self.uploading);
                    return Task::perform(
                        async move { picker::choose_attachments(&*picker, attached, uploading).await },
                        Msg::AttachPicked,
                    );
                }
            }
            Msg::AttachPicked(result) => match result {
                Ok(picked) => {
                    for problem in picked.problems {
                        self.toast(problem);
                    }
                    return self.attach_paths(picked.accepted);
                }
                Err(e) => self.toast(e.to_string()),
            },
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
                if let Some(f) = self.picture_form() {
                    match result {
                        Ok(Some(img)) => {
                            f.a = img.path.display().to_string();
                            f.preview = Some(iced::widget::image::Handle::from_bytes(img.bytes));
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
            }
            Msg::Uploaded(r) => {
                self.uploading = self.uploading.saturating_sub(1);
                match r {
                    Ok(a) => self.attachments.push(a),
                    Err(e) => self.toast(format!("Upload failed: {e}")),
                }
            }
            Msg::RemoveAttachment(i) => {
                if i < self.attachments.len() {
                    self.attachments.remove(i);
                }
            }
            Msg::CancelCompose => {
                self.reply_to = None;
                if self.editing.take().is_some() {
                    self.composer = text_editor::Content::new();
                }
            }

            Msg::OpenDialog(d) => {
                if self.chat.is_none() {
                    return Task::none();
                }
                let focus = matches!(
                    d,
                    Dialog::Switcher { .. }
                        | Dialog::Create(_)
                        | Dialog::Join(_)
                        | Dialog::NewChannel(..)
                        | Dialog::FolderName(..)
                        | Dialog::NewPersona(None, _)
                        | Dialog::Avatar(_)
                        | Dialog::CommunitySettings(..)
                        | Dialog::Bio(_)
                        | Dialog::EditPersona(..)
                );
                let recovery = matches!(d, Dialog::Recovery(None, _));
                let creation = matches!(d, Dialog::Add | Dialog::Create(_));
                let dm_invites = matches!(d, Dialog::DmInvites(None, _));
                let privacy = matches!(d, Dialog::DmPrivacy(None, _));
                let invite = if let Dialog::Invite(g, None) = &d {
                    Some(g.clone())
                } else {
                    None
                };
                self.dialog = Some(d);
                let mut tasks = vec![];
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
                        |r| Msg::DialogDone(r.map(DialogOk::Code)),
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
            Msg::DialogInput(field, value) => match &mut self.dialog {
                Some(
                    Dialog::Create(f)
                    | Dialog::Join(f)
                    | Dialog::NewChannel(_, f)
                    | Dialog::FolderName(_, f)
                    | Dialog::NewPersona(None, f)
                    | Dialog::Avatar(f)
                    | Dialog::CommunitySettings(_, f)
                    | Dialog::Bio(f)
                    | Dialog::EditPersona(_, f)
                    | Dialog::Report { form: f, .. },
                ) => {
                    if field == 0 {
                        f.a = value;
                    } else {
                        f.b = value;
                    }
                }
                _ => {}
            },
            Msg::SwitcherQuery(q) => {
                if let Some(Dialog::Switcher { query, selected }) = &mut self.dialog {
                    *query = q;
                    *selected = 0;
                }
            }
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
                    let n = chat.switcher_results(query).len().max(1);
                    let next = (i64::try_from(*selected).unwrap_or(0) + i64::from(delta))
                        .rem_euclid(i64::try_from(n).unwrap_or(1));
                    *selected = usize::try_from(next).unwrap_or(0);
                }
            }
            Msg::Jump(target) => {
                self.dialog = None;
                if let Some(chat) = &mut self.chat {
                    let fx = chat.navigate(&target);
                    return self.after_navigation(fx);
                }
            }
            Msg::OpenDm(user) => {
                if self.chat.as_ref().is_some_and(|c| c.me.id == user) {
                    return Task::none();
                }
                return self.update(Msg::AskPersona(PersonaFor::OpenDm(vec![user])));
            }
            Msg::DmOpened(Ok(dm)) => {
                if let Some(chat) = &mut self.chat {
                    let id = dm.id.clone();
                    chat.add_dm(dm);
                    let fx = chat.select_dm(&id);
                    return self.after_navigation(fx);
                }
            }
            Msg::DmOpened(Err(e)) | Msg::InviteJoined(Err(e)) => self.toast(e.0),
            Msg::Shot(0) => {
                let who = std::env::var("HARMONY_DESKTOP_SHOT_USER").unwrap_or("u-ada".into());
                let open = if who == "none" {
                    Task::none()
                } else {
                    self.update(Msg::OpenProfile(UserId::new(who)))
                };
                let wait = Task::perform(tokio::time::sleep(Duration::from_secs(3)), |()| {
                    Msg::Shot(1)
                });
                return Task::batch([open, wait]);
            }
            Msg::Shot(_) => {
                return iced::window::latest()
                    .and_then(iced::window::screenshot)
                    .map(Msg::ShotTaken);
            }
            Msg::ShotTaken(shot) => {
                if let Some(path) = &self.profile_shot
                    && let Some(img) = image::RgbaImage::from_raw(
                        shot.size.width,
                        shot.size.height,
                        shot.rgba.to_vec(),
                    )
                {
                    let _ = img.save(path);
                }
                return iced::exit();
            }
            Msg::OpenProfile(user) => {
                let Some(chat) = &self.chat else {
                    return Task::none();
                };
                let scope = match &chat.nav {
                    Nav::Channel(g, _) => crate::backend::ProfileScope {
                        community: Some(g.clone()),
                        dm: None,
                    },
                    Nav::Dm(c) => crate::backend::ProfileScope {
                        community: None,
                        dm: Some(c.clone()),
                    },
                    Nav::Home => crate::backend::ProfileScope::default(),
                };
                self.dialog = Some(Dialog::Profile(Box::new(ProfilePage {
                    user: user.clone(),
                    at: Some(crate::pointer::position()),
                    scope: scope.clone(),
                    view: None,
                    error: None,
                    roles: None,
                })));
                let who = user.clone();
                return self.call(
                    move |b| Box::pin(async move { b.profile_of(user, scope).await }),
                    move |r| Msg::ProfileLoaded(who.clone(), r),
                );
            }
            Msg::ProfileLoaded(user, result) => {
                if let Some(Dialog::Profile(page)) = &mut self.dialog
                    && page.user == user
                {
                    match result {
                        Ok(v) => page.view = Some(v),
                        Err(e) => page.error = Some(e.0),
                    }
                }
            }
            Msg::AskPersona(purpose) => {
                let p = purpose.clone();
                return self.call(
                    |b| Box::pin(async move { b.personas().await }),
                    move |r| Msg::PersonasFor(p.clone(), r),
                );
            }
            Msg::PersonasFor(purpose, result) => {
                let personas = result.unwrap_or_default();
                // Only the places that change an existing choice ask even without personas.
                if personas.is_empty()
                    && !matches!(purpose, PersonaFor::Community(_) | PersonaFor::Dm(_))
                {
                    return self.run_persona(purpose, None);
                }
                if personas.is_empty() {
                    self.toast(
                        "You have no personas yet. Make one in Settings, Security.".to_owned(),
                    );
                    return Task::none();
                }
                let selected = self.chat.as_ref().and_then(|c| match &purpose {
                    PersonaFor::Community(g) => c.detail(g).and_then(|d| d.my_persona.clone()),
                    PersonaFor::Dm(d) => c.dm(d).and_then(|d| d.my_persona.clone()),
                    _ => None,
                });
                self.dialog = Some(Dialog::ChoosePersona {
                    purpose,
                    personas,
                    selected,
                    form: Form::default(),
                });
            }
            Msg::PickPersona(choice) => {
                if let Some(Dialog::ChoosePersona { selected, .. }) = &mut self.dialog {
                    *selected = choice;
                }
            }
            Msg::EditBio => {
                return self.call(
                    |b| Box::pin(async move { b.my_profile().await }),
                    Msg::BioLoaded,
                );
            }
            Msg::BioLoaded(result) => {
                let bio = result
                    .map(|p| p.bio.unwrap_or_default())
                    .unwrap_or_default();
                self.bio_editor = text_editor::Content::with_text(&bio);
                self.dialog = Some(Dialog::Bio(Form::default()));
                return operation::focus("dialog-input");
            }
            Msg::DialogSubmit => return self.dialog_submit(),
            Msg::DialogDone(result) => return self.dialog_done(result),
            Msg::CloseDialog => {
                let made_code = matches!(
                    self.dialog,
                    Some(Dialog::Recovery(Some(_), _) | Dialog::NewPersona(Some(_), _))
                );
                self.dialog = None;
                if made_code && self.settings.is_some() {
                    // The Security page shows the new state.
                    return self.update(Msg::SettingsTab(SettingsTab::Security));
                }
            }
            Msg::CopyText(text) => return iced::clipboard::write(text),

            Msg::OpenSettings => {
                self.settings = Some(Settings {
                    tab: SettingsTab::Account,
                    sessions: None,
                    security: None,
                });
                self.dialog = None;
                return self.load_account();
            }
            Msg::Account(m) => return self.update_account(m),
            Msg::Automation(m) => return self.update_automation(m),
            Msg::Moderation(m) => return self.update_moderation(m),
            Msg::MemberRoles(m) => return self.update_member_roles(m),
            Msg::Approval(m) => return self.update_approval(m),
            Msg::CloseSettings => self.settings = None,
            Msg::SettingsTab(tab) => {
                if let Some(s) = &mut self.settings {
                    s.tab = tab;
                    if tab == SettingsTab::Admin {
                        return self.load_admin();
                    }
                    if tab == SettingsTab::Account {
                        return self.load_account();
                    }
                    if tab == SettingsTab::Bots {
                        return self.load_bots();
                    }
                    if tab == SettingsTab::Security {
                        return self.call(
                            move |b| Box::pin(async move { b.security_info().await }),
                            Msg::SecurityLoaded,
                        );
                    }
                    if tab == SettingsTab::Sessions && s.sessions.is_none() {
                        let sessions = self.call(
                            move |b| Box::pin(async move { b.list_sessions().await }),
                            Msg::SessionsLoaded,
                        );
                        return Task::batch([sessions, self.load_admin_links()]);
                    }
                }
            }
            Msg::SecurityLoaded(r) => match (r, &mut self.settings) {
                (Ok(info), Some(s)) => s.security = Some(info),
                (Err(e), _) => self.toast(format!("Could not load the key backup state: {e}")),
                _ => {}
            },
            Msg::ReportReason(i) => {
                if let Some(Dialog::Report { reason, .. }) = &mut self.dialog {
                    *reason = i.min(REPORT_REASONS.len() - 1);
                }
            }
            Msg::SessionsLoaded(r) => match (r, &mut self.settings) {
                (Ok(list), Some(s)) => s.sessions = Some(list),
                (Err(e), _) => self.toast(format!("Could not load sessions: {e}")),
                _ => {}
            },
            Msg::Revoke(id) => {
                let id2 = id.clone();
                return self.call(
                    move |b| Box::pin(async move { b.revoke_session(id).await }),
                    move |r| Msg::Revoked(id2.clone(), r),
                );
            }
            Msg::Revoked(id, r) => match r {
                Ok(()) => {
                    if let Some(list) = self.settings.as_mut().and_then(|s| s.sessions.as_mut()) {
                        list.retain(|x| x.id != id);
                    }
                }
                Err(e) => self.toast(e.0),
            },
            Msg::SetPresence(p) => {
                if let Some(chat) = &mut self.chat {
                    let me = chat.me.id.clone();
                    chat.on_event(
                        Event::PresenceChanged {
                            user: me,
                            presence: p,
                        },
                        self.now,
                    );
                }
                return self.call(
                    move |b| Box::pin(async move { b.set_presence(p).await }),
                    Msg::Ignored,
                );
            }
            Msg::SetAccent(i) => {
                self.accent = i;
                self.save_appearance();
            }
            Msg::SetThemeMode(m) => {
                self.theme_mode = m;
                crate::theme::set_mode(m);
                self.save_appearance();
            }
            Msg::SignOut => {
                return self.call(
                    |b| Box::pin(async move { b.logout().await }),
                    |_| Msg::SignedOut,
                );
            }
            Msg::SignedOut => {
                self.chat = None;
                self.settings = None;
                self.dialog = None;
                self.screen = Screen::Login(self.new_login(None));
            }

            Msg::Escape => {
                if self.mention.is_some() {
                    self.mention = None;
                } else if self.rail_menu.take().is_some() {
                } else if self.dialog.is_some() {
                    self.dialog = None;
                } else if self.moderation.take().is_some() {
                } else if self.settings.is_some() {
                    self.settings = None;
                } else if self.chat.as_mut().is_some_and(|c| c.rail.close()) {
                } else {
                    return self.update(Msg::CancelCompose);
                }
            }
            Msg::DismissToast => self.toast = None,
            Msg::TypingSent(r) => {
                if let Err(e) = r {
                    eprintln!("typing notice not sent: {}", e.0);
                }
            }
            Msg::Ignored(r) => {
                if let Err(e) = r {
                    self.toast(e.0);
                }
            }
        }
        Task::none()
    }

    fn dispatch_send(&self, out: crate::backend::OutgoingMessage) -> Task<Msg> {
        let (channel, client_id) = (out.channel.clone(), out.client_id.clone());
        self.call(
            move |b| Box::pin(async move { b.send_message(out).await }),
            move |result| Msg::SendDone {
                channel: channel.clone(),
                client_id: client_id.clone(),
                result,
            },
        )
    }

    fn submit(&mut self) -> Task<Msg> {
        let text = self.composer.text();
        let Some(chat) = &mut self.chat else {
            return Task::none();
        };
        if let Some(id) = self.editing.take() {
            let content = chat.resolve_mentions(text.trim()).text;
            let Some(ch) = chat.current_channel().cloned() else {
                return Task::none();
            };
            self.composer = text_editor::Content::new();
            if content.is_empty() {
                return Task::none();
            }
            chat.edit_local(&ch, &id, content.clone());
            return self.call(
                move |b| Box::pin(async move { b.edit_message(ch, id, content).await }),
                Msg::Ignored,
            );
        }
        if self.uploading > 0 {
            return Task::none();
        }
        // A DM with someone new is a draft: its first message starts it as a request.
        if let Nav::Dm(id) = &chat.nav
            && let Some(dm) = chat.dm(id)
        {
            if dm.status.locked() {
                return Task::none();
            }
            if dm.status == crate::backend::DmStatus::Draft {
                let content = chat.resolve_mentions(text.trim()).text;
                if !self.attachments.is_empty() {
                    self.toast("No attachments until they accept your message.".to_owned());
                    return Task::none();
                }
                let Some(to) = dm.participants.first().map(|u| u.id.clone()) else {
                    return Task::none();
                };
                let persona = dm.my_persona.clone();
                if content.is_empty() {
                    return Task::none();
                }
                self.composer = text_editor::Content::new();
                self.mention = None;
                return self.call(
                    move |b| {
                        Box::pin(async move { b.send_first_message(to, content, persona).await })
                    },
                    Msg::DmOpened,
                );
            }
        }
        if let Some(ch) = chat.current_channel() {
            let wait = chat.slow_remaining(ch, now_ms());
            if wait > 0 {
                self.toast(format!("Slow mode: you can send again in {wait} s."));
                return Task::none();
            }
        }
        let attachments = std::mem::take(&mut self.attachments);
        let Some(out) = chat.send(&text, self.reply_to.take(), attachments.clone(), now_ms())
        else {
            self.attachments = attachments;
            return Task::none();
        };
        self.composer = text_editor::Content::new();
        self.mention = None;
        Task::batch([
            self.dispatch_send(out),
            operation::snap_to(TIMELINE, scrollable::RelativeOffset::START),
        ])
    }

    /// Does what a persona choice was for, with `persona` (`None`: the root identity).
    fn run_persona(&mut self, purpose: PersonaFor, persona: Option<String>) -> Task<Msg> {
        match purpose {
            PersonaFor::Join(code) => self.call(
                move |b| Box::pin(async move { b.join_invite_as(code, persona).await }),
                |r| Msg::DialogDone(r.map(DialogOk::Joined)),
            ),
            PersonaFor::Create(name, host) => self.call(
                move |b| Box::pin(async move { b.create_community_as(name, host, persona).await }),
                |r| Msg::DialogDone(r.map(DialogOk::Community)),
            ),
            PersonaFor::OpenDm(users) => {
                self.dialog = None;
                self.call(
                    move |b| Box::pin(async move { b.open_dm_as(users, persona).await }),
                    Msg::DmOpened,
                )
            }
            PersonaFor::Community(g) => {
                let g2 = g.clone();
                self.call(
                    move |b| Box::pin(async move { b.set_community_persona(g, persona).await }),
                    move |r| Msg::DialogDone(r.map(|()| DialogOk::Channel(g2.clone()))),
                )
            }
            PersonaFor::Dm(c) => self.call(
                move |b| Box::pin(async move { b.set_dm_persona(c, persona).await }),
                |r| Msg::DialogDone(r.map(|()| DialogOk::DmsChanged)),
            ),
        }
    }

    fn dialog_submit(&mut self) -> Task<Msg> {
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
                self.call(
                    move |b| Box::pin(async move { b.set_bio(bio).await }),
                    |r| Msg::DialogDone(r.map(|()| DialogOk::Note("Bio saved.".into()))),
                )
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
            Some(Dialog::Join(f)) if !f.busy => {
                f.busy = true;
                let purpose = PersonaFor::Join(f.a.clone());
                self.call(
                    |b| Box::pin(async move { b.personas().await }),
                    move |r| Msg::PersonasFor(purpose.clone(), r),
                )
            }
            Some(Dialog::NewChannel(g, f)) if !f.busy => {
                f.busy = true;
                let (g, name, topic) = (g.clone(), f.a.clone(), f.b.clone());
                let g2 = g.clone();
                self.call(
                    move |b| Box::pin(async move { b.create_channel(g, None, name, topic).await }),
                    move |r| Msg::DialogDone(r.map(|_| DialogOk::Channel(g2.clone()))),
                )
            }
            Some(
                Dialog::Avatar(f)
                | Dialog::CommunitySettings(_, f)
                | Dialog::Banner(f)
                | Dialog::PersonaPicture(_, _, f)
                | Dialog::CommunityBanner(_, f),
            ) if !f.busy && f.a.trim().is_empty() => {
                f.error = Some("Choose a picture first.".into());
                Task::none()
            }
            Some(Dialog::Avatar(f)) if !f.busy => {
                f.busy = true;
                let path = PathBuf::from(f.a.trim());
                self.call(
                    move |b| Box::pin(async move { b.set_avatar(path).await }),
                    |r| Msg::DialogDone(r.map(|()| DialogOk::Note("Avatar changed.".into()))),
                )
            }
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
            Some(Dialog::Banner(f)) if !f.busy => {
                f.busy = true;
                let path = PathBuf::from(f.a.trim());
                self.call(
                    move |b| Box::pin(async move { b.set_banner(path).await }),
                    |r| Msg::DialogDone(r.map(|()| DialogOk::Note("Banner changed.".into()))),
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
            Some(Dialog::CommunitySettings(g, f)) if !f.busy => {
                f.busy = true;
                let (g, path) = (g.clone(), PathBuf::from(f.a.trim()));
                self.call(
                    move |b| Box::pin(async move { b.set_community_icon(g, path).await }),
                    |r| {
                        Msg::DialogDone(
                            r.map(|()| DialogOk::Note("Community icon changed.".into())),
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
                match what {
                    Confirm::SignOutOthers => self.call(
                        move |b| Box::pin(async move { b.revoke_other_sessions().await }),
                        |r| {
                            Msg::DialogDone(r.map(|n| {
                                DialogOk::Note(format!("Signed out {n} other device(s)."))
                            }))
                        },
                    ),
                    Confirm::DeleteBackup => self.call(
                        move |b| Box::pin(async move { b.delete_key_backup().await }),
                        |r| {
                            Msg::DialogDone(
                                r.map(|()| DialogOk::Note("Key backup deleted.".into())),
                            )
                        },
                    ),
                }
            }
            Some(Dialog::Switcher { query, selected }) => {
                let hits = chat.switcher_results(query);
                let target = hits.get(*selected).map(|h| h.target.clone());
                self.dialog = None;
                match (target, &mut self.chat) {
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

    fn dialog_done(&mut self, result: Res<DialogOk>) -> Task<Msg> {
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
                            | Dialog::CommunitySettings(..)
                            | Dialog::DeletePersona(..)
                    )
                );
                self.dialog = None;
                self.toast(text);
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
                        | Dialog::Avatar(f)
                        | Dialog::CommunitySettings(_, f)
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
                    _ => self.toast(e.0),
                }
                Task::none()
            }
        }
    }
}

/// A test hook: with `HARMONY_DESKTOP_SCREENSHOT=<file.png>` the window is saved as a picture after
/// `HARMONY_DESKTOP_SCREENSHOT_DELAY_MS` (default 6000), then the app exits. Screenshots run in a
/// virtual display, never on the user's session.
pub fn screenshot_task() -> Task<Msg> {
    if std::env::var_os("HARMONY_DESKTOP_SCREENSHOT").is_none() {
        return Task::none();
    }
    let delay = std::env::var("HARMONY_DESKTOP_SCREENSHOT_DELAY_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6000);
    Task::future(tokio::time::sleep(std::time::Duration::from_millis(delay)))
        .then(|()| iced::window::latest())
        .and_then(iced::window::screenshot)
        .map(Msg::Screenshot)
}

pub fn initials(name: &str) -> String {
    let mut it = name.split_whitespace().filter_map(|w| w.chars().next());
    let first = it.next();
    let second = it.next();
    first
        .into_iter()
        .chain(second)
        .flat_map(char::to_uppercase)
        .collect()
}

#[cfg(test)]
mod persona_tests {
    use super::*;
    use crate::backend::PersonaInfo;
    use crate::mock::MockBackend;

    fn app() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoggedIn(Ok(crate::mock::seed_user())));
        app.chat = Some(Chat::new(crate::mock::seed_user()));
        app
    }

    fn persona(pid: &str) -> PersonaInfo {
        PersonaInfo {
            pid: pid.into(),
            display_name: None,
            bio: None,
            avatar: None,
            banner: None,
        }
    }

    #[test]
    fn without_personas_there_is_nothing_to_choose() {
        let mut app = app();
        let _ = app.update(Msg::PersonasFor(
            PersonaFor::Join("code".into()),
            Ok(vec![]),
        ));
        assert!(!matches!(app.dialog, Some(Dialog::ChoosePersona { .. })));
    }

    #[test]
    fn with_personas_joining_asks_which_identity() {
        let mut app = app();
        let _ = app.update(Msg::PersonasFor(
            PersonaFor::Join("code".into()),
            Ok(vec![persona("work")]),
        ));
        let Some(Dialog::ChoosePersona { selected, .. }) = &app.dialog else {
            panic!("no choice shown");
        };
        assert_eq!(*selected, None, "the root identity is the default");
        let _ = app.update(Msg::PickPersona(Some("work".into())));
        let Some(Dialog::ChoosePersona { selected, .. }) = &app.dialog else {
            panic!();
        };
        assert_eq!(selected.as_deref(), Some("work"));
    }

    #[test]
    fn changing_the_persona_of_a_community_needs_a_persona() {
        let mut app = app();
        let _ = app.update(Msg::PersonasFor(
            PersonaFor::Community(CommunityId::new("g")),
            Ok(vec![]),
        ));
        assert!(app.dialog.is_none());
        assert!(app.toast.is_some());
    }

    #[test]
    fn a_name_opens_the_profile_page() {
        let mut app = app();
        let _ = app.update(Msg::OpenProfile(UserId::new("ada@x.org")));
        assert!(matches!(app.dialog, Some(Dialog::Profile(_))));
    }
}

#[cfg(test)]
mod invite_tests {
    use super::*;
    use crate::mock::MockBackend;

    fn signed_out() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedOut)));
        app
    }

    fn info(signup: bool) -> InviteInfo {
        InviteInfo {
            dm: true,
            title: "Alice".into(),
            detail: "Alice invites you to chat.".into(),
            signup_available: signup,
            server: "https://chat.example.org".into(),
            page_url: "https://chat.example.org/invite/abc".into(),
        }
    }

    fn login(app: &App) -> &Login {
        match &app.screen {
            Screen::Login(l) => l,
            _ => panic!("not on the sign-in screen"),
        }
    }

    #[test]
    fn a_previewed_invite_sets_the_server_and_waits_for_sign_in() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginInviteToggle);
        let _ = app.update(Msg::LoginInviteInput(
            "https://chat.example.org/invite/abc".into(),
        ));
        let _ = app.update(Msg::LoginInviteChecked(Ok(info(true))));
        let l = login(&app);
        assert!(l.invite_open && l.invite.is_some());
        assert_eq!(l.server, "https://chat.example.org");
        assert!(l.pending.is_none(), "nothing is joined before signing in");
        // Typing again forgets the preview.
        let _ = app.update(Msg::LoginInviteInput("other".into()));
        assert!(login(&app).invite.is_none());
    }

    #[test]
    fn signing_in_with_an_invite_remembers_it_until_the_lists_are_loaded() {
        let mut app = signed_out();
        let link = "https://chat.example.org/invite/abc";
        let _ = app.update(Msg::LoginInviteInput(link.into()));
        let _ = app.update(Msg::LoginInviteChecked(Ok(info(false))));
        let _ = app.update(Msg::SignIn);
        assert_eq!(login(&app).pending.as_deref(), Some(link));
        let me = User {
            id: crate::backend::UserId::new("me@chat.example.org"),
            name: "Me".into(),
            handle: "me@chat.example.org".into(),
            presence: Presence::Online,
            status: None,
            avatar: None,
            bot: false,
            persona: None,
        };
        let _ = app.update(Msg::LoggedIn(Ok(me)));
        assert_eq!(app.pending_join.as_deref(), Some(link));
        assert!(matches!(app.screen, Screen::Main));
    }

    #[test]
    fn signing_in_without_an_invite_joins_nothing() {
        let mut app = signed_out();
        let _ = app.update(Msg::SignIn);
        assert!(login(&app).pending.is_none());
    }

    #[test]
    fn the_signup_button_opens_the_browser_and_guides_the_user_back() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginInviteChecked(Ok(info(true))));
        let _ = app.update(Msg::LoginInviteSignup);
        assert!(
            login(&app)
                .note
                .as_deref()
                .is_some_and(|n| n.contains("browser"))
        );
    }

    #[test]
    fn a_refused_preview_shows_the_error_and_keeps_the_box_open() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginInviteToggle);
        let _ = app.update(Msg::LoginInviteChecked(Err(BackendError(
            "That invite is not valid any more.".into(),
        ))));
        let l = login(&app);
        assert!(l.invite.is_none() && l.invite_open);
        assert_eq!(
            l.error.as_deref(),
            Some("That invite is not valid any more.")
        );
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;
    use crate::mock::MockBackend;

    fn signed_out() -> App {
        let (mut app, _) = App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        );
        let _ = app.update(Msg::LoginChecked(Ok(LoginStatus::SignedOut)));
        app
    }

    fn login(app: &App) -> &Login {
        match &app.screen {
            Screen::Login(l) => l,
            _ => panic!("not on the sign-in screen"),
        }
    }

    fn me() -> User {
        User {
            id: crate::backend::UserId::new("me@chat.example.org"),
            name: "Me".into(),
            handle: "me@chat.example.org".into(),
            presence: Presence::Online,
            status: None,
            avatar: None,
            bot: false,
            persona: None,
        }
    }

    #[test]
    fn the_code_box_opens_and_closes() {
        let mut app = signed_out();
        assert_eq!(login(&app).code_step, CodeStep::Closed);
        let _ = app.update(Msg::LoginCodeToggle);
        assert_eq!(login(&app).code_step, CodeStep::Entering);
        let _ = app.update(Msg::LoginCodeToggle);
        assert_eq!(login(&app).code_step, CodeStep::Closed);
    }

    #[test]
    fn nothing_is_opened_without_a_code() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginCodeToggle);
        let _ = app.update(Msg::LoginCodeInput("   ".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        assert_eq!(login(&app).code_step, CodeStep::Entering);
    }

    #[test]
    fn opening_the_link_waits_for_the_user_to_continue() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginCodeToggle);
        let _ = app.update(Msg::LoginCodeInput("BBmjB5".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        assert_eq!(login(&app).code_step, CodeStep::Opening);
        // The login does not start before the browser has the link.
        let _ = app.update(Msg::LoginCodeContinue);
        assert!(!login(&app).busy);
        let _ = app.update(Msg::LoginCodeOpened(Ok(())));
        assert_eq!(login(&app).code_step, CodeStep::Opened);
        let _ = app.update(Msg::LoginCodeContinue);
        let l = login(&app);
        assert!(l.busy && l.via_code);
    }

    #[test]
    fn a_refused_code_shows_the_error_and_lets_the_user_try_again() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginCodeToggle);
        let _ = app.update(Msg::LoginCodeInput("bad".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        let _ = app.update(Msg::LoginCodeOpened(Err(BackendError("No.".into()))));
        let l = login(&app);
        assert_eq!(l.code_step, CodeStep::Entering);
        assert_eq!(l.error.as_deref(), Some("No."));
        let _ = app.update(Msg::LoginCodeInput("good".into()));
        assert!(login(&app).error.is_none());
    }

    #[test]
    fn a_changed_code_must_be_opened_again() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginCodeInput("one".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        let _ = app.update(Msg::LoginCodeOpened(Ok(())));
        let _ = app.update(Msg::LoginCodeInput("two".into()));
        assert_eq!(login(&app).code_step, CodeStep::Entering);
    }

    #[test]
    fn a_passkey_is_offered_once_after_signing_in_with_a_code() {
        let mut app = signed_out();
        let _ = app.update(Msg::LoginCodeInput("BBmjB5".into()));
        let _ = app.update(Msg::LoginCodeOpen);
        let _ = app.update(Msg::LoginCodeOpened(Ok(())));
        let _ = app.update(Msg::LoginCodeContinue);
        let _ = app.update(Msg::LoggedIn(Ok(me())));
        assert!(matches!(app.dialog, Some(Dialog::PasskeyOffer)));
        // "Not now" just closes it, and it does not come back.
        let _ = app.update(Msg::CloseDialog);
        assert!(app.dialog.is_none());
    }

    #[test]
    fn a_normal_sign_in_offers_no_passkey() {
        let mut app = signed_out();
        let _ = app.update(Msg::SignIn);
        let _ = app.update(Msg::LoggedIn(Ok(me())));
        assert!(app.dialog.is_none());
    }

    #[test]
    fn accepting_the_offer_closes_it() {
        let mut app = signed_out();
        app.dialog = Some(Dialog::PasskeyOffer);
        let _ = app.update(Msg::PasskeyOfferAccept);
        assert!(app.dialog.is_none());
    }
}

/// Clears the hovered message only if it is still `left`.
fn unhover(hovered: &mut Option<MessageId>, left: &MessageId) {
    if hovered.as_ref() == Some(left) {
        *hovered = None;
    }
}

#[cfg(test)]
mod hover_tests {
    use super::*;

    #[test]
    fn a_late_exit_does_not_clear_the_newly_hovered_message() {
        let a = MessageId("a".into());
        let b = MessageId("b".into());
        // Moving up: b (earlier in the tree) enters before a exits, so a's exit comes second.
        let mut hovered = Some(b.clone());
        unhover(&mut hovered, &a);
        assert_eq!(hovered, Some(b.clone()));
        unhover(&mut hovered, &b);
        assert_eq!(hovered, None);
    }
}

#[cfg(test)]
mod markdown_tests {
    use super::*;
    use crate::compose_keys::Fmt;
    use crate::mock::MockBackend;

    fn app() -> App {
        App::boot(
            Arc::new(MockBackend::new()),
            Arc::new(crate::picker::FixedPicker::default()),
        )
        .0
    }

    /// Opens a draft DM with someone who has no 1:1 DM yet (the mock's farid).
    fn draft_app() -> App {
        let mut app = app();
        let backend = Arc::clone(&app.backend);
        let me = crate::backend::User {
            id: UserId::new("u-me"),
            name: "Me".into(),
            handle: "me@harmony.example".into(),
            presence: crate::backend::Presence::Online,
            status: None,
            avatar: None,
            bot: false,
            persona: None,
        };
        app.chat = Some(Chat::new(me));
        app.screen = Screen::Main;
        let dm = futures_lite_block(backend.open_dm(vec![UserId::new("u-farid")])).unwrap();
        let _ = app.update(Msg::DmOpened(Ok(dm)));
        app
    }

    fn futures_lite_block<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn opening_a_dm_with_someone_new_shows_an_empty_draft() {
        let app = draft_app();
        let chat = app.chat.as_ref().unwrap();
        let Nav::Dm(id) = &chat.nav else {
            panic!("not in a DM")
        };
        assert_eq!(chat.dm(id).unwrap().status, crate::backend::DmStatus::Draft);
    }

    #[test]
    fn a_first_message_with_an_attachment_is_refused_with_a_note() {
        let mut app = draft_app();
        app.composer = text_editor::Content::with_text("hello");
        app.attachments = vec![Attachment {
            id: String::new(),
            name: "a.png".into(),
            size: 1,
            mime: "image/png".into(),
        }];
        let _ = app.submit();
        assert!(app.toast.as_ref().is_some_and(|(t, _)| t.contains("until")));
        assert_eq!(app.composer.text().trim_end(), "hello", "the text is kept");
    }

    #[test]
    fn the_first_message_opens_a_waiting_conversation_that_takes_no_more() {
        let mut app = draft_app();
        app.composer = text_editor::Content::with_text("hello farid");
        let _ = app.submit();
        assert!(app.composer.text().trim().is_empty());
        let backend = Arc::clone(&app.backend);
        let dm = futures_lite_block(backend.send_first_message(
            UserId::new("u-farid"),
            "hello farid".into(),
            None,
        ))
        .unwrap();
        assert_eq!(dm.status, crate::backend::DmStatus::Waiting);
        let _ = app.update(Msg::DmOpened(Ok(dm)));
        let chat = app.chat.as_ref().unwrap();
        assert!(
            chat.dms
                .iter()
                .all(|d| d.status != crate::backend::DmStatus::Draft),
            "the draft is replaced"
        );
        let Nav::Dm(id) = &chat.nav else { panic!() };
        assert_eq!(
            chat.dm(id).unwrap().status,
            crate::backend::DmStatus::Waiting
        );
        // The waiting DM takes no more messages.
        assert!(chat.dm(id).unwrap().status.locked());
    }

    #[test]
    fn a_failed_typing_notice_shows_no_error() {
        let mut app = app();
        let _ = app.update(Msg::TypingSent(Err(crate::backend::BackendError(
            "rate limited".into(),
        ))));
        assert!(app.toast.is_none());
    }

    #[test]
    fn clicking_a_spoiler_reveals_only_that_one() {
        let mut app = app();
        let _ = app.update(Msg::RevealSpoiler(MessageId::new("m1"), 1));
        assert!(app.revealed.contains(&(MessageId::new("m1"), 1)));
        assert!(!app.revealed.contains(&(MessageId::new("m1"), 0)));
        assert!(!app.revealed.contains(&(MessageId::new("m2"), 1)));
    }

    #[test]
    fn a_shortcut_wraps_the_selected_text() {
        let mut app = app();
        app.composer = text_editor::Content::with_text("say hello");
        app.composer
            .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
        for _ in 0..5 {
            app.composer
                .perform(text_editor::Action::Select(text_editor::Motion::Left));
        }
        let _ = app.update(Msg::Format(Fmt::Italic));
        assert_eq!(app.composer.text().trim_end(), "say *hello*");
    }

    #[test]
    fn links_to_other_schemes_are_never_opened() {
        // The parser makes no link of them, and the handler double-checks.
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "/relative",
            "mailto:a@b.c",
        ] {
            assert!(!harmony_markdown::is_valid_target(bad), "{bad}");
            let mut app = app();
            let _ = app.update(Msg::OpenLink(bad.to_owned()));
            assert!(app.toast.is_none(), "{bad}");
        }
    }
}

/// The bio as typed, ready to save: trailing blank lines and spaces go (the editor keeps a final
/// newline), the rest stays as written.
pub fn bio_text(typed: &str) -> String {
    typed.trim_end().to_owned()
}

#[cfg(test)]
mod bio_tests {
    use super::bio_text;

    #[test]
    fn a_bio_keeps_its_lines_but_not_the_trailing_newline() {
        assert_eq!(bio_text("Hi\n\n**me**\n"), "Hi\n\n**me**");
        assert_eq!(bio_text("  \n"), "");
    }
}
