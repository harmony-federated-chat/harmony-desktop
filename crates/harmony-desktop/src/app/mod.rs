// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The Elm-style shell: application state, messages and `update`. Anything with real logic
//! lives in [`crate::state`]; this module wires it to the backend and to iced.

// Every area file shares the names of its parent (`use super::*`), so a moved function keeps
// working without a list of imports to maintain.
#![allow(clippy::wildcard_imports)]

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use iced::futures::StreamExt;
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{scrollable, text_editor};
use iced::{Subscription, Task, event, window};

use crate::backend::{
    Attachment, Backend, BackendError, ChannelId, Community, CommunityDetail, CommunityId,
    DmChannel, DmInvite, Event, FolderId, Invite, InviteInfo, Joined, LoginStatus,
    Message as ChatMessage, MessageId, MessagePage, Millis, Presence, RailEntry, SecurityInfo,
    SessionInfo, User, UserId, now_ms,
};
use crate::files::Files;
use crate::images::{Decoded, ImageCache};
use crate::picker::{ChosenImage, FilePicker, PickError, Picked};
use crate::rail::{RailItem, Target};
use crate::richtext::Mentionable;
use crate::state::{Chat, Field, Nav, Toggled};

mod attachments;
mod chanperms;
mod composer;
mod dialogs;
pub(crate) use dialogs::details_unchanged;
mod dms;
mod drops;
pub(crate) use drops::{DropMsg, DropTarget, DropUi};
mod extras;
mod lanes;
pub(crate) use lanes::LaneMsg;
mod login;
mod msgnotify;
pub(crate) use msgnotify::is_locked;
mod navigation;
mod notif;
mod paste;
pub(crate) use paste::PasteMsg;
mod profile;
mod rail;
pub use rail::{Edge, NAV_ROW, RailDrag, line_at};
mod readers;
pub use readers::ReadersMsg;
pub(crate) mod resume;
mod settings;
mod status;
mod timeline;
mod typing;
mod update;
pub use timeline::JumpMsg;
pub(crate) use update::build_time;
pub use update::{Checked, Stage, UpdateMsg, Updater, Updates};
mod voice;
mod write;
pub use write::WriteMsg;

pub const TIMELINE: &str = "timeline";
pub const PAGE_SIZE: usize = 40;
const TOAST_MS: Millis = 6_000;

pub(crate) type Res<T> = Result<T, BackendError>;

#[derive(Debug, Clone)]
pub struct Initial {
    pub communities: Vec<Community>,
    pub details: Vec<CommunityDetail>,
    pub dms: Vec<DmChannel>,
    /// `None`: it could not be loaded.
    pub rail: Option<Vec<RailEntry>>,
    /// The other servers that do not answer.
    pub down: Vec<String>,
    /// Why the list of communities is not the whole one.
    pub unlisted: Option<BackendError>,
    /// `None`: they could not be loaded.
    pub pins: Option<std::collections::HashMap<CommunityId, Vec<ChannelId>>>,
}

