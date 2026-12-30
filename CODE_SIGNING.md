<!--
SPDX-FileCopyrightText: 2026 Harmony contributors
SPDX-License-Identifier: Apache-2.0 OR MIT
-->

# Code signing policy

> The Windows program is **not signed yet**. This page describes how it will be once SignPath Foundation has
> accepted the project. Until then Windows may warn about it or refuse to run it.

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by
[SignPath Foundation](https://signpath.org).

- **What is signed:** `harmony-desktop.exe`, built on GitHub's own machines from this repository by
  [`windows.yml`](.github/workflows/windows.yml). It contains only open source code.
- **Authors and reviewers:** [henrikx](https://github.com/henrikx). Changes from anybody else are reviewed before they
  are merged.
- **Approvers:** [henrikx](https://github.com/henrikx). Every release is approved by hand before it is signed.
- **Accounts:** everybody on the team uses multi-factor authentication for GitHub and SignPath.
- **Privacy:** see [PRIVACY.md](PRIVACY.md).

Found a signed file that you think is not ours, or is harmful? Use "Report a vulnerability" on this repository's
Security tab.
