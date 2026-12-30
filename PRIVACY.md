<!--
SPDX-FileCopyrightText: 2026 Harmony contributors
SPDX-License-Identifier: Apache-2.0 OR MIT
-->

# Privacy

What the Harmony desktop app sends, and where. The people behind Harmony get nothing from it: there is no analytics, no
advertising and no crash reporting.

- **Your server:** the app talks to the server you sign in to. It gets your account and profile, who you write to and when,
  and your messages and files, which are end-to-end encrypted. Who runs that server decides how it handles this.
- **Other servers:** when you take part in a community or a conversation with people from another server, that server gets
  what it needs for it: your address, your profile and the encrypted messages.
- **Calls:** media goes straight to the other people or through the server. In a direct call the other person can see your
  IP address.
- **Updates:** the app asks your server for a newer version at the start and every six hours.
- **On your computer:** your keys, settings and message history are in your user folder
  (`%APPDATA%\harmony-desktop` on Windows, `~/.local/share/harmony-desktop` on Linux). The key that protects them is in the
  system's own password store. A crash writes a short note there, which is not sent anywhere.
