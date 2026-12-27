// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Signs the programs of a release, so that installed apps take them as an update.
//!
//! ```text
//! sign_update keygen <key file>
//! sign_update sign <key file> <build time> <version> <files...>
//! ```
//!
//! `keygen` writes a new private key (readable by its owner only) and prints the public one,
//! which belongs in `PUBLIC_KEYS` of `src/update/manifest.rs`. `sign` writes `update.json` and
//! `update.json.sig` beside the first file. Beside each file lies `<name>.build-time`, which
//! the Makefile writes; all must say the build time given, or an app could take an update
//! again and again. Run it with `make update-key` and `make sign-update`.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use harmony_core::keys::Ed25519Key;
use sha2::{Digest as _, Sha256};

#[allow(dead_code)]
#[path = "../src/update/manifest.rs"]
mod manifest;

use manifest::{FileEntry, Manifest};

fn keygen(path: &Path) -> Result<String, String> {
    let seed: [u8; 32] = rand::random();
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    writeln!(file, "{}", manifest::hex(&seed)).map_err(|e| e.to_string())?;
    Ok(manifest::hex(&Ed25519Key::from_seed(seed).public_bytes()))
}

fn read_key(path: &Path) -> Result<Ed25519Key, String> {
    let told = |e: std::io::Error| format!("{}: {e}", path.display());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if fs::metadata(path).map_err(told)?.permissions().mode() & 0o077 != 0 {
            return Err(format!(
                "{}: others can read it; run chmod 600 on it",
                path.display()
            ));
        }
    }
    let text = fs::read_to_string(path).map_err(told)?;
    manifest::unhex(text.trim())
        .map(Ed25519Key::from_seed)
        .ok_or_else(|| format!("{}: not a key", path.display()))
}

/// Which install takes a file of this name.
fn kind(name: &str) -> Result<&'static str, String> {
    Ok(match name.rsplit_once('.').map(|(_, ending)| ending) {
        Some("AppImage") => manifest::APPIMAGE,
        Some("exe") => manifest::WINDOWS,
        Some("flatpak") => manifest::FLATPAK,
        // The plain Linux program: only under this ending, which the server must list first.
        Some("bin") => manifest::LINUX,
        _ => return Err(format!("{name}: no install takes such a file")),
    })
}

fn entry(path: &Path, build_time: u64) -> Result<FileEntry, String> {
    let told = |e: std::io::Error| format!("{}: {e}", path.display());
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| manifest::is_file_name(n))
        .ok_or_else(|| format!("{}: not a name the server takes", path.display()))?;
    let mut stamp = path.as_os_str().to_owned();
    stamp.push(".build-time");
    let stamp = fs::read_to_string(PathBuf::from(stamp))
        .map_err(|e| format!("{name}.build-time: {e} (was it built by the Makefile?)"))?;
    if stamp.trim().parse() != Ok(build_time) {
        return Err(format!(
            "{name} was built at {}, not at {build_time}",
            stamp.trim()
        ));
    }
    let content = fs::read(path).map_err(told)?;
    Ok(FileEntry {
        kind: kind(name)?.to_owned(),
        name: name.to_owned(),
        size: content.len() as u64,
        sha256: manifest::hex(&Sha256::digest(&content)),
    })
}

fn sign(
    key: &Path,
    build_time: u64,
    version: &str,
    files: &[PathBuf],
    trusted: &[[u8; 32]],
) -> Result<PathBuf, String> {
    let key = read_key(key)?;
    if !trusted.contains(&key.public_bytes()) {
        return Err(
            "this key's public half is not in PUBLIC_KEYS: no app would take the update".to_owned(),
        );
    }
    let manifest = Manifest {
        build_time,
        version: version.to_owned(),
        files: files
            .iter()
            .map(|f| entry(f, build_time))
            .collect::<Result<_, _>>()?,
    };
    if !manifest.is_sound() {
        return Err("no files, two for the same system, or too large a value".to_owned());
    }
    let text = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    let signature = key.sign(&manifest::signed_bytes(&text));
    // What the apps will do with it.
    let public = [key.public_bytes()];
    manifest::open(&text, &signature, &public).map_err(|e| format!("{e:?}"))?;
    let out = files[0].with_file_name("update.json");
    fs::write(&out, &text).map_err(|e| e.to_string())?;
    fs::write(out.with_extension("json.sig"), signature).map_err(|e| e.to_string())?;
    Ok(out)
}

fn run(args: &[String]) -> Result<String, String> {
    match args {
        [command, key] if command == "keygen" => keygen(Path::new(key)),
        [command, key, time, version, files @ ..] if command == "sign" && !files.is_empty() => {
            let time = time.parse().map_err(|_| format!("{time}: not a time"))?;
            let files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            let trusted = manifest::keys(manifest::PUBLIC_KEYS);
            sign(Path::new(key), time, version, &files, &trusted)
                .map(|out| format!("wrote {} and its .sig", out.display()))
        }
        _ => Err("usage: sign_update keygen <key file>\n       \
                  sign_update sign <key file> <build time> <version> <files...>"
            .to_owned()),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(said) => println!("{said}"),
        Err(e) => {
            eprintln!("sign_update: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod signing {
    use super::*;

    #[test]
    fn a_key_is_private_and_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        let public = keygen(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&public));
        assert_eq!(
            read_key(&path).unwrap().public_bytes(),
            manifest::unhex(&public).unwrap()
        );
        assert!(keygen(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |m| fs::Permissions::from_mode(m);
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            fs::set_permissions(&path, mode(0o644)).unwrap();
            assert!(read_key(&path).is_err());
        }
    }

    #[test]
    fn what_is_signed_opens_with_the_public_key() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("key");
        let public = manifest::unhex(&keygen(&key).unwrap()).unwrap();
        let file = dir.path().join("h.exe");
        fs::write(&file, "program").unwrap();
        let files = [file.clone()];
        assert!(
            sign(&key, 7, "1", &files, &[public])
                .unwrap_err()
                .contains("build-time")
        );
        fs::write(dir.path().join("h.exe.build-time"), "6\n").unwrap();
        assert!(
            sign(&key, 7, "1", &files, &[public])
                .unwrap_err()
                .contains("built at 6")
        );
        fs::write(dir.path().join("h.exe.build-time"), "7\n").unwrap();
        let out = sign(&key, 7, "1", &files, &[public]).unwrap();
        let text = fs::read(&out).unwrap();
        let signature = fs::read(dir.path().join("update.json.sig")).unwrap();
        let read = manifest::open(&text, &signature, &[public]).unwrap();
        assert_eq!(read.build_time, 7);
        assert_eq!(read.files[0].kind, manifest::WINDOWS);
        assert_eq!(read.files[0].size, 7);
    }

    #[test]
    fn a_key_the_apps_do_not_know_signs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("key");
        keygen(&key).unwrap();
        let file = dir.path().join("h.exe");
        fs::write(&file, "program").unwrap();
        fs::write(dir.path().join("h.exe.build-time"), "7\n").unwrap();
        for trusted in [&[][..], &[[1; 32]][..]] {
            let refused = sign(&key, 7, "1", std::slice::from_ref(&file), trusted);
            assert!(refused.unwrap_err().contains("PUBLIC_KEYS"));
        }
        assert!(!dir.path().join("update.json").exists());
    }
}
