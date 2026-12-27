// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Gets the manifest and the new program from `/download` of the user's own server: over https,
//! from that server only, and never more than the signed size.

use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::{Client, Response, StatusCode, Url, redirect};

use super::install;
use super::manifest::{self, FileEntry, Manifest};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    /// The server could not be asked, or the answer broke off.
    Unreachable,
    /// The server offers no updates.
    Nothing,
    /// Not signed by a built-in key, or not a manifest.
    NotBelieved,
    /// What arrived is not the signed file.
    NotTheFile,
    NoSpace,
    NotWritable,
    Disk,
}

impl From<io::Error> for FetchError {
    fn from(e: io::Error) -> Self {
        use io::ErrorKind as K;
        match e.kind() {
            K::PermissionDenied | K::ReadOnlyFilesystem => Self::NotWritable,
            K::StorageFull | K::QuotaExceeded | K::FileTooLarge => Self::NoSpace,
            _ => Self::Disk,
        }
    }
}

/// The server's address: https, or plain http to this computer only.
fn base(server: &str) -> Result<Url, FetchError> {
    let url = Url::parse(server).map_err(|_| FetchError::Unreachable)?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        || url.host_str().is_some_and(|h| h.ends_with(".localhost"));
    match url.scheme() {
        "https" => Ok(url),
        "http" if local => Ok(url),
        _ => Err(FetchError::Unreachable),
    }
}

/// A redirect stays on the same scheme, host and port.
fn client() -> Result<Client, FetchError> {
    harmony_client::tls::install_crypto_provider();
    let same_place = redirect::Policy::custom(|attempt| {
        let from = &attempt.previous()[0];
        if attempt.previous().len() > 3 || attempt.url().origin() != from.origin() {
            attempt.error("redirected elsewhere")
        } else {
            attempt.follow()
        }
    });
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(60))
        .redirect(same_place);
    if let Some(file) = std::env::var_os(harmony_client::tls::EXTRA_CA_ENV)
        && !file.is_empty()
    {
        let pem = std::fs::read(file)?;
        for cert in reqwest::Certificate::from_pem_bundle(&pem).map_err(|_| FetchError::Disk)? {
            builder = builder.add_root_certificate(cert);
        }
    }
    builder.build().map_err(|_| FetchError::Disk)
}

async fn ask(client: &Client, server: &Url, path: &str) -> Result<Response, FetchError> {
    let url = server.join(path).map_err(|_| FetchError::Unreachable)?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|_| FetchError::Unreachable)?;
    match response.status() {
        StatusCode::OK => Ok(response),
        StatusCode::NOT_FOUND => Err(FetchError::Nothing),
        _ => Err(FetchError::Unreachable),
    }
}

async fn small(mut response: Response, most: usize) -> Result<Vec<u8>, FetchError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| FetchError::Unreachable)?
    {
        if body.len() + chunk.len() > most {
            return Err(FetchError::NotBelieved);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The manifest `server` offers, if one of `keys` signed it.
pub async fn manifest(server: &str, keys: &[[u8; 32]]) -> Result<Manifest, FetchError> {
    manifest_within(server, keys, ASK_WAIT).await
}

/// How long the two small requests may take together.
const ASK_WAIT: Duration = Duration::from_secs(30);

async fn manifest_within(
    server: &str,
    keys: &[[u8; 32]],
    wait: Duration,
) -> Result<Manifest, FetchError> {
    let asked = tokio::time::timeout(wait, signed_manifest(server, keys));
    asked.await.unwrap_or(Err(FetchError::Unreachable))
}

async fn signed_manifest(server: &str, keys: &[[u8; 32]]) -> Result<Manifest, FetchError> {
    let (client, server) = (client()?, base(server)?);
    let text = ask(&client, &server, "/download/update.json").await?;
    let text = small(text, manifest::MANIFEST_MAX).await?;
    let signature = ask(&client, &server, "/download/update.json.sig").await?;
    let signature = small(signature, manifest::SIGNATURE_LEN).await?;
    manifest::open(&text, &signature, keys).map_err(|_| FetchError::NotBelieved)
}

/// A download that is removed again unless it is kept: a failure and a cancel drop it.
struct Partial(PathBuf, bool);

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.1 {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// A new file that only its owner can read.
fn create(path: &Path) -> io::Result<File> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Takes the room for the whole file, so that a full disk is known before the download.
fn reserve(file: &File, size: u64) -> Result<(), FetchError> {
    #[cfg(target_os = "linux")]
    {
        use rustix::io::Errno;
        // Some file systems cannot; the download then finds out.
        let flags = rustix::fs::FallocateFlags::empty();
        match rustix::fs::fallocate(file, flags, 0, size) {
            Err(Errno::NOSPC | Errno::DQUOT | Errno::FBIG) => return Err(FetchError::NoSpace),
            _ => {}
        }
    }
    // NTFS takes the room when the length is set.
    #[cfg(windows)]
    file.set_len(size)?;
    #[cfg(not(any(target_os = "linux", windows)))]
    let _ = (file, size);
    Ok(())
}

/// Downloads `entry` to `to`, counting into `done`. On success the file is there whole, on the
/// disk, and has the signed hash; otherwise nothing of it stays.
pub async fn download(
    server: &str,
    entry: &FileEntry,
    to: &Path,
    done: &AtomicU64,
) -> Result<(), FetchError> {
    let (client, server) = (client()?, base(server)?);
    // Names are checked by the manifest: nothing in them needs escaping.
    let path = format!("/download/files/{}", entry.name);
    let mut response = ask(&client, &server, &path).await?;
    if response.content_length().is_some_and(|n| n != entry.size) {
        return Err(FetchError::NotTheFile);
    }
    let mut partial = Partial(to.to_owned(), false);
    let mut file = create(to)?;
    reserve(&file, entry.size)?;
    let mut written = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| FetchError::Unreachable)?
    {
        written += chunk.len() as u64;
        if written > entry.size {
            return Err(FetchError::NotTheFile);
        }
        file.write_all(&chunk)?;
        done.store(written, Ordering::Relaxed);
    }
    if written != entry.size {
        return Err(FetchError::Unreachable);
    }
    let (path, size, sha256) = (to.to_owned(), entry.size, entry.sha256.clone());
    let good = tokio::task::spawn_blocking(move || {
        file.sync_all()?;
        drop(file);
        Ok::<_, io::Error>(install::is_file(&path, size, &sha256))
    })
    .await
    .map_err(|_| FetchError::Disk)??;
    if !good {
        return Err(FetchError::NotTheFile);
    }
    partial.1 = true;
    Ok(())
}

#[cfg(test)]
mod tests;
