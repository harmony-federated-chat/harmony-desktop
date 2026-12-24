// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The OS keychain as a [`KeyVault`]: the Secret Service on Linux (`KWallet` and GNOME Keyring
//! both provide it), the Keychain on macOS and the Credential Manager on Windows, all through
//! the `keyring` crate. The key that encrypts a profile
//! (chat spec §4.6.2) is the only thing stored there.

use std::path::Path;
use std::sync::Arc;

use harmony_client::seal::{KeyVault, SealError, SealKey};

use super::profile::{Profile, Protection};

const SERVICE: &str = "harmony-desktop";

/// The Secret Service of the user's session.
#[derive(Debug, Default, Clone, Copy)]
pub struct SecretServiceVault;

/// Runs `f` on its own thread: the keychain library blocks on D-Bus replies, which must not
/// happen on an async worker.
/// How long the keychain is given: it may be waiting for its password.
const KEYCHAIN_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, keyring::Error> + Send + 'static,
) -> Result<T, SealError> {
    within(KEYCHAIN_WAIT, f)
}

/// `f` on a thread of its own, which is left behind after `limit`.
fn within<T: Send + 'static>(
    limit: std::time::Duration,
    f: impl FnOnce() -> Result<T, keyring::Error> + Send + 'static,
) -> Result<T, SealError> {
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(f()));
    answer
        .recv_timeout(limit)
        .map_err(|e| match e {
            std::sync::mpsc::RecvTimeoutError::Timeout => SealError(
                "the system keychain did not answer (is it waiting to be unlocked?)".into(),
            ),
            std::sync::mpsc::RecvTimeoutError::Disconnected => {
                SealError("the keychain library crashed".into())
            }
        })?
        .map_err(|e| SealError(format!("the system keychain is not available: {e}")))
}

impl KeyVault for SecretServiceVault {
    fn get(&self, account: &str) -> Result<Option<SealKey>, SealError> {
        let account = account.to_owned();
        let found =
            blocking(
                move || match keyring::Entry::new(SERVICE, &account)?.get_password() {
                    Ok(text) => Ok(Some(text)),
                    Err(keyring::Error::NoEntry) => Ok(None),
                    Err(e) => Err(e),
                },
            )?;
        found.map(|text| SealKey::from_text(&text)).transpose()
    }

    fn set(&self, account: &str, key: &SealKey) -> Result<(), SealError> {
        let (account, text) = (account.to_owned(), key.to_text());
        blocking(move || keyring::Entry::new(SERVICE, &account)?.set_password(&text))
    }

    fn delete(&self, account: &str) -> Result<(), SealError> {
        let account = account.to_owned();
        blocking(
            move || match keyring::Entry::new(SERVICE, &account)?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(e),
            },
        )
    }
}

/// Whether the user switched the keychain off (`HARMONY_KEYCHAIN=off`), for machines that have
/// none (servers, containers, CI).
fn keychain_disabled() -> bool {
    std::env::var("HARMONY_KEYCHAIN").is_ok_and(|v| matches!(v.trim(), "off" | "0" | "no"))
}

/// The profile `name` below `root`, encrypted with a key from the system keychain.
///
/// If there is no keychain (no Secret Service on the session bus, locked and refusing, or
/// `HARMONY_KEYCHAIN=off`), the profile falls back to plaintext files readable by the owner
/// only, and a warning says so on stderr. A passphrase prompt would not suit the unattended
/// uses (scripts, `--enrol`, containers), and refusing to start would lock out machines
/// without a keychain; the warning keeps the weaker protection from going unnoticed.
pub fn open_profile(root: &Path, name: &str) -> Profile {
    open_profile_with(
        root,
        name,
        (!keychain_disabled()).then(|| Arc::new(SecretServiceVault) as Arc<dyn KeyVault>),
    )
}

/// [`open_profile`] with the vault chosen by the caller (`None`: no keychain wanted).
pub fn open_profile_with(root: &Path, name: &str, vault: Option<Arc<dyn KeyVault>>) -> Profile {
    let Some(vault) = vault else {
        eprintln!(
            "harmony-desktop: warning: the system keychain is switched off; the session and \
             keys of this profile are stored unencrypted (files readable by you only)"
        );
        return Profile::new(root, name);
    };
    let (profile, protection) = Profile::protected(root, name, vault);
    if let Protection::Unprotected(why) = protection {
        eprintln!(
            "harmony-desktop: warning: {why}. The session and keys of this profile are stored \
             unencrypted (files readable by you only). Start a Secret Service (KWallet or \
             GNOME Keyring) to have them encrypted; they are migrated automatically."
        );
    }
    profile
}

#[cfg(test)]
mod tests {
    use harmony_client::seal::MemoryVault;

    use super::*;

    #[test]
    fn a_keychain_that_does_not_answer_is_given_up() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let started = std::time::Instant::now();
        let got = within(std::time::Duration::from_millis(100), move || {
            let _ = held.recv_timeout(std::time::Duration::from_secs(5));
            Ok(())
        });
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(got.unwrap_err().0.contains("did not answer"));
        drop(release);
    }

    #[test]
    fn a_fake_keychain_encrypts_the_profile() {
        let root = tempfile::tempdir().unwrap();
        let profile = open_profile_with(root.path(), "alice", Some(Arc::new(MemoryVault::new())));
        assert!(profile.seal_key().is_some());
    }

    #[test]
    fn no_keychain_falls_back_to_plaintext() {
        let root = tempfile::tempdir().unwrap();
        assert!(
            open_profile_with(root.path(), "alice", None)
                .seal_key()
                .is_none()
        );
    }

    #[test]
    fn a_session_bus_that_is_not_there_is_an_error_not_a_crash() {
        // Only meaningful where no Secret Service exists (the build container); on a desktop
        // the lookup would answer, and the test has nothing to prove.
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
            return;
        }
        let err = SecretServiceVault.get("harmony-test-no-bus").unwrap_err();
        assert!(err.0.contains("keychain"), "{err}");
    }
}
