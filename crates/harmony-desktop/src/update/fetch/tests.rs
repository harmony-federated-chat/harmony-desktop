// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use axum::{Router, response::Redirect, routing::get};
use sha2::{Digest as _, Sha256};

use super::*;
use crate::update::manifest::tests::{sample, test_key};

const APP: &[u8] = b"the new program";

fn entry() -> FileEntry {
    FileEntry {
        kind: manifest::LINUX.to_owned(),
        name: "app.bin".to_owned(),
        size: APP.len() as u64,
        sha256: manifest::hex(&Sha256::digest(APP)),
    }
}

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await });
    format!("http://{address}")
}

fn file(content: &'static [u8]) -> Router {
    Router::new().route(
        "/download/files/app.bin",
        get(move || async move { content }),
    )
}

async fn fetched(router: Router, entry: &FileEntry) -> (Result<(), FetchError>, bool) {
    let server = serve(router).await;
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join(".app.new");
    let result = download(&server, entry, &to, &AtomicU64::new(0)).await;
    (result, to.exists())
}

#[tokio::test]
async fn the_signed_manifest_is_read_and_a_changed_one_refused() {
    let text = serde_json::to_vec(&sample()).unwrap();
    let signature = test_key(1).sign(&manifest::signed_bytes(&text)).to_vec();
    let offer = |text: Vec<u8>, signature: Vec<u8>| {
        Router::new()
            .route("/download/update.json", get(move || async move { text }))
            .route(
                "/download/update.json.sig",
                get(move || async move { signature }),
            )
    };
    let keys = [test_key(1).public_bytes()];
    let server = serve(offer(text.clone(), signature.clone())).await;
    assert_eq!(super::manifest(&server, &keys).await, Ok(sample()));
    let other = [test_key(2).public_bytes()];
    assert_eq!(
        super::manifest(&server, &other).await,
        Err(FetchError::NotBelieved)
    );
    let mut changed = text.clone();
    changed.push(b'\n');
    let server = serve(offer(changed, signature.clone())).await;
    assert_eq!(
        super::manifest(&server, &keys).await,
        Err(FetchError::NotBelieved)
    );
    let server = serve(offer(vec![b' '; manifest::MANIFEST_MAX + 1], signature)).await;
    assert_eq!(
        super::manifest(&server, &keys).await,
        Err(FetchError::NotBelieved)
    );
    let server = serve(Router::new()).await;
    assert_eq!(
        super::manifest(&server, &keys).await,
        Err(FetchError::Nothing)
    );
}

#[tokio::test]
async fn the_signed_file_arrives_for_its_owner_only() {
    let server = serve(file(APP)).await;
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join(".app.new");
    // What a broken download left is replaced.
    std::fs::write(&to, "left over").unwrap();
    let done = AtomicU64::new(0);
    download(&server, &entry(), &to, &done).await.unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), APP);
    assert_eq!(done.load(Ordering::Relaxed), APP.len() as u64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&to).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[tokio::test]
async fn a_wrong_hash_or_size_leaves_nothing() {
    let refused = (Err(FetchError::NotTheFile), false);
    assert_eq!(fetched(file(b"the bad program"), &entry()).await, refused);
    assert_eq!(
        fetched(file(b"the new program and more"), &entry()).await,
        refused
    );
    assert_eq!(fetched(file(b"short"), &entry()).await, refused);
    // Without a length up front the bytes are counted.
    let endless = Router::new().route(
        "/download/files/app.bin",
        get(|| async {
            let chunks = [APP, APP].map(|c| Ok::<_, io::Error>(c.to_vec()));
            axum::body::Body::from_stream(iced::futures::stream::iter(chunks))
        }),
    );
    assert_eq!(fetched(endless, &entry()).await, refused);
}

#[tokio::test]
async fn a_redirect_to_another_place_is_not_followed() {
    let elsewhere = serve(file(APP)).await;
    let to = format!("{elsewhere}/download/files/app.bin");
    let away = Router::new().route(
        "/download/files/app.bin",
        get(move || async move { Redirect::temporary(&to) }),
    );
    assert_eq!(
        fetched(away, &entry()).await,
        (Err(FetchError::Unreachable), false)
    );
    // Within the server it is.
    let within = Router::new()
        .route(
            "/download/files/app.bin",
            get(|| async { Redirect::temporary("/moved") }),
        )
        .route("/moved", get(|| async { APP }));
    assert_eq!(fetched(within, &entry()).await, (Ok(()), true));
}

#[tokio::test]
async fn a_server_that_does_not_answer_is_given_up() {
    let silent = Router::new().route(
        "/download/update.json",
        get(|| async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            ""
        }),
    );
    let server = serve(silent).await;
    let asked = manifest_within(&server, &[], Duration::from_millis(200));
    let asked = tokio::time::timeout(Duration::from_secs(5), asked).await;
    assert_eq!(asked, Ok(Err(FetchError::Unreachable)));
}

#[tokio::test]
async fn only_https_or_this_computer() {
    for server in ["http://example.org", "ftp://localhost", "nonsense"] {
        assert_eq!(base(server), Err(FetchError::Unreachable), "{server}");
    }
    assert!(base("https://example.org").is_ok());
    assert!(base("http://localhost:8080").is_ok());
}

// `/sys` takes no new files, not even from root, which the build container runs as.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_folder_that_cannot_be_written_is_told() {
    let server = serve(file(APP)).await;
    let to = Path::new("/sys/.app.new");
    let result = download(&server, &entry(), to, &AtomicU64::new(0)).await;
    assert_eq!(result, Err(FetchError::NotWritable));
}

#[test]
fn a_disk_that_is_full_or_closed_is_named() {
    use io::ErrorKind as K;
    let told = |k| FetchError::from(io::Error::from(k));
    assert_eq!(told(K::PermissionDenied), FetchError::NotWritable);
    assert_eq!(told(K::ReadOnlyFilesystem), FetchError::NotWritable);
    assert_eq!(told(K::StorageFull), FetchError::NoSpace);
}