#[derive(Debug, Clone)]
pub enum DialogOk {
    Community(Community),
    /// Joined with an invite: a community, or the DM of a personal link.
    Joined(Joined),
    Channel(CommunityId),
    /// This account left the community.
    Left(CommunityId),
    Blocked(UserId),
    Invite(Invite),
    /// Finished; the text is shown as a notice.
    Note(String),
    /// A member was kicked, banned or timed out (the text is shown as a notice).
    Moderated(CommunityId, String),
    /// Somebody else's message was deleted.
    Deleted(ChannelId, MessageId),
    /// The persona of a DM changed: show the lists again.
    DmsChanged,
    /// A recovery code, to be shown once.
    Code(String),
    /// The community (ID and name) was deleted by this account.
    CommunityDeleted(CommunityId, String),
    /// A thread was started: open it.
    Thread(crate::backend::ThreadInfo),
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Msg {
    /// The invite cards under messages.
    Invite(crate::invite_card::InviteMsg),
    /// The switch for starting at sign-in to the computer.
    Autostart(crate::autostart::AutostartMsg),
    /// Taking up the saved session again.
    Resume(resume::ResumeMsg),
    // startup, sign-in and sign-out
    LoginChecked(Res<LoginStatus>),
    /// Closes the app.
    Quit,
    ServerInput(String),
    /// The server answered the look before the browser (or did not), for this attempt.
    ServerChecked(u64, Res<()>),
    /// The browser sign-in of this attempt came to an end.
    LoginAnswered(u64, Res<User>),
    /// "Cancel" while the server is looked at or the browser is waited for.
    SignInCancel,
    /// Copies the messages that were not sent when the session ended.
    CopyUnsent,
    SignIn,
    LoggedIn(Res<User>),
    Passkey(crate::passkey_gate::PasskeyMsg),
    LoginInviteToggle,
    LoginInviteInput(String),
    LoginInviteCheck,
    LoginInviteChecked(Res<InviteInfo>),
    /// Opens the invite's page in the browser, where the account is created.
    LoginInviteSignup,
    LoginCodeToggle,
    LoginCodeInput(String),
    /// Opens the one-time link in the browser.
    LoginCodeOpen,
    LoginCodeOpened(Res<()>),
    /// The browser shows the user is signed in: run the normal login.
    LoginCodeContinue,
    /// After signing in with a code: add a passkey on this device (or not).
    PasskeyOfferAccept,
    SignOut,
    SignedOut,
    // navigation: communities, channels, conversations
    /// The invite pending since sign-in was joined (or not).
    InviteJoined(Res<Joined>),
    /// The communities and the unavailable servers, listed again.
    /// A community could not be loaded.
    DetailFailed(CommunityId, crate::backend::BackendError),
    Listed(Res<(Vec<Community>, Vec<String>)>),
    Initial(Res<Initial>),
    GoHome,
    SelectCommunity(CommunityId),
    SelectChannel(CommunityId, ChannelId),
    SelectDm(ChannelId),
    ToggleCategory(crate::backend::CategoryId),
    ToggleMembers,
    /// A lane header: collapse, expand, close, or the breadcrumb.
    Lane(LaneMsg),
    Readers(ReadersMsg),
    /// An extra chat lane beside the main chat.
    Extra(crate::extras::ExtraMsg),
    /// Ctrl+click, middle-click or "Open beside" on a channel or DM: an extra lane for it.
    OpenBeside(Nav),
    /// The modifier keys changed: Ctrl (open beside) and Shift (delete without asking).
    Modifiers {
        ctrl: bool,
        shift: bool,
    },
    // channel management: menus, moving, categories
    /// Opens or closes the menu of a channel or category in the sidebar.
    ChannelMenu(crate::chanlayout::MenuTarget),
    /// A press or a scroll outside that menu.
    ChannelMenuClose,
    /// An entry of that menu: it is done and the menu closes.
    ChannelMenuPick(Box<Msg>),
    ChannelMove(
        CommunityId,
        crate::chanlayout::MenuTarget,
        crate::chanlayout::Step,
    ),
    ChannelMoveTo(CommunityId, ChannelId, crate::backend::CategoryId),
    /// The mouse went down on a channel row or category header (a click, or a drag to come).
    ChanDragPress(crate::chanlayout::DragItem),
    /// The pointer is over a row while dragging; `true` in the upper half.
    ChanDragHover(crate::chanlayout::DragRow, bool),
    /// The mouse went up over a row or header: ends a click or a drag.
    ChanDragRelease(crate::chanlayout::DragItem),
    /// A move, rename or delete finished (or failed); the community is listed again.
    ChannelOpDone(CommunityId, Res<()>),
    /// As `ChannelOpDone`, with the voice list as it was, for a refusal.
    VoiceOrderDone(CommunityId, Vec<crate::backend::Channel>, Res<()>),
    /// Opens the Permissions dialog of a channel or category (its ID, name, whether a category).
    OpenChanPerms(CommunityId, String, String, bool),
    ChanPerms(crate::chanperms::ChanPermsMsg),
    /// Opens the notification settings of a community or channel (§2.21.3).
    OpenNotifications(crate::notif::Scope, String),
    /// A choice in that dialog.
    NotifChoose(crate::notif::Scope, String, crate::notif::Choice),
    NotifLoaded(Res<crate::notif::Settings>),
    NotifSaved(crate::notif::Scope, String, Res<crate::notif::Setting>),
    /// Opens the "Set status" dialog (custom status and activity, chat spec §2.19).
    OpenStatus,
    Status(crate::status::StatusMsg),
    /// Voice channels, the call panel and the video grid.
    Voice(crate::voice::VoiceMsg),
    DetailLoaded(Res<CommunityDetail>, bool),
    DmsLoaded(Res<Vec<DmChannel>>),
    Jump(Nav),
    OpenDm(UserId),
    Write(WriteMsg),
    DmOpened(Res<DmChannel>),
    /// The main composer's first message to someone new went out: the conversation replaces the draft.
    FirstMessageSent(Res<DmChannel>),
    // direct messages: requests, personal invite links, privacy
    DmInvitesLoaded(Res<Vec<DmInvite>>),
    DmInviteNew,
    RequestsLoaded(Res<Vec<crate::backend::DmRequestInfo>>),
    RequestAccept(String),
    RequestIgnore(String, bool),
    RequestBlock(String, bool),
    RequestDone(Res<()>),
    RequestBlocked(Res<()>),
    PrivacyLoaded(Res<crate::backend::DmPrivacy>),
    SetDmFrom(String),
    SetCommunityDms(CommunityId, Option<bool>),
    DmInviteRevoke(String),
    // the server rail: folders, dragging, menus
    /// The mouse went down on a rail item: a click, or the start of a drag.
    RailPress(RailItem),
    /// What the pointer is over while a rail item is held.
    RailOver(Target),
    /// Where the pointer is while a rail item is held.
    RailPointer(iced::Point),
    /// Scrolls the rail while the pointer is near its top or bottom.
    RailScroll,
    /// The mouse went up, wherever it is: ends a click or a drag of a rail item.
    RailRelease,
    /// The held rail item is let go without a drop: the finger or the window was lost.
    RailAbort,
    /// A release that nothing took ends the drag of a channel.
    RailCancelDrag,
    /// Right click on a rail item; the number is where the menu goes (pixels from the top).
    RailMenu(RailItem, f32),
    CloseRailMenu,
    RailAction(RailAction),
    RailLoaded(Res<Vec<RailEntry>>),
    RailSaved(Res<()>),
    // the timeline: pages, events, hovering, reactions, read receipts
    Page {
        channel: ChannelId,
        older: bool,
        result: Res<MessagePage>,
    },
    /// Read receipts of a channel (harmony-chat §2.10.1), and the user's own sharing settings.
    ReceiptsLoaded(ChannelId, Res<Vec<crate::backend::ReadReceipt>>),
    PeopleChangesLoaded(ChannelId, Res<Vec<crate::calls::PeopleChange>>),
    HeldLoaded(ChannelId, Res<Option<String>>),
    RequestTextsLoaded(ChannelId, Res<Vec<crate::backend::RequestText>>),
    ReceiptSettingsLoaded(Res<crate::backend::ReceiptSettings>),
    SetReceipts(bool),
    /// The DM's own choice: `None` follows the setting.
    SetDmReceipts(ChannelId, Option<bool>),
    /// Everyone who read up to this message, in a dialog.
    ShowReaders(ChannelId, MessageId),
    Scrolled(scrollable::Viewport),
    Event(Event),
    Tick,
    Hover(Option<MessageId>),
    /// A link in a message was clicked (only valid targets are opened).
    OpenLink(String),
    /// A press on a `#channel` link in a message.
    OpenChannelLink(ChannelId),
    /// A spoiler (its number in the message) was clicked.
    RevealSpoiler(MessageId, usize),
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
    // attachments and images
    ImageLoaded(String, Result<Vec<Decoded>, String>),
    WindowOpened(iced::window::Id),
    /// The window got or lost the focus.
    WindowFocus(bool),
    /// The user clicked a message's notification (its id).
    NotificationClicked(String),
    /// The window's scale factor, at its start and when it changes.
    Rescaled(f32),
    PreviewLoaded(String, Res<crate::files::Picture>),
    /// A picture in the timeline came into view, or left it.
    PreviewShown(String),
    PreviewHidden(String),
    PreviewDecoded(String, Res<crate::images::Decoded>),
    ViewImage(Attachment),
    Viewer(crate::zoom::ViewerMsg),
    SaveFile(Attachment),
    /// Where the save dialog put the file (`Ok(None)`: cancelled).
    SavePathChosen(Attachment, Result<Option<PathBuf>, PickError>),
    Saved(String, Res<std::path::PathBuf>),
    OpenFile(std::path::PathBuf),
    FileDropped(PathBuf),
    /// Files dragged over the window, and their drop under Wayland.
    Drop(DropMsg),
    /// Ctrl+V in a message box.
    Paste(PasteMsg),
    /// The paperclip: ask for files to attach.
    AttachPick,
    AttachPicked(crate::state::Nav, Result<Picked, PickError>),
    /// A file read for the conversation it was picked in.
    Uploaded(crate::state::Nav, Res<Attachment>),
    RemoveAttachment(usize),
    // composing, sending and message actions
    Composer(text_editor::Action),
    Submit,
    SendDone {
        channel: ChannelId,
        client_id: MessageId,
        result: Res<ChatMessage>,
    },
    /// The message `client_id` was refused because its channel opened; `found` is it on the
    /// server, stored by an earlier try.
    OpenedSend {
        channel: ChannelId,
        client_id: MessageId,
        found: Res<Option<ChatMessage>>,
    },
    EditDone {
        channel: ChannelId,
        id: MessageId,
        /// The text before the edit.
        before: Option<String>,
        content: String,
        result: Res<Vec<String>>,
    },
    Retry(MessageId),
    /// A formatting shortcut of the composer.
    Format(crate::compose_keys::Fmt),
    MentionPick(usize),
    /// The arrow keys with suggestions open: move the selected row.
    MentionStep(isize),
    Reply(MessageId),
    Edit(MessageId),
    Delete(MessageId),
    /// Opens the "more" menu of a message at the pointer (channel, message, its extra lane), or
    /// closes it.
    MessageMenu(Option<(ChannelId, MessageId, Option<u32>)>),
    /// An entry of that menu: it closes, then the entry is done.
    MessagePick(Box<Msg>),
    /// The pointer is over a sidebar row, and left it (ignored if it is over another by now).
    RowHover(crate::chanlayout::MenuTarget),
    RowUnhover(crate::chanlayout::MenuTarget),
    React(MessageId, String),
    CancelCompose,
    /// Arrow up in the empty message field.
    EditLast,
    /// A typing notice was sent. Typing is best effort, so a failure shows no error.
    TypingSent(Res<()>),
    // dialogs
    /// The "Choose a picture" button of the avatar and icon dialogs.
    PickImage,
    /// A picture chosen or dropped for the avatar or icon (`Ok(None)`: cancelled).
    ImagePicked(Result<Option<ChosenImage>, PickError>),
    /// Test hook for screenshots of the mock: the "more" menu of a message near the end.
    DemoMoreMenu,
    OpenDialog(Dialog),
    DialogInput(usize, String),
    DialogSubmit,
    DialogDone(Res<DialogOk>),
    CloseDialog,
    /// A press beside the dialog.
    DialogPressedOutside,
    CopyText(String),
    /// The user scrolled, or pressed something: the message jumped to is no longer held.
    ReleaseHold,
    SwitcherQuery(String),
    SwitcherMove(i32),
    /// A message picked in the search, by its place among the hits.
    PickHit(usize),
    /// The reason chosen in the report dialog.
    ReportReason(usize),
    // settings and account
    OpenSettings,
    CloseSettings,
    /// The app's own update.
    Update(UpdateMsg),
    SettingsTab(SettingsTab),
    /// Account self-service and administration.
    Account(crate::account::AccountMsg),
    /// Bots, approving sign-ins and showing a code to approve on another device.
    Automation(crate::automation::AutomationMsg),
    /// The menu under the community's name.
    CommunityMenu(crate::communitymenu::MenuMsg),
    /// The moderation screen of a community.
    Moderation(crate::moderation::ModMsg),
    /// Custom emoji, stickers and pins.
    Expr(crate::expressions::ExprMsg),
    /// The role checklist on a profile.
    MemberRoles(crate::roles::MemberRolesMsg),
    /// Device approval: new-sign-in notices, the waiting screen.
    Approval(crate::approval::ApprovalMsg),
    SessionsLoaded(Res<Vec<SessionInfo>>),
    SecurityLoaded(Res<SecurityInfo>),
    Devices(crate::devices::DevicesMsg),
    SetPresence(Presence),
    SetAccent(usize),
    SetThemeMode(crate::theme::ThemeMode),
    // profiles and personas
    /// A test hook (`HARMONY_DESKTOP_SHOT`): open a profile page, then save a screenshot.
    Shot(u8),
    ShotTaken(iced::window::Screenshot),
    /// Opens the profile page of somebody (from a name, an avatar or the member list).
    OpenProfile(UserId),
    /// The profile as the conversation of this channel shows the person.
    OpenProfileIn(UserId, ChannelId),
    /// A community in common on a profile was clicked: close the profile and open it.
    ProfileCommunity(CommunityId),
    ProfileLoaded(UserId, Res<crate::backend::ProfileView>),
    /// Opens or closes a part of the profile card.
    ProfileCard(crate::view_profile::CardMsg),
    /// The menu on a user, and what it leads to (see `usermenu.rs`).
    UserMenu(crate::usermenu::UserMenuMsg),
    Block(crate::wayout::BlockMsg),
    /// Asks which identity to use, if the account has personas.
    AskPersona(PersonaFor),
    /// The account's personas, asked for with each conversation ("Show as").
    MyPersonas(Res<Vec<crate::backend::PersonaInfo>>),
    /// Opens or closes the conversation's menu.
    ConvMenu,
    PersonasFor(PersonaFor, Res<Vec<crate::backend::PersonaInfo>>),
    PickPersona(Option<String>),
    /// Opens the bio editor with the current bio.
    EditBio,
    /// The own signed profile.
    Own(crate::own_profile::OwnMsg),
    /// An edit in the bio dialog.
    BioEdit(text_editor::Action),
    // misc
    /// A test hook (`HARMONY_DESKTOP_SCREENSHOT`): the window as a picture.
    Screenshot(iced::window::Screenshot),
    /// "Add a device" (`add_device.rs`).
    AddDevice(crate::add_device::AddMsg),
    Escape,
    /// A letter typed while no text field has the focus.
    TypedOutside(String),
    /// The mouse was pressed: the pane under it is the one to write in.
    PressedPane,
    DismissToast,
    Ignored(Res<()>),
    /// A reaction was set; the emoji that went without their picture.
    /// The server's answer to a press on a reaction of the message, which is taken back when it
    /// was refused.
    ReactionDone(ChannelId, MessageId, Toggled, Res<Vec<String>>),
    /// Jump to a message (pins, reply quotes) and back to the present.
    Locate(timeline::JumpMsg),
    // pinned channels (per user, synced)
    /// Pins a channel to the top of the community's channel list.
    PinChannel(CommunityId, ChannelId),
    UnpinChannel(CommunityId, ChannelId),
    /// Moves a channel up or down inside the "Pinned" section.
    MovePinned(CommunityId, ChannelId, crate::chanlayout::Step),
    PinnedChannelsLoaded(Res<std::collections::HashMap<CommunityId, Vec<ChannelId>>>),
    PinnedChannelsSaved(Res<()>),
    /// Threads, forum posts and announcement channels.
    Thread(crate::threads::ThreadMsg),
    /// Back and forward through where the user has been (buttons, mouse buttons 4 and 5, Alt+arrows).
    NavBack,
    NavForward,
}

/// What the context menu of the rail can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailAction {
    NewFolder(CommunityId),
    AddTo(CommunityId, FolderId),
    RemoveFromFolder(CommunityId),
    Move(RailItem, i32),
    ToTop(RailItem),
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
    /// The other sides of the user, each with its own name.
    Personas,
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
    /// Third text field (the description in community settings).
    pub c: String,
    /// The picture chosen in the avatar and icon dialogs, shown before it is uploaded.
    pub preview: Option<iced::widget::image::Handle>,
    /// A file is held over the window: let go, it becomes the picture.
    pub drop: bool,
    /// No file dialog could be shown, so the dialog asks for a typed path.
    pub typed_path: bool,
    pub busy: bool,
    pub error: Option<String>,
    /// Create dialog: the community goes to another server (its domain is `b`).
    pub other: bool,
    /// New-channel dialog: 0 text, 1 announcement, 2 forum.
    pub kind: u8,
    /// New-post dialog: what was last posted (title and text) and the name it was posted under.
    pub post_name: Option<(String, MessageId)>,
}

