<!--
SPDX-FileCopyrightText: 2026 Harmony contributors
SPDX-License-Identifier: Apache-2.0 OR MIT
-->

# Running the desktop app

This is step 3 of the harmony repository's `docs/testing-guide.md` (start a server there first, steps 1 and 2). Run `make desktop` in this repository, with the harmony repository checked out next to it.


```sh
make desktop                      # builds dist/harmony-desktop in the dev container
dist/harmony-desktop --profile alice
```

Start a second instance for the second user at the same time:
`dist/harmony-desktop --profile bob`. A profile keeps its own session under
`~/.local/share/harmony-desktop/<profile>/` (files readable by you only).

The sign-in screen shows the server address. The default is `http://localhost:8080`; change it
there, or start with `--server URL` or `HARMONY_SERVER=URL`. Press **Sign in**, your browser
opens Pocket ID, you use your passkey, and the app continues by itself. If no browser opens,
the address is printed in the terminal.
