<!--
SPDX-FileCopyrightText: 2026 Harmony contributors
SPDX-License-Identifier: Apache-2.0 OR MIT
-->

# Desktop architecture

The protocol and server side are described in the harmony repository, `docs/architecture.md`.

## Desktop: where to change what

`crates/harmony-desktop/src/`. Logic lives in `state.rs` (testable without iced); `app/` wires it to the backend and iced (Elm style: `Msg` in, `Task` out); `view/` only draws. Neither `app/` nor `view/` has a file over about 900 lines.

| Change | Files |
|---|---|
| New backend call | the `Backend` trait in `backend.rs` (plus its types) → `real/` (`mod.rs`, or the topic file: `account.rs`, `roles.rs`, `moderation.rs`, `profile.rs`, `rail.rs`, `live*.rs`; wire/domain mapping in `map.rs`) → `mock.rs` (`mock_admin.rs`, `mock_automation.rs` for the admin and bot parts) |
| New `Msg` | add the variant to the enum in `app/mod.rs`, under its area heading; handle it in `update_<area>` in `app/<area>.rs`; add the variant to the matching line in `App::update_msg` (the dispatcher, exhaustive), or the compiler tells you |
| New screen or dialog | a `Dialog` variant in `app/mod.rs`; opening and submitting in `app/dialogs.rs` (`OpenDialog`, `dialog_submit`, `dialog_done`); drawing in `view/dialog/<kind>.rs` and the kind's line in `view/dialog/mod.rs`. A whole feature with its own state gets a pair like `moderation.rs` + `view_moderation.rs` |
| User menu, member mod actions, delete others' messages | `usermenu.rs` (items by perms and rank, `Msg::UserMenu`, `run`) + `view_usermenu.rs`; right-click wiring in `view/members.rs` and `view/timeline.rs`; `Backend::moderate_member` |
| Notification settings (levels, mutes, badge rules) | `notif.rs` (pure) + `app/notif.rs` (`Msg::Notif*`) + `view_notif.rs` (dialog); badges in `state.rs` (`channel_badge`, `community_badge`); `Backend::set_notifications` |
| Side lanes (thread, pins, members) | `lanes.rs` (pure: open order, collapse, fit to the window, per-channel memory in `lanes.json` via `prefs.rs`, `addable` = what the "+" lists) + `app/lanes.rs` (`Msg::Lane`, `sync_lanes`, the "+" menu state `lane_menu`) + `view_lanes.rs` (shared frame, strips, the "+" column and menu, SVG icons from `assets/icons/`). The lane row is the only control surface: the channel header has no panel buttons; the lane bodies are `view_threads::panel`, `view_expressions::pins_panel`, `view/members.rs` |
| Theme colours | `theme.rs`: `theme::t()` returns the palette of the mode in use; tokens come from `tokens_gen.rs` |
| Markdown | `mdview.rs` draws parsed Markdown (the parser is `harmony-markdown`); mentions, emoji and links in plain text are in `richtext.rs` |
| Extra chat lanes (more conversations beside the main chat) | `Lane::Extra(id)` in `lanes.rs` joins the same layout (LRU folding, `STRIP`, `MIN_CHAT`, widths per id; order main, side lanes, extras, members (always rightmost until lanes can be reordered); `Memory.extras` = `SavedExtra` list restored on start, extras are not kept per channel but carried over when the main channel changes) + `extras.rs` (`Extras`: id to conversation `Nav` and per-lane `ExtraUi` draft/reply/files, `ExtraMsg`) + `app/extras.rs` (`open_beside`, `dm_beside`, `make_main` swap, switcher, send via `Chat::send_in`, `sync_extras` = restore + `Chat::set_watching`) + `view_extras.rs` (header with channel switcher, timeline via `view::timeline::timeline_in`, composer). Opening: Ctrl+click (`Msg::Ctrl` tracks the key, `App::ctrl`), middle-click, "Open beside" in channel and DM menus (`MenuTarget::Dm`) = `Msg::OpenBeside(Nav)`. Read state: `Chat::watching` (unfolded extras) counts as viewing in `incoming`, `on_page`, `send_result`, `on_caught_up`; a folded lane's strip dot is `Chat::has_news`. Extras are full chats: per-lane `@name`/`/command` suggestions (`ExtraUi.mention`, `Chat::*_in(nav, ..)` resolve people, roles and commands in the lane's own community), Edit and Pin in the toolbar (`ExtraUi.editing`; `SetPin` pins in `channel_of_message`), typing notices sent and shown per lane, dropped files go to `Extras.hover` (the lane under the pointer), the emoji picker opens in the lane (`picker_layer(.., Some(id))`), and a jump to an open lane flashes its border (`Extras.flash`, 1 s). A DM opened while the main chat is a community channel (`Msg::DmOpened`: profile card, user menu, accepted request, invite link; also `Msg::Jump` and the Ctrl+K switcher) opens as a lane via `dm_beside`, on the Home/DM screen it becomes the main chat; a plain sidebar click on something an extra shows makes it the main chat (`make_main`), Ctrl+click jumps to the lane. A draft DM lane sends its first message with `send_first_message` (`ExtraMsg::FirstSent` re-points the lane at the real DM; the main composer uses `Msg::FirstMessageSent`), a waiting one shows "Request sent". The thread lane's channel crumb opens that channel's thread list in the lane. Every composer (main, thread, extra) uses `view::composer_box`: the `text_editor` keeps its own border and focus ring and fills the width, with `composer_pad` reserving room for the attach, emoji and send buttons laid over it in a `stack!` |
| Test hooks | `HARMONY_DESKTOP_MOCK=1` runs on `mock.rs`; `HARMONY_MOCK_SIGNED_IN=1` skips login; `HARMONY_MOCK_OPEN=<device-marks\|requests\|create-community\|security\|settings\|mention\|bio\|profile\|jump\|channel-perms\|community-delete\|thread\|forum\|lanes\|lane-add\|chat-lanes\|dm-beside\|delete-message\|admin-user\|pinned-channels\|channel-drag\|user-menu\|recent\|notifications\|voice\|voice-grid\|voice-screen\|voice-devices\|voice-menu\|call-ring\|call-record>` is handled in `app/navigation.rs` (`Msg::Initial`); `HARMONY_DESKTOP_OPEN_MODERATION`, `HARMONY_DESKTOP_OPEN_MEMBER_ROLES` and `HARMONY_DESKTOP_SHOT` are read in `App::boot` (`app/mod.rs`); `HARMONY_DESKTOP_WINDOW=<w>x<h>` sets the first window size; `HARMONY_DESKTOP_SCREENSHOT=<png>` (+ `_DELAY_MS`) saves the window and exits (`screenshot_task`) |