#[derive(Debug, Clone)]
pub enum Dialog {
    Add,
    /// The stepper of "Add a device"; its state is `App::add_device`.
    AddDevice,
    /// "Block a server" of the administration.
    BlockServer(crate::servers::BlockForm),
    /// "Close community" and "Delete for good" of the administration.
    CloseCommunity(crate::operator::CloseForm),
    DeleteForGood(crate::operator::DeleteForm),
    ReportServer(crate::operator::ServerReportForm),
    /// Whether to block somebody.
    Block(UserId, Form, crate::state::Nav),
    /// Whether to leave a community.
    Leave(CommunityId, Form),
    /// Logging out would lose the messages, or may.
    SignOutRisk(crate::wayout::LogoutRisk),
    /// Who read up to a message, with the times (read receipts).
    Readers(ChannelId, MessageId),
    Create(Form),
    Join(Form),
    NewChannel(CommunityId, Form),
    /// A new category (`a` is its name).
    NewCategory(CommunityId, Form),
    /// Rename a channel or category by ID (`a` is the name).
    RenameChannel(CommunityId, String, Form),
    /// Asks before a channel or category is deleted; `body` says what happens.
    DeleteChannel {
        community: CommunityId,
        id: String,
        title: String,
        body: String,
        form: Form,
    },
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
    /// "Write to somebody".
    Write(crate::write::WriteForm),
    /// An image over the dimmed window, with zoom.
    Image(Attachment, crate::zoom::Look),
    /// Choose the account's avatar (`a` is the image's path, `preview` the picture).
    Avatar(Form),
    /// Asks before a community is deleted: its ID and name. `a` is what was typed; the name has
    /// to match before Delete works.
    DeleteCommunity(CommunityId, String, Form),
    /// Report a message: the reason (index into [`REPORT_REASONS`]) and a comment (`b`).
    Report {
        channel: ChannelId,
        id: MessageId,
        reason: usize,
        form: Form,
    },
    /// Asks before a sensitive action; the browser confirms it afterwards.
    Confirm(Confirm, Form),
    /// The menu on a user (right click), opened at the point.
    UserMenu(UserId, iced::Point, crate::state::Nav),
    /// Asks before a kick, ban, timeout or somebody else's message is deleted; `a` is the reason.
    ModConfirm(crate::usermenu::Target, Form),
    /// Name a folder (`a` is the name).
    FolderName(FolderId, Form),
    /// The recovery code, shown once (`None` while it is being made).
    Recovery(Option<String>, Form),
    /// "Sign out" at another device ([`crate::devices`]).
    SignOutDevice,
    /// The new way into the backup after a loss.
    NewWay,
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
    /// "Is this still your profile?", with its values.
    ConfirmProfile,
    /// The bio editor was asked for and the profile could not be loaded.
    BioFailed,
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
    /// Name a thread to start from a message (`a` is the name).
    StartThread(ChannelId, MessageId, Form),
    /// A post in a forum channel: the title (`a`) and the first message (`b`).
    NewPost(ChannelId, Form),
    /// Who can see and use a channel or category (harmony-chat §2.5.3).
    ChannelPerms(Box<crate::chanperms::Editor>),
    /// The custom status and activity of the user.
    Status(Box<crate::status::StatusForm>),
    /// Notification settings of a community or channel.
    Notifications(crate::notif::Scope, String),
}

