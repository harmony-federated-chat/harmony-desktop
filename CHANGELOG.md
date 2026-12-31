# Changelog

Changes to the desktop app. Entries before the repository split (2026-12) were moved here from the harmony monorepo; the libraries and server are in the harmony repository.

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Communities and roles come along when an account moves: "Finish a move" brings them, says what did not come and can try again. A device that waits for approval cannot start a move.

- The Windows program is built on GitHub, ready to be signed there. A code signing policy and a privacy page.
- Server administrators can block other servers: Settings, Administration, Servers lists them with their people and reports.
- Settings, Administration has tabs: People, Reports (the reports of messages and servers, with the reported messages), Communities (close, open again, delete for good) and Servers.
- "Report this server" on somebody from another server tells the administrator of your own.
- You are told when a community is closed by the server's administrator.
- Community settings have a "Servers" page: everyone, everyone except some servers, or only some servers can take part.
- "Start Harmony when I sign in to this computer" in the settings (under Appearance), on Linux and Windows. Such a start (`--minimized`) comes up minimised.
- A server that does not answer at the start is tried again until it does, and a locked key store can be tried again, without signing in anew.
- Voice channels can be dragged into another order (with "manage channels").
- The app updates itself: it looks on your server at the start and every 6 hours, shows "Update ready", and after "Update" downloads the new version, puts it in place and starts again. It takes only newer versions signed by the project, waits while you are in a call or have something unsent, and keeps the old one if the new one does not start. Settings shows the version and "Check for updates". The Flatpak says that a new version is out and opens the download page.
- A reminder while there is no key backup: "Set up" opens it, "Later" puts the reminder off for a week on this computer. The settings say it too. It replaces the one notice after a week.
- Emoji of all your communities can be used in every conversation, in messages and reactions, and readers who are not in their community see them. What cannot be sent somewhere is shown dimmed. Stickers stay in their community. Needs servers that are up to date.
- Your devices sign your name, bio, picture and banner. A profile card says when a profile was signed before and is not now, when it is not right, or when it could not be checked. If a device that is signed out changed something in yours, you are asked whether it is still your profile. Avatar and banner can be removed, and a new picture is shown as it will look before you use it.

### Changed

- A message that waits for its keys shows "Harmonizing..." for the first few seconds, and says what it waits for only if that takes longer.
- An account without a passkey is asked to add one before anything else: without one it could not sign in again.
- "Add a passkey" works also when the sign-in page of your server has forgotten you: it opens a one-time link that lets you in. The browser has 15 minutes to complete a sign-in.
- A call without video shows everybody as a round profile picture with the name below, in the middle of the view; the tiles beside video show the picture too.

### Fixed
- The Windows program starts on an ordinary PC. It asked for `libstdc++-6.dll` and `libssp-0.dll`, which only came with the build tools; the build now stops if anything but Windows itself is needed.
- A message in an open conversation counts as read only while the window has the focus, so your phone still tells of it, with who wrote and what.
- "Is this still your profile?" no longer closes by itself, and its notice no longer goes away, when an older answer comes in after the question.
- In a narrow chat beside the main one the title has room: "Open as main chat" is an icon. The buttons over a message are no longer cut off there.
- The largest file is what the server of the conversation says (50 MB where raised), not 25 MB written into the app.
- Files can be dropped into the chat under Wayland too (also in the Flatpak), and while they are held over the window the message box they will land in says "Drop to attach".
- Ctrl+V in a message box attaches a picture or files from the clipboard; text goes in as before, and a program that does not answer no longer stops the app (text of more than 1 MB is refused).
- Files waiting in a thread's message box no longer follow to the next thread that is opened.
- A watched screen share no longer flickers: the frame before stays until the next is ready to draw.
- Dragging a community or folder in the rail shows where it will land (a line between icons, or a frame for a folder) and every place can be reached, the top too: the upper and lower quarter of an icon put it before or after. The same inside an open folder, Escape cancels, and the menu has "Move to top".
- Somebody who chose Invisible is no longer seen online while the app connects or is restarted. The status chosen (Online, Idle, Do not disturb, Invisible) is remembered on the computer until signing out. The status menu shows what was chosen here; when another device makes others see something else, a line says so.

