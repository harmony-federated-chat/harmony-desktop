// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! `update.json`: what an update is, and whether to believe it. Nothing here touches a file or
//! the network. The signing tool (`examples/sign_update.rs`) includes this file, so that both
//! sides agree on every byte.

use serde::{Deserialize, Serialize};

/// The public keys whose signature is believed, as 64 hex digits. The private halves stay with
/// whoever releases; a second one lets the key be changed. Empty: the app never asks.
pub const PUBLIC_KEYS: &[&str] =
    &["565c5af53082c825aaebf5538a2ff5a310ed7e131b205425bdd7488aea048155"];

/// What is signed: these bytes, then the manifest's own.
const PREFIX: &[u8] = b"harmony-desktop-update-v1\n";
/// The most bytes of a manifest.
pub const MANIFEST_MAX: usize = 16 * 1024;
/// The length of `update.json.sig`: the signature's bytes, nothing else.
pub const SIGNATURE_LEN: usize = 64;
/// The largest program that is taken.
pub const FILE_MAX: u64 = 512 * 1024 * 1024;
const FILES_MAX: usize = 16;

pub const APPIMAGE: &str = "appimage";
pub const WINDOWS: &str = "windows";
pub const LINUX: &str = "linux";
pub const FLATPAK: &str = "flatpak";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// When the programs were built (UTC, seconds): a higher number is a newer build.
    pub build_time: u64,
    /// The version in words, for people.
    pub version: String,
    pub files: Vec<FileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    /// [`APPIMAGE`] and so on. A kind this build does not know is for somebody else.
    pub kind: String,
    /// The name under `/download/files/`.
    pub name: String,
    pub size: u64,
    /// 64 lower case hex digits.
    pub sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    TooLarge,
    /// No built-in key signed these bytes.
    Signature,
    /// Signed, but not a manifest this build takes.
    Format,
}

