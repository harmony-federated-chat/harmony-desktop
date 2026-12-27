// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Bots and device sign-ins of the real backend: the SDK's [`AccountClient`], [`DeviceLogin`]
//! and [`DeviceApprover`] mapped to the UI's types.

use std::sync::atomic::Ordering;
use std::time::Duration;

use harmony_client::login::{
    Bot, BotKey, DeviceApprover, DeviceLogin, DevicePoll, Hsat, LoginError,
};

use super::account::bad;
use super::{Fut, RealBackend, check_address, fail, lock, normalize_server};
use crate::backend::{
    BackendError, BotCreated, BotInfo, BotKeyInfo, KeyCreated, SignInCode, SignInRequest, User,
};

/// How long a new device waits for an approval; the server's codes last 10 minutes.
const APPROVAL_WAIT: Duration = Duration::from_mins(11);

fn key(k: BotKey) -> BotKeyInfo {
    BotKeyInfo {
        id: k.id,
        name: k.name,
        hint: k.hint,
    }
}

fn bot(b: Bot) -> BotInfo {
    BotInfo {
        id: b.id,
        username: b.username,
        fid: b.fid,
        name: b.name,
        keys: b.keys.into_iter().map(key).collect(),
    }
}

fn approver(backend: &RealBackend) -> crate::backend::Result<DeviceApprover> {
    let live = backend.live()?;
    DeviceApprover::new(
        live.http.clone(),
        &live.saved.server,
        Hsat::new(live.saved.hsat.clone()),
    )
    .map_err(bad)
}

/// The sign-in screen's wait for an approval: the started flow and which attempt it is, so that
/// a cancelled or restarted attempt stops polling.
pub struct DeviceAttempt {
    pub server: String,
    pub login: Option<DeviceLogin>,
}

impl RealBackend {
    pub(super) fn bots_impl(&self) -> Fut<'_, Vec<BotInfo>> {
        Box::pin(async move {
            Ok(self
                .account()?
                .bots()
                .await
                .map_err(bad)?
                .into_iter()
                .map(bot)
                .collect())
        })
    }

    pub(super) fn create_bot_impl(&self, username: String, name: String) -> Fut<'_, BotCreated> {
        Box::pin(async move {
            let name = if name.is_empty() {
                username.clone()
            } else {
                name
            };
            let created = self
                .account()?
                .create_bot(
                    &self.cancellable_step_up(crate::backend::Page::Automation),
                    &username,
                    &name,
                )
                .await
                .map_err(bad)?;
            Ok(BotCreated {
                bot: bot(created.bot),
                secret: created.secret,
            })
        })
    }

    pub(super) fn delete_bot_impl(&self, id: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.account()?
                .delete_bot(
                    &self.cancellable_step_up(crate::backend::Page::Automation),
                    &id,
                )
                .await
                .map_err(bad)
        })
    }

    pub(super) fn add_bot_key_impl(&self, id: String, name: String) -> Fut<'_, KeyCreated> {
        Box::pin(async move {
            let created = self
                .account()?
                .add_bot_key(
                    &self.cancellable_step_up(crate::backend::Page::Automation),
                    &id,
                    &name,
                )
                .await
                .map_err(bad)?;
            Ok(KeyCreated {
                key: key(created.key),
                secret: created.secret,
            })
        })
    }

    pub(super) fn delete_bot_key_impl(&self, id: String, key: String) -> Fut<'_, ()> {
        Box::pin(async move {
            self.account()?
                .delete_bot_key(
                    &self.cancellable_step_up(crate::backend::Page::Automation),
                    &id,
                    &key,
                )
                .await
                .map_err(bad)
        })
    }

    pub(super) fn preview_sign_in_impl(&self, code: String) -> Fut<'_, SignInRequest> {
        Box::pin(async move {
            let preview = approver(self)?.preview(&code).await.map_err(bad)?;
            Ok(SignInRequest {
                device: preview
                    .client_hint
                    .unwrap_or_else(|| "An unnamed device".to_owned()),
                expires_in: preview.expires_in,
            })
        })
    }

    pub(super) fn approve_sign_in_impl(&self, code: String) -> Fut<'_, ()> {
        Box::pin(async move {
            approver(self)?
                .approve(
                    &self.cancellable_step_up(crate::backend::Page::Automation),
                    &code,
                )
                .await
                .map_err(bad)
        })
    }

    pub(super) fn deny_sign_in_impl(&self, code: String) -> Fut<'_, ()> {
        Box::pin(async move { approver(self)?.deny(&code).await.map_err(bad) })
    }

    pub(super) fn start_device_sign_in_impl(&self, server: Option<String>) -> Fut<'_, SignInCode> {
        Box::pin(async move {
            let server = server
                .filter(|s| !s.trim().is_empty())
                .map_or_else(|| self.server_or_default(), |s| normalize_server(&s));
            check_address(&server)?;
            // Refused before a code is shown, not after the other device approved it.
            self.before_replacing().await?;
            self.end_previous();
            drop(self.claim_keys()?);
            let http = harmony_client::tls::http_client().map_err(BackendError)?;
            let login = DeviceLogin::start(&http, &server, Some("Harmony desktop"))
                .await
                .map_err(bad)?;
            let code = SignInCode {
                code: login.codes.user_code.clone(),
                url: login.codes.verification_uri_complete.clone(),
                expires_in: login.codes.expires_in,
            };
            self.device_epoch.fetch_add(1, Ordering::SeqCst);
            *lock(&self.device) = Some(DeviceAttempt {
                server,
                login: Some(login),
            });
            Ok(code)
        })
    }

    pub(super) fn finish_device_sign_in_impl(&self) -> Fut<'_, User> {
        Box::pin(async move {
            let epoch = self.device_epoch.load(Ordering::SeqCst);
            let (server, mut login) = {
                let mut slot = lock(&self.device);
                let Some(attempt) = slot.as_mut() else {
                    return fail("There is no sign-in waiting.");
                };
                let Some(login) = attempt.login.take() else {
                    return fail("There is no sign-in waiting.");
                };
                (attempt.server.clone(), login)
            };
            let attempt = self.new_sign_in();
            let deadline = tokio::time::Instant::now() + APPROVAL_WAIT;
            let outcome = loop {
                tokio::time::sleep(login.interval()).await;
                if self.device_epoch.load(Ordering::SeqCst) != epoch {
                    return fail("The sign-in was cancelled.");
                }
                if tokio::time::Instant::now() >= deadline {
                    return fail("Nobody approved the sign-in in time. Try again.");
                }
                match login.poll().await {
                    Ok(DevicePoll::Pending) => {}
                    Ok(DevicePoll::Approved(outcome)) => break outcome,
                    Err(LoginError::Timeout) => {
                        return fail("The code expired. Try again for a new one.");
                    }
                    Err(LoginError::Denied(_)) => return fail("The sign-in was refused."),
                    Err(e) => return Err(bad(e)),
                }
            };
            lock(&self.device).take();
            let Some(fid) = outcome.session.fid.clone() else {
                return fail("This server does not tell clients the account name; it is too old.");
            };
            self.finish_login(&server, &outcome.hsat, &fid, &attempt)
                .await
        })
    }

    pub(super) fn cancel_device_sign_in_impl(&self) {
        self.device_epoch.fetch_add(1, Ordering::SeqCst);
        lock(&self.device).take();
    }
}