### `app/` (one `impl App` per area, each with `update_<area>` and its helpers)

| File | Area |
|---|---|
| `mod.rs` | `Msg`, `Dialog`, `Form`, `App`, `boot`, `subscription`, `update_msg` (the dispatcher), small misc messages |
| `login.rs` | sign-in, invite, code and sign-out flows |
| `navigation.rs` | `Initial`, communities, channels, conversations, `start_main`, `after_navigation` |
| `dms.rs` | DM requests, personal invite links, privacy |
| `rail.rs` | server rail: folders, drag, menu, saving |
| `timeline.rs` | pages, live events, hover, reactions, read receipts |
| `attachments.rs` | previews, saving, uploads, images (`fetch_images`) |
| `composer.rs` | typing, mentions (`refresh_mention`), `submit`, reply, edit, delete |
| `dialogs.rs` | `dialog_submit` and `dialog_done` for every dialog kind |
| `settings.rs` | tabs, sessions, presence, accent and theme |
| `profile.rs` | profile page, personas, bio |

`view/` mirrors this: `mod.rs` (`view`, `face`, `avatar`, `modal`, fonts), `login`, `rail`, `navigation` (sidebar, DM and channel lists), `timeline` (main area, messages), `attachments`, `composer`, `members`, `settings`, and `dialog/` (`mod.rs` dispatches by kind to `community`, `dm`, `persona`, `account`, `viewer`; shared `dialog_input`, `dialog_buttons`, `dialog_err`). A `Msg` or view moves between areas freely: the files share names through `use super::*`.

### Tests

Run in the dev container (see `RUN` in the Makefile), with a filter:
- `cargo test -p harmony-desktop state::` — pure logic (`state.rs`, `state_tests.rs`);
- `cargo test -p harmony-desktop app::composer` (or `app::login`, `app::profile`, `app::timeline`) — update tests sit in the area file they test;
- `cargo test -p harmony-desktop mock::`, `mdview::`, `richtext::` — mock backend, Markdown, mentions;
- real backend, against a throwaway PostgreSQL: `make test-db-only T="-p harmony-desktop real::tests::<filter>" CARGO_TARGET_VOL=harmony-target-<branch>` (tests in `real/tests.rs`).