/// The bytes a signature of `manifest` covers.
pub fn signed_bytes(manifest: &[u8]) -> Vec<u8> {
    [PREFIX, manifest].concat()
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

pub fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let text = text.as_bytes();
    if text.len() != 2 * N {
        return None;
    }
    let mut out = [0; N];
    for (o, pair) in out.iter_mut().zip(text.as_chunks::<2>().0) {
        *o = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(out)
}

/// The keys of a list like [`PUBLIC_KEYS`]; an entry that is none is left out.
pub fn keys(list: &[&str]) -> Vec<[u8; 32]> {
    list.iter().filter_map(|k| unhex(k)).collect()
}

/// The manifest in `bytes`, if one of `keys` signed exactly these bytes. Nothing of them is read
/// before the signature holds.
pub fn open(bytes: &[u8], signature: &[u8], keys: &[[u8; 32]]) -> Result<Manifest, Refused> {
    if bytes.len() > MANIFEST_MAX {
        return Err(Refused::TooLarge);
    }
    let signed = signed_bytes(bytes);
    let good = signature.len() == SIGNATURE_LEN
        && keys
            .iter()
            .any(|key| harmony_core::keys::verify_ed25519_only(key, &signed, signature).is_ok());
    if !good {
        return Err(Refused::Signature);
    }
    let manifest: Manifest = serde_json::from_slice(bytes).map_err(|_| Refused::Format)?;
    if manifest.is_sound() {
        Ok(manifest)
    } else {
        Err(Refused::Format)
    }
}

/// A file name the server can list and every system can hold.
pub fn is_file_name(name: &str) -> bool {
    name.len() <= 128
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

impl Manifest {
    /// Every field is within its limits.
    pub fn is_sound(&self) -> bool {
        let version = !self.version.is_empty()
            && self.version.chars().count() <= 64
            && !self.version.chars().any(char::is_control);
        let files = !self.files.is_empty()
            && self.files.len() <= FILES_MAX
            && self.files.iter().enumerate().all(|(i, f)| {
                f.kind.len() <= 32
                    && is_file_name(&f.name)
                    && (1..=FILE_MAX).contains(&f.size)
                    && unhex::<32>(&f.sha256).is_some()
                    && self.files[..i].iter().all(|other| other.kind != f.kind)
            });
        self.build_time > 0 && version && files
    }

    /// Only a newer build is taken, so an old one cannot be pushed on anybody.
    pub fn newer_than(&self, build_time: u64) -> bool {
        self.build_time > build_time
    }

    pub fn file(&self, kind: &str) -> Option<&FileEntry> {
        self.files.iter().find(|f| f.kind == kind)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use harmony_core::keys::Ed25519Key;

    use super::*;

    /// A key of the tests only.
    pub fn test_key(seed: u8) -> Ed25519Key {
        Ed25519Key::from_seed([seed; 32])
    }

    pub fn sample() -> Manifest {
        Manifest {
            build_time: 2000,
            version: "1.2.3".to_owned(),
            files: vec![FileEntry {
                kind: LINUX.to_owned(),
                name: "harmony-desktop.bin".to_owned(),
                size: 3,
                sha256: "0".repeat(64),
            }],
        }
    }

    fn signed(manifest: &Manifest) -> (Vec<u8>, Vec<u8>) {
        let bytes = serde_json::to_vec(manifest).unwrap();
        let signature = test_key(1).sign(&signed_bytes(&bytes)).to_vec();
        (bytes, signature)
    }

    fn ours() -> Vec<[u8; 32]> {
        vec![test_key(1).public_bytes()]
    }

    #[test]
    fn a_signed_manifest_opens() {
        let (bytes, signature) = signed(&sample());
        assert_eq!(open(&bytes, &signature, &ours()), Ok(sample()));
        // The second of two keys counts too.
        let both = [test_key(2).public_bytes(), test_key(1).public_bytes()];
        assert_eq!(open(&bytes, &signature, &both), Ok(sample()));
    }

    #[test]
    fn a_wrong_signature_a_change_or_another_key_is_refused() {
        let (bytes, mut signature) = signed(&sample());
        let other = [test_key(2).public_bytes()];
        assert_eq!(open(&bytes, &signature, &other), Err(Refused::Signature));
        assert_eq!(open(&bytes, &signature, &[]), Err(Refused::Signature));
        let mut changed = bytes.clone();
        changed.push(b' ');
        assert_eq!(open(&changed, &signature, &ours()), Err(Refused::Signature));
        assert_eq!(
            open(&bytes, &signature[..63], &ours()),
            Err(Refused::Signature)
        );
        signature[0] ^= 1;
        assert_eq!(open(&bytes, &signature, &ours()), Err(Refused::Signature));
        // Without the prefix it is a signature of something else.
        let bare = test_key(1).sign(&bytes);
        assert_eq!(open(&bytes, &bare, &ours()), Err(Refused::Signature));
    }

    #[test]
    fn a_signed_manifest_is_still_held_to_its_limits() {
        let check = |change: &dyn Fn(&mut Manifest)| {
            let mut m = sample();
            change(&mut m);
            let (bytes, signature) = signed(&m);
            open(&bytes, &signature, &ours())
        };
        let refused = Err(Refused::Format);
        assert_eq!(check(&|m| m.build_time = 0), refused);
        assert_eq!(check(&|m| m.version = "a\nb".to_owned()), refused);
        assert_eq!(check(&|m| m.version = "1".repeat(65)), refused);
        assert_eq!(check(&|m| m.files.clear()), refused);
        for name in ["", "../x", "a/b", "a\\b", ".hidden", "a b", "a?b"] {
            assert_eq!(check(&|m| m.files[0].name = name.to_owned()), refused);
        }
        assert_eq!(check(&|m| m.files[0].size = 0), refused);
        assert_eq!(check(&|m| m.files[0].size = FILE_MAX + 1), refused);
        assert_eq!(check(&|m| m.files[0].sha256 = "AB".repeat(32)), refused);
        assert_eq!(check(&|m| m.files.push(m.files[0].clone())), refused);
        // A kind of a later version is not for us, and no reason to refuse.
        assert!(
            check(&|m| {
                let mut mac = m.files[0].clone();
                mac.kind = "macos".to_owned();
                m.files.push(mac);
            })
            .is_ok()
        );
    }

    #[test]
    fn unknown_fields_and_huge_files_are_refused() {
        let text = br#"{"build_time":1,"version":"1","files":[],"url":"https://x"}"#;
        let signature = test_key(1).sign(&signed_bytes(text));
        assert_eq!(open(text, &signature, &ours()), Err(Refused::Format));
        let big = vec![b' '; MANIFEST_MAX + 1];
        let signature = test_key(1).sign(&signed_bytes(&big));
        assert_eq!(open(&big, &signature, &ours()), Err(Refused::TooLarge));
    }

    #[test]
    fn only_a_newer_build_counts() {
        assert!(sample().newer_than(1999));
        assert!(!sample().newer_than(2000));
        assert!(!sample().newer_than(2001));
    }

    #[test]
    fn the_built_in_keys_are_keys() {
        assert_eq!(keys(PUBLIC_KEYS).len(), PUBLIC_KEYS.len());
        assert_eq!(keys(&[&hex(&[7; 32])]), [[7; 32]]);
        assert_eq!(keys(&["short", &"G".repeat(64)]), [] as [[u8; 32]; 0]);
    }
}