impl Dialog {
    /// Whether it is a small one that stands beside what was pressed. Warnings, search, long
    /// texts and the big editors stay in the middle.
    pub(crate) fn pops(&self) -> bool {
        matches!(
            self,
            Self::Add
                | Self::Create(..)
                | Self::Join(..)
                | Self::NewChannel(..)
                | Self::NewCategory(..)
                | Self::RenameChannel(..)
                | Self::FolderName(..)
                | Self::Invite(..)
                | Self::Readers(..)
                | Self::DmInvites(..)
                | Self::DmRequests
                | Self::DmPrivacy(..)
                | Self::Write(..)
                | Self::StartThread(..)
                | Self::Status(..)
                | Self::Notifications(..)
                | Self::ChoosePersona { .. }
        )
    }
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
    /// The roles that can be given and taken, for who may manage roles.
    pub roles: Option<crate::roles::MemberRoles>,
    /// What is open on the card.
    pub card: crate::view_profile::CardUi,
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
    /// Writing to these people from the dialog, which is as it was when the start began.
    Write(Vec<UserId>, Box<crate::write::WriteForm>),
    /// Changing the persona of a community.
    Community(CommunityId),
    /// Changing the persona of a DM.
    Dm(ChannelId),
}

/// What a [`Dialog::Confirm`] is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirm {
    /// Deleting a message (Shift+click on Delete skips the question).
    DeleteMessage(MessageId),
    SignOutOthers,
    /// Signing out here while the keys of signed-out devices still count.
    SignOutPending,
    DeleteBackup,
    /// Starting fresh from a device that may read already.
    StartFresh,
    /// The offer of a new backup after it, while a lost device may know the key.
    RemakeBackup,
    /// Deleting the open thread, with all its messages.
    DeleteThread,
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
    /// Set instead of `candidates` while a `/command` is typed (harmony-chat §2.20.3).
    pub commands: Vec<crate::backend::BotCommandInfo>,
    /// Set instead of the others while `:name` is typed: custom emoji first, then Unicode.
    pub emoji: Vec<crate::expressions::Pick>,
    pub selected: usize,
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Login {
    /// The texts of messages that were not sent when the session ended.
    pub unsent: Vec<String>,
    pub server: String,
    pub busy: bool,
    /// Looking whether a server answers, before the browser is opened.
    pub checking: bool,
    /// The server this sign-in goes to, kept from the press.
    pub signing_server: String,
    /// The server the pasted code's link was opened for: "Continue" signs in there.
    pub code_server: Option<String>,
    /// Counts sign-ins and their cancels: a late answer is dropped.
    pub attempt: u64,
    /// The browser sign-in that is waited for.
    pub waiting: Option<iced::task::Handle>,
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
    /// "Enter a code from my other device".
    pub code_step: CodeStep,
    pub code_input: String,
    /// The login in progress follows a code, so a passkey is offered afterwards.
    pub via_code: bool,
    /// Taking up the saved session again, when that did not work at once.
    pub resume: resume::Resume,
}

/// Where "Enter a code from my other device" is.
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
    /// A second app on the same data folder.
    AlreadyRunning,
    Main,
}

pub struct Settings {
    pub tab: SettingsTab,
    pub sessions: Option<Vec<SessionInfo>>,
    pub security: Option<SecurityInfo>,
}

#[allow(clippy::struct_excessive_bools)]
pub struct App {
    pub backend: Arc<dyn Backend>,
    pub(crate) picker: Arc<dyn FilePicker>,
    pub screen: Screen,
    pub chat: Option<Chat>,
    pub now: Millis,
    /// Since when messages that wait for their keys are shown.
    pub(crate) waiting: crate::waiting::Waiting,
    pub tz_offset_min: i32,
    pub composer: text_editor::Content,
    /// The text of the bio dialog (several lines).
    pub bio_editor: text_editor::Content,
    /// The own signed profile.
    pub own: crate::own_profile::OwnUi,
    pub reply_to: Option<MessageId>,
    pub editing: Option<MessageId>,
    pub attachments: Vec<Attachment>,
    pub uploading: usize,
    /// The app's own update.
    pub updates: Updates,
    pub autostart: crate::autostart::Ui,
    /// Started after an update: the program's file, until the window is open. The profile is
    /// not used before the old program has ended.
    pub handoff: Option<PathBuf>,
    pub files: Files,
    pub mention: Option<MentionPopup>,
    /// Reactions whose users are being fetched.
    pub(crate) asking: std::collections::HashSet<(MessageId, String)>,
    pub hovered: Option<MessageId>,
    pub message_menu: Option<crate::msgactions::Open>,
    /// The text marked in the message history.
    pub marking: crate::select::Marking,
    /// The sidebar row under the pointer: its buttons show.
    pub hovered_row: Option<crate::chanlayout::MenuTarget>,
    /// The spoilers the user clicked open: the message and the spoiler's number in it.
    pub revealed: std::collections::HashSet<(MessageId, usize)>,
    pub dialog: Option<Dialog>,
    /// Where the dialog stands, beside what was pressed; `None` is the middle of the screen.
    pub dialog_at: Option<iced::Point>,
    /// Something was typed or chosen in it: a press outside must not throw it away.
    pub dialog_typed: bool,
    /// The messages the search lists, found when what is typed changes.
    pub(crate) search_hits: Vec<crate::search::MessageHit>,
    /// The message requests, newest last.
    pub dm_requests: Vec<crate::backend::DmRequestInfo>,
    /// Numbers the attempts of "Write to somebody", so that a late answer finds no other.
    write_attempt: u64,
    pub settings: Option<Settings>,
    pub account: crate::account::AccountState,
    pub automation: crate::automation::AutomationState,
    pub moderation: Option<crate::moderation::ModState>,
    /// The emoji picker, when open.
    pub emoji_picker: Option<crate::expressions::Picker>,
    /// The emoji this user picks most, for the quick reactions and the picker.
    pub emoji_usage: crate::emoji_usage::EmojiUsage,
    /// The composers a `:name` is being typed in, as last seen.
    pub(crate) emoji_asking: Vec<(crate::expressions::SendFrom, ChannelId)>,
    /// The messages with custom emoji in or near view (`true`: in the open thread), and the
    /// picker's groups that were scrolled to: only their pictures are fetched.
    pub(crate) emoji_seen: std::collections::HashSet<(bool, MessageId)>,
    pub(crate) picker_seen: std::collections::HashSet<CommunityId>,
    /// The lanes beside the chat (thread, pins, members), for the channel in `lanes_at`.
    pub lanes: crate::lanes::Lanes,
    pub lanes_at: Option<ChannelId>,
    /// What was open in every channel, saved in `lanes.json`.
    pub lane_memory: crate::lanes::Memory,
    /// The extra chat lanes (their conversations and composers).
    pub extras: crate::extras::Extras,
    /// The list behind the lock of a private channel.
    pub readers: crate::readers::Readers,
    /// Saved extra lanes not yet brought back (their channels are still loading).
    pub pending_extras: Vec<crate::lanes::SavedExtra>,
    /// Ctrl is held.
    pub ctrl: bool,
    /// Shift is held: Delete on a message deletes it without asking.
    pub shift: bool,
    /// A lane's left edge being dragged.
    pub lane_drag: Option<crate::lanes::LaneDrag>,
    /// The "+" menu at the end of the lane row is showing.
    pub lane_menu: bool,
    /// Where the mouse was pressed last, for [`Msg::TypedOutside`].
    write_in: Option<paste::Place>,
    /// The account's personas, as last asked for.
    pub personas: Vec<crate::backend::PersonaInfo>,
    /// The list has come (an empty one too).
    pub personas_listed: bool,
    /// The conversation whose menu is open.
    pub conv_menu: Option<ChannelId>,
    /// Voice: the latest snapshot and what the user looks at.
    pub voice: crate::voice::VoiceUi,
    /// Shows the system notifications of incoming calls and new messages.
    pub notifier: Arc<dyn crate::callnotify::Notifier>,
    /// Whether the window has the focus.
    pub focused: bool,
    /// What to mark read once the window has the focus: the newest message of each conversation.
    unseen: std::cell::RefCell<Vec<crate::state::Effect>>,
    /// The message notifications on screen.
    pub(crate) notices: msgnotify::Notices,
    /// The thread panel: list, open thread and composer.
    pub thread_ui: crate::threads::ThreadUi,
    /// A test hook (`HARMONY_DESKTOP_OPEN_MODERATION=reports|audit|rules|roles`): open that tab of
    /// the first community once, for screenshots in a virtual display.
    demo_moderation: Option<crate::moderation::ModTab>,
    /// A test hook (`HARMONY_DESKTOP_OPEN_MEMBER_ROLES=<user id>`): open that member's profile
    /// in the open community once, with the role checklist.
    pub(crate) demo_member_roles: Option<UserId>,
    /// How often somebody signed in since the app started.
    pub(crate) sign_ins: u64,
    pub(crate) passkey: crate::passkey_gate::PasskeyGate,
    pub devices: crate::devices::DevicesUi,
    pub add_device: crate::add_device::AddDevice,
    pub approval: crate::approval::ApprovalUi,
    pub accent: usize,
    pub theme_mode: crate::theme::ThemeMode,
    pub toast: Option<(String, Millis, crate::theme::ToastKind)>,
    /// An invite pasted on the sign-in screen, joined once the lists are loaded.
    pending_join: Option<String>,
    /// Pictures of avatars and icons by id.
    pub images: ImageCache,
    /// The previews of the invites linked in messages.
    pub invites: crate::invite_card::Invites,
    /// The rail item held by the mouse.
    pub rail_drag: Option<RailDrag>,
    /// Files held over the window.
    pub drops: DropUi,
    #[cfg(all(unix, not(target_os = "macos")))]
    pub drop_listener: Option<Arc<harmony_drop::Listener>>,
    pub rail_menu: Option<RailMenuState>,
    /// The open menu under the community's name.
    pub community_menu: Option<crate::communitymenu::Open>,
    /// What was last copied: its button says so.
    pub copied: Option<String>,
    /// The message a jump went to, kept in its place while pictures around it load, until the
    /// user scrolls.
    pub held: Option<(ChannelId, MessageId)>,
    /// A save of the rail is under way; changes made meanwhile are saved after it.
    rail_saving: bool,
    rail_dirty: bool,
    /// The arrangement shown is the server's as loaded since the last break: only then is
    /// it saved over the server's.
    rail_fresh: bool,
    /// An arrangement came while a save was under way: load it again after that.
    rail_outdated: bool,
    /// The pins have been loaded; they are saved as whole lists, so never before.
    pins_loaded: bool,
    pub(crate) retries: crate::refresh::Retries,
    /// Where the test hook saves its screenshot.
    profile_shot: Option<PathBuf>,
}