### Changed
- "Start fresh to be safe" is now "Trust only this device", below the list of sessions, and says what it does in short points; on a device that waits for approval it is "Continue without old messages".
- "Add another device" in the settings is one button, "Add a device", and then one step at a time: phone or computer, the QR code or the code, and it moves on by itself when the new device signs in. "Enter a code from my other device" on the sign-in page goes one step at a time too.
- A server address with `http://` is refused unless it is `localhost` or a name under `.localhost`, and an address without a scheme means `https` (`127.0.0.1` too); a saved sign-in on such a server is kept, and the app says why it cannot connect.
- A refusal by the server is said without codes, statuses or permission names, and a refused pin or unpin says that only moderators can do it.
- The sign-in screen always shows "Your server", empty for a newcomer and filled with the server you last signed in to (`--server` still wins); it looks that a server answers before it opens the browser and names it when it does not, and "Cancel" ends the wait.
- "Sign in with another device" is now "Show a code to approve on my other device", and "Sign in with a code from another device" is "Enter a code from my other device"; texts say "your server" and "your server's sign-in page".
- "Approve" pressed before the new device has asked tries again for up to 10 seconds instead of showing an error; "This wasn't me" and "Later" stay usable meanwhile.
- While "It matches, approve" or "Start fresh" waits for your confirmation in the browser, the app says so and offers "Cancel".
- No "Connection lost" line stays on the sign-in screen.
- An account without conversations and communities starts with "Join with an invite", "Create a community" and "Write to somebody"; "Write to somebody" also stands above the conversations and takes an address (`name@server`), several of them for a group with an optional name, and Ctrl+K offers "Write to" an address.
- The messages icon carries a dot while a message request waits, and the sender reads in the conversation that it is a request until accepted.
- You can leave a community, from the menu of its icon or its settings, and block or unblock people from their profile and the member menu; blocked people are listed under "Who can message me".
- Messages of people you block are hidden behind a line with "Show", give no unread mark, mention or typing, their calls do not ring, and a conversation with only the two of you leaves the list until you unblock.
- Being removed from the community on the screen takes you to the start page and says whether you were kicked or banned.
- "Log out" on your only device asks first when your messages would be lost (no key backup, or one this device does not use or could not update), and the settings no longer name other devices when there are none.

### Security
- A file name is shown with its real ending (no invisible or direction-changing characters). "Open" only opens kinds of file that show something; for programs, scripts and unknown kinds it shows the folder. On Windows saved files are marked as downloaded.
- Pictures with more than 40 megapixels are not decoded without a click, also your own when you choose one. A photo you open may have up to 110 megapixels; in the timeline it waits behind "Show".
- A sign-in on another device is refused at once while another app uses the same data, and a sign-in saved while an old one ends is not deleted.

### Changed
- The permissions dialog greys out the choices the server would refuse, and a refusal of the server is shown as a sentence.
- "Cancel" while the app waits for a confirmation in the browser; signing out resets the account and administration pages.
- Previews of pictures use less memory: at most 128 MB stay decoded.
- "Cancel" ends only the confirmations of the page it is on, and a session that ends by itself empties the account and administration pages.
- Saving a file never overwrites another, very long names are shortened, and runs of blanks in a name are shown as one.
- Signing in, signing out and a session that ends no longer delete the session or keys another running copy of the app uses.
- A message request names the server of the conversation when it is not the sender's.

### Fixed
- A thread message or forum post sent again after a lost answer is not posted twice, and a thread message that was not sent comes back into the input field. The same text written later is sent as a new message.
- A message that was stored although its answer was lost does not come back into the input field when its channel is no longer private.
- Waiting for the system keychain or for another running Harmony ends after a while with a message.
- Administration: after a user failed to load, a login link for the one on the screen is shown.
- "Synced with category" can be turned off again, and a request goes from the list once its conversation is open.
- During a server outage, conversations stay listed by the server that keeps them, and one that could not be loaded is tried again.

### Security

