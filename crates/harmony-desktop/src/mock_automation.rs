// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Demo data of bots and device sign-ins, for `--mock`.

use std::sync::{Mutex, PoisonError};

use crate::backend::{
    BackendError, BotCreated, BotInfo, BotKeyInfo, KeyCreated, SignInCode, SignInRequest,
};

type Res<T> = Result<T, BackendError>;

/// The code the demo accepts in Settings → Approve a sign-in.
pub const DEMO_CODE: &str = "BCDF-GHJK";

pub struct MockAutomation(Mutex<Vec<BotInfo>>);

fn key(n: usize) -> BotKeyInfo {
    BotKeyInfo {
        id: format!("k{n}"),
        name: if n == 1 {
            "default".into()
        } else {
            format!("Key {n}")
        },
        hint: format!("q{n}Zx"),
    }
}

impl MockAutomation {
    pub fn new() -> Self {
        Self(Mutex::new(vec![BotInfo {
            id: "b1".into(),
            username: "standup".into(),
            fid: "standup@chat.example.org".into(),
            name: "Standup reminder".into(),
            keys: vec![key(1), key(2)],
        }]))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<BotInfo>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn bots(&self) -> Vec<BotInfo> {
        self.lock().clone()
    }

    pub fn create(&self, username: &str, name: &str) -> Res<BotCreated> {
        let mut bots = self.lock();
        if bots.iter().any(|b| b.username == username) {
            return Err(BackendError("This username is taken.".into()));
        }
        let bot = BotInfo {
            id: format!("b{}", bots.len() + 1),
            username: username.to_owned(),
            fid: format!("{username}@chat.example.org"),
            name: if name.is_empty() {
                username.to_owned()
            } else {
                name.to_owned()
            },
            keys: vec![key(1)],
        };
        bots.push(bot.clone());
        Ok(BotCreated {
            bot,
            secret: "bsat_8sK2mQ0vN4xLwT7pYdR1zHc6JbGeAf3UoIaXnV5kWtE".into(),
        })
    }

    pub fn delete(&self, id: &str) -> Res<()> {
        let mut bots = self.lock();
        let before = bots.len();
        bots.retain(|b| b.id != id);
        if bots.len() == before {
            return Err(BackendError("No such bot.".into()));
        }
        Ok(())
    }

    pub fn add_key(&self, id: &str, name: &str) -> Res<KeyCreated> {
        let mut bots = self.lock();
        let bot = bots
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or_else(|| BackendError("No such bot.".into()))?;
        let mut added = key(bot.keys.len() + 1);
        name.clone_into(&mut added.name);
        bot.keys.push(added.clone());
        Ok(KeyCreated {
            key: added,
            secret: "bsat_Pq9LmZ2xVc7TnB4wKdY1sRhJ6aGeUo0IfXiNbE8kWt3".into(),
        })
    }

    pub fn delete_key(&self, id: &str, key: &str) -> Res<()> {
        let mut bots = self.lock();
        let bot = bots
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or_else(|| BackendError("No such bot.".into()))?;
        let before = bot.keys.len();
        bot.keys.retain(|k| k.id != key);
        if bot.keys.len() == before {
            return Err(BackendError("No such key.".into()));
        }
        Ok(())
    }

    pub fn preview(code: &str) -> Res<SignInRequest> {
        if code == DEMO_CODE {
            Ok(SignInRequest {
                device: "Living room TV".into(),
                expires_in: 540,
            })
        } else {
            Err(BackendError("No sign-in is waiting for this code.".into()))
        }
    }

    pub fn device_code() -> SignInCode {
        SignInCode {
            code: DEMO_CODE.into(),
            url: format!("https://chat.example.org/device?user_code={DEMO_CODE}"),
            expires_in: 600,
        }
    }
}