/// Identifies the event subscription; one per backend instance.
/// The events of one session: the second value counts the sign-ins, so that a new session is
/// listened to anew however it was signed in.
struct EventSource(Arc<dyn Backend>, u64);

impl Hash for EventSource {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (Arc::as_ptr(&self.0).cast::<()>() as usize).hash(state);
        self.1.hash(state);
    }
}

/// The local time's distance from UTC.
#[cfg(windows)]
fn local_offset_minutes() -> i32 {
    harmony_media::windows::shell::local_offset_minutes()
}

/// The local time's distance from UTC.
#[cfg(not(windows))]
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

/// Whether this key presses the only button of "Harmony is already running".
pub(crate) fn closes_the_second_app(key: &Key) -> bool {
    matches!(key, Key::Named(Named::Enter))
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
            backend,
            picker,
            screen: Screen::Boot,
            chat: None,
            now: now_ms(),
            waiting: crate::waiting::Waiting::default(),
            tz_offset_min: local_offset_minutes(),
            composer: text_editor::Content::new(),
            bio_editor: text_editor::Content::new(),
            own: crate::own_profile::OwnUi::default(),
            reply_to: None,
            editing: None,
            attachments: vec![],
            uploading: 0,
            updates: Updates::default(),
            autostart: crate::autostart::Ui::default(),
            handoff: None,
            files: Files::default(),
            mention: None,
            asking: std::collections::HashSet::new(),
            hovered: None,
            message_menu: None,
            marking: crate::select::Marking::default(),
            hovered_row: None,
            revealed: std::collections::HashSet::new(),
            dialog: None,
            dialog_at: None,
            dialog_typed: false,
            search_hits: Vec::new(),
            dm_requests: Vec::new(),
            write_attempt: 0,
            settings: None,
            account: crate::account::AccountState::default(),
            automation: crate::automation::AutomationState::default(),
            moderation: None,
            emoji_picker: None,
            emoji_usage: crate::prefs::load_emoji_usage(),
            emoji_asking: Vec::new(),
            emoji_seen: std::collections::HashSet::new(),
            picker_seen: std::collections::HashSet::new(),
            lanes: crate::lanes::Lanes::with_widths(crate::prefs::load_lanes().widths),
            lane_drag: None,
            lane_menu: false,
            write_in: None,
            personas: Vec::new(),
            personas_listed: false,
            conv_menu: None,
            lanes_at: None,
            lane_memory: crate::prefs::load_lanes(),
            extras: crate::extras::Extras::default(),
            readers: crate::readers::Readers::default(),
            pending_extras: crate::prefs::load_lanes().extras,
            ctrl: false,
            shift: false,
            thread_ui: crate::threads::ThreadUi::default(),
            demo_moderation: std::env::var("HARMONY_DESKTOP_OPEN_MODERATION")
                .ok()
                .and_then(|v| match v.as_str() {
                    "reports" => Some(crate::moderation::ModTab::Reports),
                    "audit" => Some(crate::moderation::ModTab::Audit),
                    "overview" => Some(crate::moderation::ModTab::Overview),
                    "rules" => Some(crate::moderation::ModTab::Rules),
                    "roles" => Some(crate::moderation::ModTab::Roles),
                    "expressions" => Some(crate::moderation::ModTab::Expressions),
                    "webhooks" => Some(crate::moderation::ModTab::Webhooks),
                    _ => None,
                }),
            demo_member_roles: std::env::var("HARMONY_DESKTOP_OPEN_MEMBER_ROLES")
                .ok()
                .map(UserId::new),
            sign_ins: 0,
            passkey: crate::passkey_gate::PasskeyGate::default(),
            devices: crate::devices::DevicesUi::default(),
            add_device: crate::add_device::AddDevice::default(),
            approval: crate::approval::ApprovalUi::default(),
            accent: saved.accent.min(crate::theme::ACCENT_NAMES.len() - 1),
            // A test hook (`HARMONY_DESKTOP_THEME`) wins over the saved choice.
            theme_mode,
            toast: None,
            profile_shot: std::env::var_os("HARMONY_DESKTOP_SHOT").map(PathBuf::from),
            pending_join: None,
            images: ImageCache::default(),
            invites: crate::invite_card::Invites::default(),
            rail_drag: None,
            drops: DropUi::default(),
            #[cfg(all(unix, not(target_os = "macos")))]
            drop_listener: None,
            rail_menu: None,
            community_menu: None,
            copied: None,
            held: None,
            rail_saving: false,
            rail_dirty: false,
            rail_fresh: true,
            rail_outdated: false,
            pins_loaded: true,
            retries: crate::refresh::Retries::default(),
            voice: crate::voice::VoiceUi {
                chosen: crate::prefs::load_voice_devices(),
                ..crate::voice::VoiceUi::default()
            },
            notifier: Arc::new(crate::callnotify::Silent),
            focused: true,
            unseen: std::cell::RefCell::default(),
            notices: msgnotify::Notices::default(),
        };
        let task = app.sign_in_status();
        (app, task)
    }

    fn sign_in_status(&self) -> Task<Msg> {
        let backend = Arc::clone(&self.backend);
        Task::perform(
            async move { backend.login_status().await },
            Msg::LoginChecked,
        )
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
            event::listen_with(|event, status, id| match event {
                iced::Event::Keyboard(keyboard::Event::KeyPressed {
                    key,
                    modifiers,
                    repeat,
                    text,
                    ..
                }) => {
                    // A shortcut is not where the last press was.
                    if modifiers.control() || modifiers.alt() || modifiers.logo() {
                        crate::pointer::forget_press();
                    }
                    match key.as_ref() {
                        Key::Named(Named::Escape) => Some(Msg::Escape),
                        // Not when a text input took the key (Alt+arrow moves its cursor).
                        Key::Named(Named::ArrowLeft)
                            if modifiers.alt() && status == event::Status::Ignored =>
                        {
                            Some(Msg::NavBack)
                        }
                        Key::Named(Named::ArrowRight)
                            if modifiers.alt() && status == event::Status::Ignored =>
                        {
                            Some(Msg::NavForward)
                        }
                        // The stepper has no text field: its keys go to it. A held Enter does not
                        // run through its steps.
                        Key::Named(Named::Enter) if status == event::Status::Ignored && !repeat => {
                            Some(Msg::AddDevice(crate::add_device::AddMsg::Enter))
                        }
                        Key::Named(Named::Tab | Named::ArrowLeft | Named::ArrowRight)
                            if !modifiers.alt() && status == event::Status::Ignored =>
                        {
                            Some(Msg::AddDevice(crate::add_device::AddMsg::Move))
                        }
                        Key::Named(Named::ArrowDown) => Some(Msg::SwitcherMove(1)),
                        Key::Named(Named::ArrowUp) => Some(Msg::SwitcherMove(-1)),
                        Key::Character("k") if modifiers.control() => {
                            Some(Msg::OpenDialog(Dialog::Switcher {
                                query: String::new(),
                                selected: 0,
                            }))
                        }
                        _ if status == event::Status::Ignored => {
                            typing::starts(text.as_deref(), modifiers).map(Msg::TypedOutside)
                        }
                        _ => None,
                    }
                }
                iced::Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                    Some(Msg::Modifiers {
                        ctrl: m.control(),
                        shift: m.shift(),
                    })
                }
                iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
                    iced::mouse::Button::Back,
                )) => Some(Msg::NavBack),
                iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
                    iced::mouse::Button::Forward,
                )) => Some(Msg::NavForward),
                // A release that no rail item took ends a drag.
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                    iced::mouse::Button::Left,
                )) if status == event::Status::Ignored => Some(Msg::RailCancelDrag),
                // Where a small dialog then opens.
                iced::Event::Mouse(iced::mouse::Event::ButtonPressed(_)) => {
                    crate::pointer::pressed();
                    Some(Msg::PressedPane)
                }
                // Remembered without a message, so moving the pointer redraws nothing.
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                    crate::pointer::moved(position);
                    None
                }
                iced::Event::Window(window::Event::Resized(size)) => {
                    crate::pointer::resized(size);
                    None
                }
                iced::Event::Window(window::Event::Opened { .. }) => Some(Msg::WindowOpened(id)),
                iced::Event::Window(window::Event::Rescaled(scale)) => Some(Msg::Rescaled(scale)),
                iced::Event::Window(window::Event::FileDropped(path)) => {
                    Some(Msg::FileDropped(path))
                }
                _ => None,
            }),
            // Every release, so that a rail item let go anywhere is seen.
            event::listen_with(|event, _, _| rail::drag_end(&event)),
            event::listen_with(|event, _, id| drops::window_event(&event, id)),
            event::listen_with(|event, _, _| match event {
                iced::Event::Window(window::Event::Focused) => Some(Msg::WindowFocus(true)),
                iced::Event::Window(window::Event::Unfocused) => Some(Msg::WindowFocus(false)),
                _ => None,
            }),
            Subscription::run_with(NotifierSource(Arc::clone(&self.notifier)), |src| {
                src.0.clicks().map(Msg::NotificationClicked).boxed()
            }),
        ];
        if let Some(drag) = &self.rail_drag {
            subs.push(event::listen_with(|event, _, _| match event {
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                    Some(Msg::RailPointer(position))
                }
                // The release may never come once another window has the focus.
                iced::Event::Window(window::Event::Unfocused) => Some(Msg::RailAbort),
                _ => None,
            }));
            if drag.moving {
                subs.push(iced::time::every(Duration::from_millis(40)).map(|_| Msg::RailScroll));
            }
        }
        // Escape comes above; the page has one button and no widget takes a key.
        if matches!(self.screen, Screen::AlreadyRunning) {
            subs.push(event::listen_with(|event, _, _| match event {
                iced::Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) => {
                    closes_the_second_app(&key).then_some(Msg::Quit)
                }
                _ => None,
            }));
        }
        if self.lane_drag.is_some() {
            subs.push(event::listen_with(|event, _, _| match event {
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                    Some(Msg::Lane(LaneMsg::DragMove(position.x)))
                }
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                    iced::mouse::Button::Left,
                ))
                | iced::Event::Window(window::Event::Unfocused) => {
                    Some(Msg::Lane(LaneMsg::DragEnd))
                }
                _ => None,
            }));
        }
        if self.voice.preview_drag.is_some() {
            subs.push(event::listen_with(|event, _, _| match event {
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                    Some(Msg::Voice(crate::voice::VoiceMsg::PreviewMove(position)))
                }
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                    iced::mouse::Button::Left,
                ))
                | iced::Event::Window(window::Event::Unfocused) => {
                    Some(Msg::Voice(crate::voice::VoiceMsg::PreviewRelease))
                }
                _ => None,
            }));
        }
        if self.held.is_some() {
            subs.push(event::listen_with(|event, _, _| match event {
                iced::Event::Mouse(
                    iced::mouse::Event::WheelScrolled { .. } | iced::mouse::Event::ButtonPressed(_),
                )
                | iced::Event::Touch(iced::touch::Event::FingerPressed { .. }) => {
                    Some(Msg::ReleaseHold)
                }
                _ => None,
            }));
        }
        if matches!(self.updates.stage, Stage::Downloading { .. }) {
            subs.push(
                iced::time::every(Duration::from_millis(200))
                    .map(|_| Msg::Update(UpdateMsg::Progress)),
            );
        }
        subs.push(self.passkey_subscription());
        if let Some(source) = self.event_source() {
            subs.push(Subscription::run_with(source, |src| {
                src.0.events().map(Msg::Event).boxed()
            }));
        }
        Subscription::batch(subs)
    }

    fn event_source(&self) -> Option<EventSource> {
        // After the session ended: the statement of who signed this device out comes later.
        (self.chat.is_some() || self.devices.listening)
            .then(|| EventSource(Arc::clone(&self.backend), self.sign_ins))
    }

    /// What tells the event stream of one session from that of another.
    #[cfg(test)]
    pub(crate) fn event_stream_id(&self) -> Option<u64> {
        self.event_source().map(|s| {
            let mut hasher = std::hash::DefaultHasher::new();
            s.hash(&mut hasher);
            hasher.finish()
        })
    }

    pub fn update(&mut self, msg: Msg) -> Task<Msg> {
        if self.under_passkey_gate(&msg) {
            return Task::none();
        }
        let msg = match msg {
            Msg::AddDevice(crate::add_device::AddMsg::Enter) if self.passkey_gate_open() => {
                Msg::Passkey(crate::passkey_gate::PasskeyMsg::Add)
            }
            msg => msg,
        };
        // Who is in a call is named by what these bring: the members and the conversations.
        let names = matches!(
            msg,
            Msg::Initial(Ok(_)) | Msg::DetailLoaded(Ok(_), _) | Msg::DmsLoaded(Ok(_))
        );
        // These change how tall a message is.
        let pictures = matches!(
            msg,
            Msg::ImageLoaded(..) | Msg::PreviewLoaded(..) | Msg::PreviewDecoded(..)
        );
        // A right click that opens another menu passes the sidebar's by.
        if matches!(
            msg,
            Msg::RailMenu(..)
                | Msg::UserMenu(..)
                | Msg::MessageMenu(..)
                | Msg::Voice(crate::voice::VoiceMsg::Menu(..))
        ) && let Some(chat) = &mut self.chat
        {
            chat.channel_menu = None;
        }
        let tick = matches!(msg, Msg::Tick);
        let open = self.dialog_kind();
        self.note_typing(&msg);
        let task = self.update_msg(msg);
        self.place_dialog(open);
        self.sync_picks();
        if names {
            self.notify_waiting();
        }
        // What is on screen with the focus has been read.
        self.sweep_notices();
        let held = self.keep_place(pictures);
        let voice = if names {
            self.voice_refresh()
        } else {
            Task::none()
        };
        let relayer = self.sync_voice();
        self.sync_lanes();
        self.sync_rail_drag();
        self.sync_readers();
        self.sync_community_menu();
        self.sync_message_menu();
        self.sync_thread_files();
        let add = self.sync_add_device();
        self.sync_move();
        let screen = self.sync_moderation();
        let extras = self.sync_extras();
        let records = self.records_task();
        let usable = self.sync_usable();
        let seen = self.tell_seen();
        let due = if tick {
            self.update_due()
        } else {
            Task::none()
        };
        let passkey = self.passkey_step();
        Task::batch([
            passkey,
            usable,
            due,
            task,
            voice,
            add,
            relayer,
            extras,
            screen,
            held,
            records,
            seen,
            self.fetch_images(),
        ])
    }

    /// An emptied, left or changed input field forgets the channel picks that no longer apply.
    fn sync_picks(&mut self) {
        let Some(chat) = &mut self.chat else {
            return;
        };
        let open = chat.nav.clone();
        let thread = chat.threads.open.as_ref().map(|o| o.channel.clone());
        let thread = thread.map(|c| chat.nav_of(&c));
        let (composer, extras, ui) = (&self.composer, &self.extras, &self.thread_ui);
        let held = |content: &text_editor::Content| {
            let cursor = crate::compose_keys::cursor_byte(content);
            (content.text(), Some(cursor))
        };
        chat.sync_picks(|nav, field| match field {
            Field::Draft if *nav == open => Some(held(composer)),
            Field::Draft => {
                let x = extras.get(extras.find(nav)?)?;
                Some(held(&x.ui.draft))
            }
            Field::Thread => (thread.as_ref() == Some(nav)).then(|| held(&ui.draft)),
            Field::ThreadEdit => (thread.as_ref() == Some(nav))
                .then(|| ui.edit.as_ref().map(|(_, text)| (text.clone(), None)))?,
        });
    }

    fn update_msg(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::LoginChecked(..)
            | Msg::Quit
            | Msg::ServerInput(..)
            | Msg::ServerChecked(..)
            | Msg::LoginAnswered(..)
            | Msg::SignInCancel
            | Msg::CopyUnsent
            | Msg::SignIn
            | Msg::LoggedIn(..)
            | Msg::LoginInviteToggle
            | Msg::LoginInviteInput(..)
            | Msg::LoginInviteCheck
            | Msg::LoginInviteChecked(..)
            | Msg::LoginInviteSignup
            | Msg::LoginCodeToggle
            | Msg::LoginCodeInput(..)
            | Msg::LoginCodeOpen
            | Msg::LoginCodeOpened(..)
            | Msg::LoginCodeContinue
            | Msg::PasskeyOfferAccept
            | Msg::SignOut
            | Msg::SignedOut => self.update_login(msg),
            Msg::OpenChanPerms(g, id, name, category) => {
                if let Some(chat) = &mut self.chat {
                    chat.channel_menu = None;
                }
                self.open_chan_perms(g, id, name, category)
            }
            Msg::ChanPerms(m) => self.update_chan_perms(m),
            Msg::Invite(m) => self.update_invite(m),
            Msg::OpenStatus | Msg::Status(..) => self.update_status(msg),
            Msg::Voice(m) => self.update_voice(m),
            Msg::OpenNotifications(..)
            | Msg::NotifChoose(..)
            | Msg::NotifLoaded(..)
            | Msg::NotifSaved(..) => self.update_notif(msg),
            Msg::InviteJoined(..)
            | Msg::Initial(..)
            | Msg::GoHome
            | Msg::SelectCommunity(..)
            | Msg::SelectChannel(..)
            | Msg::SelectDm(..)
            | Msg::ToggleCategory(..)
            | Msg::ToggleMembers
            | Msg::ChannelMenu(..)
            | Msg::ChannelMenuClose
            | Msg::OpenChannelLink(..)
            | Msg::ChannelMenuPick(..)
            | Msg::ChannelMove(..)
            | Msg::ChannelMoveTo(..)
            | Msg::ChanDragPress(..)
            | Msg::ChanDragHover(..)
            | Msg::ChanDragRelease(..)
            | Msg::ChannelOpDone(..)
            | Msg::VoiceOrderDone(..)
            | Msg::PinChannel(..)
            | Msg::UnpinChannel(..)
            | Msg::MovePinned(..)
            | Msg::PinnedChannelsLoaded(..)
            | Msg::PinnedChannelsSaved(..)
            | Msg::DetailLoaded(..)
            | Msg::DmsLoaded(..)
            | Msg::Listed(..)
            | Msg::DetailFailed(..)
            | Msg::Jump(..)
            | Msg::OpenDm(..)
            | Msg::DmOpened(..)
            | Msg::FirstMessageSent(..)
            | Msg::NavBack
            | Msg::NavForward => self.update_navigation(msg),
            Msg::Write(msg) => self.update_write(msg),
            Msg::DmInvitesLoaded(..)
            | Msg::DmInviteNew
            | Msg::RequestsLoaded(..)
            | Msg::RequestAccept(..)
            | Msg::RequestIgnore(..)
            | Msg::RequestBlock(..)
            | Msg::RequestDone(..)
            | Msg::RequestBlocked(..)
            | Msg::PrivacyLoaded(..)
            | Msg::SetDmFrom(..)
            | Msg::SetCommunityDms(..)
            | Msg::DmInviteRevoke(..) => self.update_dms(msg),
            Msg::RailPress(..)
            | Msg::RailOver(..)
            | Msg::RailPointer(..)
            | Msg::RailScroll
            | Msg::RailRelease
            | Msg::RailAbort
            | Msg::RailCancelDrag
            | Msg::RailMenu(..)
            | Msg::CloseRailMenu
            | Msg::RailAction(..)
            | Msg::RailLoaded(..)
            | Msg::RailSaved(..) => self.update_rail(msg),
            // A hold begins and ends without the user doing anything.
            Msg::Tick if self.now / 1000 % 3 == 0 => {
                Task::batch([self.load_shown_holds(), self.update_timeline(msg)])
            }
            Msg::Page { .. }
            | Msg::ReceiptsLoaded(..)
            | Msg::PeopleChangesLoaded(..)
            | Msg::RequestTextsLoaded(..)
            | Msg::HeldLoaded(..)
            | Msg::ReceiptSettingsLoaded(..)
            | Msg::SetReceipts(..)
            | Msg::SetDmReceipts(..)
            | Msg::ConvMenu
            | Msg::ShowReaders(..)
            | Msg::Scrolled(..)
            | Msg::ReleaseHold
            | Msg::Event(..)
            | Msg::WindowFocus(..)
            | Msg::NotificationClicked(..)
            | Msg::Tick
            | Msg::Hover(..)
            | Msg::MessageMenu(..)
            | Msg::MessagePick(..)
            | Msg::RowHover(..)
            | Msg::RowUnhover(..)
            | Msg::OpenLink(..)
            | Msg::RevealSpoiler(..)
            | Msg::Unhover(..)
            | Msg::DemoMoreMenu
            | Msg::ReactionHover(..)
            | Msg::ReactorsLoaded { .. }
            | Msg::CaughtUp { .. } => self.update_timeline(msg),
            Msg::ImageLoaded(..)
            | Msg::PreviewLoaded(..)
            | Msg::PreviewShown(..)
            | Msg::PreviewHidden(..)
            | Msg::PreviewDecoded(..)
            | Msg::ViewImage(..)
            | Msg::Viewer(..)
            | Msg::SaveFile(..)
            | Msg::SavePathChosen(..)
            | Msg::Saved(..)
            | Msg::OpenFile(..)
            | Msg::FileDropped(..)
            | Msg::AttachPick
            | Msg::AttachPicked(..)
            | Msg::Uploaded(..)
            | Msg::RemoveAttachment(..) => self.update_attachments(msg),
            Msg::Composer(..)
            | Msg::Submit
            | Msg::SendDone { .. }
            | Msg::OpenedSend { .. }
            | Msg::EditDone { .. }
            | Msg::Retry(..)
            | Msg::Format(..)
            | Msg::MentionPick(..)
            | Msg::MentionStep(..)
            | Msg::Reply(..)
            | Msg::Edit(..)
            | Msg::EditLast
            | Msg::Delete(..)
            | Msg::React(..)
            | Msg::CancelCompose
            | Msg::TypingSent(..) => self.update_composer(msg),
            Msg::PickImage
            | Msg::ImagePicked(..)
            | Msg::OpenDialog(..)
            | Msg::DialogInput(..)
            | Msg::DialogSubmit
            | Msg::DialogDone(..)
            | Msg::CloseDialog
            | Msg::DialogPressedOutside
            | Msg::CopyText(..)
            | Msg::SwitcherQuery(..)
            | Msg::SwitcherMove(..)
            | Msg::PickHit(..)
            | Msg::ReportReason(..) => self.update_dialogs(msg),
            Msg::OpenSettings
            | Msg::CloseSettings
            | Msg::SettingsTab(..)
            | Msg::Account(..)
            | Msg::Automation(..)
            | Msg::Moderation(..)
            | Msg::MemberRoles(..)
            | Msg::Approval(..)
            | Msg::SessionsLoaded(..)
            | Msg::SecurityLoaded(..)
            | Msg::SetPresence(..)
            | Msg::SetAccent(..)
            | Msg::SetThemeMode(..) => self.update_settings(msg),
            Msg::TypedOutside(text) => self.typed_outside(text),
            Msg::PressedPane => {
                self.pressed_pane();
                Task::none()
            }
            Msg::Update(m) => self.update_update(m),
            Msg::Autostart(m) => self.update_autostart(m),
            Msg::Resume(m) => self.update_resume(m),
            Msg::Devices(m) => self.update_devices(m),
            Msg::Passkey(m) => self.update_passkey(m),
            Msg::AddDevice(m) => self.update_add_device(m),
            Msg::CommunityMenu(m) => self.update_community_menu(m),
            Msg::Expr(m) => self.update_expr(m),
            Msg::Locate(m) => self.update_jump(m),
            Msg::UserMenu(m) => self.update_user_menu(m),
            Msg::Block(m) => self.update_blocks(m),
            Msg::Thread(m) => self.update_thread(m),
            Msg::Lane(m) => self.update_lanes(&m),
            Msg::Readers(m) => self.update_readers(m),
            Msg::Extra(m) => self.update_extra(m),
            Msg::OpenBeside(nav) => self.open_beside(nav),
            Msg::Modifiers { ctrl, shift } => {
                self.ctrl = ctrl;
                self.shift = shift;
                Task::none()
            }
            Msg::Shot(..)
            | Msg::ShotTaken(..)
            | Msg::OpenProfile(..)
            | Msg::OpenProfileIn(..)
            | Msg::ProfileCommunity(..)
            | Msg::ProfileLoaded(..)
            | Msg::ProfileCard(..)
            | Msg::AskPersona(..)
            | Msg::MyPersonas(..)
            | Msg::PersonasFor(..)
            | Msg::PickPersona(..)
            | Msg::EditBio
            | Msg::BioEdit(..) => self.update_profile(msg),
            Msg::Own(m) => self.update_own(m),
            Msg::WindowOpened(id) => {
                let scale = iced::window::scale_factor(id).map(Msg::Rescaled);
                if let Some(target) = self.handoff.take() {
                    return Task::batch([scale, Self::take_over(target)]);
                }
                // This program has started: what an update left can go.
                if let Some(updater) = &self.updates.updater {
                    update::clean(updater);
                }
                scale
            }
            Msg::Rescaled(scale) => {
                self.images.set_scale(scale);
                Task::none()
            }
            Msg::Drop(msg) => self.update_drops(msg),
            Msg::Paste(msg) => self.update_paste(msg),
            Msg::Screenshot(..)
            | Msg::Escape
            | Msg::DismissToast
            | Msg::Ignored(..)
            | Msg::ReactionDone(..) => self.update_misc(msg),
        }
    }

    // The arms are as they were before the split; with the `_ => {}` fallthrough clippy would
    // like the inner `if` as a guard.
    #[allow(clippy::collapsible_match)]
    fn update_misc(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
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
                return self.quit();
            }
            Msg::Escape => {
                if matches!(self.screen, Screen::AlreadyRunning) {
                    return self.update(Msg::Quit);
                } else if self.rail_drag.take().is_some() {
                } else if self.lane_drag.is_some() {
                    return self.update(Msg::Lane(LaneMsg::DragEnd));
                } else if self.voice.fullscreen {
                    return self.set_fullscreen(false);
                } else if self.community_menu.take().is_some()
                    || self.conv_menu.take().is_some()
                    || self.message_menu.take().is_some()
                {
                } else if self.readers.open.is_some() {
                    self.readers.close();
                } else if std::mem::take(&mut self.lane_menu)
                    || self
                        .chat
                        .as_mut()
                        .is_some_and(|c| c.chan_drag.take().is_some())
                    || self.thread_ui.mention.take().is_some()
                    || self.extras.menu.take().is_some()
                    || self.voice.menu.take().is_some()
                    || std::mem::take(&mut self.voice.devices_open)
                {
                } else if self.mention.is_some() {
                    self.mention = None;
                } else if self.emoji_picker.take().is_some()
                    || self.rail_menu.take().is_some()
                    || self
                        .chat
                        .as_mut()
                        .is_some_and(|c| c.channel_menu.take().is_some())
                    || self.close_card_menu()
                {
                } else if self.dialog.is_some() {
                    self.leave_dialog();
                } else if self.moderation.take().is_some() {
                } else if self.settings.is_some() {
                    self.settings = None;
                } else if self.chat.as_mut().is_some_and(|c| c.rail.close()) {
                } else {
                    return self.update(Msg::CancelCompose);
                }
            }
            Msg::DismissToast => self.toast = None,
            Msg::ReactionDone(channel, id, done, r) => match r {
                Ok(dropped) => self.note_dropped(&dropped),
                Err(e) => {
                    if let Some(chat) = &mut self.chat {
                        chat.undo_reaction(&channel, &id, &done);
                    }
                    self.toast(e.0);
                }
            },
            Msg::Ignored(r) => {
                if let Err(e) = r {
                    self.toast(e.0);
                }
            }
            _ => {}
        }
        Task::none()
    }
}

/// The notifier as the source of its clicks: one stream for as long as it is the same one.
struct NotifierSource(Arc<dyn crate::callnotify::Notifier>);

impl std::hash::Hash for NotifierSource {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).cast::<u8>().hash(state);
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
pub(crate) fn test_dm(id: &str, with: &[&str]) -> DmChannel {
    let me = crate::mock::seed_user();
    let users = with
        .iter()
        .map(|n| crate::backend::User {
            id: UserId::new(*n),
            name: (*n).into(),
            handle: format!("{n}@x.org"),
            ..me.clone()
        })
        .collect();
    test_dm_of(id, users)
}

#[cfg(test)]
pub(crate) fn test_dm_of(id: &str, participants: Vec<crate::backend::User>) -> DmChannel {
    DmChannel {
        host: None,
        id: ChannelId::new(id),
        group: participants.len() > 1,
        participants,
        name: None,
        unread: 0,
        last_activity: 0,
        status: crate::backend::DmStatus::Open,
        pending: vec![],
        my_persona: None,
    }
}