- A second Harmony on the same data says that Harmony is already running, so that two cannot overwrite each other's encryption keys, and a sign-in in it changes nothing. Enter or Escape closes it.
- Signing out deletes the keys on this computer at once, also when the server does not answer. When a session was ended elsewhere, the app says so and deletes them only after the server has said it twice, some time apart.
- The warning at a message of a device that its user did not approve also shows when it came before the message.
- A chat in which nothing can be sent says why and what can be done, and the notice about it names the chat.
- When a server lets a device into an encrypted chat that its user did not approve, nothing is sent there, and a notice says why. It goes on by itself once the device is approved or removed.
- When a device in an encrypted chat cannot be checked because its user's server does not answer, nothing is sent there, and a notice says so.
- Nobody can read a community's encrypted chats without being seen: the member list also shows people the server leaves out, and when the server says that somebody in the encrypted chats is no member, nothing is sent there and a notice says who it is.

### Fixed

- Signing in with a code from another device asks for the server's address right there; it could not be given before. The device that makes the code shows the address.
- A community emoji as status shows its picture instead of `:name:`, and "Set status" offers the emoji of all communities, each saved with its own. The picture shows also while other servers are in use and for communities you are not in, and "Set status" says when it is a picture only on another server.
- The menu button of a channel is part of its row, not a column beside it.
- Your own profile no longer lists communities in common with yourself.
- Voice channels have a menu too, by right click and with the button in the row: rename, permissions, delete.
- In a call, the small tiles under the large picture are in the middle.
- After a break in the connection, an edit no longer stays hidden because the device of the message was checked, or somebody reacted, at the same moment.
- A message you send is no longer shown twice for a moment, and sending it again after a lost answer no longer posts it twice (channels and direct messages).
- A server that does not answer no longer keeps messages and direct messages of other servers from arriving.
- An edit that could not be read at once shows up as soon as it can, without a reload. Before, the old text stayed.
- A reply in a thread of a chat in which nothing can be sent says why, instead of a technical error.
- Administration: a login link is no longer shown under the name of whoever is selected when it arrives, and no second request is taken while one waits for the confirmation in the browser. A save that finishes no longer selects the saved user again.
- Changing an e-mail address, making somebody a server administrator and making a login link (for a new device or for another user) ask for the passkey confirmation in the browser, as the server now requires. "Add or rename passkeys", also offered after signing in, opens the identity provider directly, so that it works without a passkey.
- Files posted in communities and DMs of other servers open and can be saved.
- "Retry" sends a message with its files, without picking them again.
- A lapsed sign-in is named in plain words.
- Restoring the key backup says when parts of it could not be opened.
- A community whose server does not answer stays in its place in the rail, says so, and comes back by itself. An arrangement of the rail that is out of date is no longer saved over the server's.
- After a break, only what belongs to the server that was away is listed again. No unmarked gap is left after a long absence, messages deleted meanwhile disappear, and what could not be loaded is tried again.
- Two picked files of the same name and size are no longer mixed up, and a removed file is never sent.
- Signing in again says what it costs, and keeps the texts of unsent messages for copying.

### Added
- Arrow up in an empty message field edits your own last message of that conversation (main chat, lane or thread); Escape goes back to the empty field.

- Desktop DM and group-DM calls (V1j2): a Call / Join call button in the DM header, an incoming-call card (Accept, Decline) with a ring sound (silent for muted rings) and a system notification (freedesktop notifications on Linux, withdrawn when the ring stops), and call lines ("Call, 5 minutes", "Missed call from ...") in the DM timeline.
- Desktop voice and video (V1j): voice channels in the channel list with their people and speaking rings, join by click, call panel (mute, deafen, camera, screen share with optional system sound, leave, connection state), call view with video grid, speaker view and layer choice by tile size, device choice (microphone, speakers, camera) that takes effect during the call, a preview tile of the own camera and screen, volume and mute for a received screen share's sound, moderator actions in the member menu (server mute and deafen, move, disconnect), "not verified" after repeated sender-check failures, and a Voice kind in the New channel dialog. Escape closes the device popover and the member menu. Screen-share sound no longer carries the call itself (echo cancellation against what the speakers play). DM calls and ringing wait for V1h.
- Media engine network (V1i2): STUN server-reflexive candidates, a TURN client (UDP, TCP, TLS; REST credentials from the join, a new allocation when core refreshes them), ICE-TCP to the SFU's TCP candidate, a relay-only mode (`IceOptions`), and bandwidth adaptation from str0m's TWCC estimate (VP8 and Opus bit rates, camera simulcast layers dropped under congestion and restored). `make test-turn` runs tests next to a coturn container.
- Media engine for voice and video (V1i, no UI yet): new crate `harmony-media` with a str0m PeerConnection driven by the SDK's voice client, Opus (CBR, in-band FEC), VP8 with camera simulcast (`q`, `h`, `f`), SFrame on every frame, echo cancellation, noise suppression and gain control (WebRTC AudioProcessing), cpal audio devices, and camera and screen capture through the xdg-desktop-portal and PipeWire. Backends sit behind traits for Windows and macOS. The Flatpak gets the PulseAudio socket.
- Desktop: Roles tab in the moderation screen (create, rename, colour, permissions, order, delete) and a role checklist on member profiles. SDK: `reposition_roles`.
- Desktop: the create-community dialog says which server hosts the community and that whoever runs it controls who can join (accepted risk, decision 19).
- Desktop: Settings → Security can restore message keys from the key backup with the recovery code.
- Desktop: new look from the design system, with dark and light themes (Settings → Appearance), Inter and Newsreader fonts, the app icon, the lockup on the sign-in screen and the direct-messages icon on the home tile.
- Desktop: presence is shown by shape as well as colour.
- Desktop: the member list groups members under their highest role shown separately; names take their highest coloured role's colour.

- `harmony-desktop`: iced desktop client shell on mock data behind a `Backend` trait; `make desktop`.
- Desktop: real backend over the chat SDK, browser sign-in through Pocket ID, per-profile sessions
  (`--profile`, `--server`), invite links (including other servers), `--enrol` for scripted tests.
- Desktop: colour emoji (bundled Twemoji 14, CC-BY 4.0); image previews and attachment save/open;
  reaction tooltips list who reacted; `@name` mentions with suggestions, highlighting and badges;
  the member list follows presence live, also after reconnects; leaving or removal updates the
  sidebar at once; open channels catch up after a reconnect or join. SDK: `ChatClient::list_reactors`.
- Desktop: the profile (session, keys) is encrypted with a key from the system keychain (Secret
  Service); plaintext profiles migrate automatically, with a plaintext 0600 fallback and a warning.
- Desktop: the system file dialog (XDG portal) for community icons and avatars, with a preview; a
  paperclip attach button in the composer; saving an attachment asks where to save.
- Desktop: folders in the server rail (drag or right-click to group, name and colour, open as a
  second column with summed badges), synced across devices via the provider's space list (chat
  spec §5.2 `folder` spaces). Community icons and avatars are drawn (cached, letters as fallback) and
  update live; new `profile.update` gateway event.
- Desktop: drag communities out of a folder onto the rail, or between folders.
- Administration area in the desktop app (users, signup and login links, passkeys, sessions,
  server settings; admin API `/.p2/harmony-admin/v0`, see `docs/admin-api.md`) and account
  self-service (new-device link and QR code, passkeys, profile). Community creation policy
  (`HARMONY_COMMUNITY_CREATION_LOCAL`, `_FOREIGN`, `_FOREIGN_ALLOW`) and choosing the host when
  creating a community.
- Desktop: sign in with a one-time code from another device; "Add another device" in Settings →
  Account with a warning, confirm-before-show and cancel (`DELETE /me/login-link/{token}`); the QR
  code opens Pocket ID's passkey setup on a phone.

### Fixed

- Desktop: @mention suggestions showed as a thin bar; they now float above the composer.
- Desktop: auto-moderation said "Unknown community" when the community wasn't cached.
- Desktop: the community name and the account settings buttons were squeezed.

- Desktop: message actions show reliably when moving the pointer up the timeline.
- Desktop: server rail icons are centred.
- Desktop: sending a message no longer scrolls the timeline to the top; choosing Offline sends
  `invisible`.
- Desktop: a `Ready` from another host no longer replaces the account's own communities and DMs.
