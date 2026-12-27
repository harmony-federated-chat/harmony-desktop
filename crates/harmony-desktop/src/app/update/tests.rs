// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use super::*;
use crate::mock::MockBackend;

fn app() -> App {
    let (mut app, _) = App::boot(
        Arc::new(MockBackend::new()),
        Arc::new(crate::picker::FixedPicker::default()),
    );
    app.screen = Screen::Main;
    app.chat = Some(crate::state::Chat::new(crate::mock::seed_user()));
    app.demo_update("update");
    app
}

fn send(app: &mut App, msg: UpdateMsg) {
    let _ = app.update(msg.into());
}

#[test]
fn a_developers_app_never_asks() {
    let install = || {
        Some(Install {
            kind: install::Kind::Linux,
            path: PathBuf::from("/nowhere/app"),
        })
    };
    let new = |keys, time| Updater::new(std::path::Path::new("/nowhere"), keys, time, install());
    assert!(new(vec![[1; 32]], Some(1)).is_some());
    assert!(new(vec![], Some(1)).is_none(), "no built-in key");
    assert!(new(vec![[1; 32]], None).is_none(), "no build time");
    // The tests are built without a build time.
    assert!(Updater::this(std::path::Path::new("/nowhere")).is_none());
    let (mut app, _) = App::boot(
        Arc::new(MockBackend::new()),
        Arc::new(crate::picker::FixedPicker::default()),
    );
    let _ = app.update(Msg::Tick);
    assert!(app.updates.updater.is_none());
    assert_eq!(app.updates.checked_at, 0);
}

#[test]
fn unsent_text_a_call_and_an_upload_each_make_it_wait() {
    let mut app = app();
    assert_eq!(app.update_wait(), None);
    app.composer = text_editor::Content::with_text("half a sentence");
    assert_eq!(app.update_wait(), Some(Wait::Unsent));
    send(&mut app, UpdateMsg::Start);
    assert!(app.updates.asked);
    assert!(matches!(app.updates.stage, Stage::Idle), "nothing starts");
    app.uploading = 1;
    assert_eq!(app.update_wait(), Some(Wait::Upload));
    app.voice.joining = Some(crate::backend::ChannelId::new("c"));
    assert_eq!(app.update_wait(), Some(Wait::Call));
    app.voice.joining = None;
    app.uploading = 0;
    app.composer = text_editor::Content::new();
    app.thread_ui.draft = text_editor::Content::with_text("in a thread");
    assert_eq!(app.update_wait(), Some(Wait::Unsent));
}

#[test]
fn update_downloads_and_cancel_stops_it() {
    let mut app = app();
    send(&mut app, UpdateMsg::Start);
    assert!(matches!(app.updates.stage, Stage::Downloading { .. }));
    send(&mut app, UpdateMsg::Cancel);
    assert!(matches!(app.updates.stage, Stage::Idle));
    assert!(app.updates.offer.is_some(), "it can be pressed again");
}

#[test]
fn a_failed_download_says_why_and_can_be_tried_again() {
    let mut app = app();
    send(&mut app, UpdateMsg::Start);
    send(&mut app, UpdateMsg::Downloaded(Err(Problem::Network)));
    assert!(matches!(app.updates.stage, Stage::Failed(Problem::Network)));
    send(&mut app, UpdateMsg::Start);
    assert!(matches!(app.updates.stage, Stage::Downloading { .. }));
}

#[test]
fn a_finished_download_waits_while_something_would_be_lost() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("app");
    std::fs::write(&target, "old").unwrap();
    std::fs::write(install::new_path(&target), "new").unwrap();
    let staged = || {
        Arc::new(Staged {
            target: target.clone(),
            file: app().updates.offer.unwrap().file.unwrap(),
            placed: false,
            old: Mutex::default(),
            build_time: 101,
            updater: Updater::new(
                dir.path(),
                vec![[0; 32]],
                Some(100),
                Some(Install {
                    kind: install::Kind::Linux,
                    path: target.clone(),
                }),
            )
            .unwrap(),
            _lock: install::lock(&dir.path().join("lock")).unwrap().unwrap(),
        })
    };
    let mut app = app();
    send(&mut app, UpdateMsg::Start);
    app.composer = text_editor::Content::with_text("typed meanwhile");
    send(&mut app, UpdateMsg::Downloaded(Ok(staged())));
    assert!(matches!(app.updates.stage, Stage::Ready(_)));
    assert!(app.updates.asked);
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"old",
        "nothing is swapped"
    );
    // Quitting instead throws the download away.
    drop(app);
    assert!(!install::new_path(&target).exists());
}

#[test]
fn after_an_update_the_profile_waits_for_the_window() {
    let mut app = app();
    app.screen = Screen::Boot;
    app.handoff = Some(PathBuf::from("/nowhere/app"));
    let _ = app.update(Msg::WindowOpened(iced::window::Id::unique()));
    assert!(app.handoff.is_none());
    assert!(matches!(app.screen, Screen::Boot));
}

#[test]
fn a_bio_being_written_is_unsent_text() {
    let mut app = app();
    app.dialog = Some(Dialog::Bio(Form::default()));
    app.bio_editor = text_editor::Content::with_text("About me");
    assert_eq!(app.update_wait(), Some(Wait::Unsent));
}

#[test]
fn a_failed_automatic_check_is_tried_once_more_after_a_minute() {
    let mut app = app();
    app.now = 100 * CHECK_EVERY;
    app.updates.checked_at = app.now;
    send(&mut app, UpdateMsg::Checked(false, Err(())));
    let wait = app.updates.checked_at + CHECK_EVERY - app.now;
    assert_eq!(wait, 60_000);
    app.updates.checked_at = app.now;
    send(&mut app, UpdateMsg::Checked(false, Err(())));
    assert_eq!(app.updates.checked_at, app.now, "only once");
}

#[cfg(unix)]
#[test]
fn what_was_begun_during_the_restart_is_not_lost() {
    let mut app = app();
    let dir = tempfile::tempdir().unwrap();
    let ready = Arc::new(Staged {
        target: dir.path().join("app"),
        file: app.updates.offer.clone().unwrap().file.unwrap(),
        placed: true,
        old: Mutex::default(),
        build_time: 101,
        updater: Arc::clone(app.updates.updater.as_ref().unwrap()),
        _lock: install::lock(&dir.path().join("lock")).unwrap().unwrap(),
    });
    app.updates.stage = Stage::Restarting(ready);
    let child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let pid = child.id();
    app.composer = text_editor::Content::with_text("typed while restarting");
    send(
        &mut app,
        UpdateMsg::Applied(Ok(Arc::new(Mutex::new(Some(child))))),
    );
    assert!(matches!(app.updates.stage, Stage::Ready(_)), "it stays");
    assert!(app.updates.asked);
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn a_check_offers_a_newer_build_only() {
    let mut app = app();
    send(&mut app, UpdateMsg::Checked(true, Ok(None)));
    assert!(app.updates.offer.is_none());
    assert_eq!(app.updates.checked, Some(Checked::Newest));
    send(&mut app, UpdateMsg::Checked(true, Err(())));
    assert_eq!(app.updates.checked, Some(Checked::Failed));
}

/// From the server to the running program, with shell scripts for the app.
#[cfg(unix)]
mod end_to_end {
    use std::os::unix::fs::PermissionsExt as _;

    use axum::{Router, routing::get};
    use sha2::{Digest as _, Sha256};

    use super::*;
    use crate::update::manifest::Manifest;
    use crate::update::manifest::tests::test_key;

    const OLD: &str = "#!/bin/sh\necho old\n";
    const NEW: &str = "#!/bin/sh\n: > \"${0%/*}/.${0##*/}.started\"\ncat >/dev/null\n";
    const BROKEN: &str = "#!/bin/sh\nexit 1\n";

    async fn server(build_time: u64, app: &'static str) -> String {
        let manifest = Manifest {
            build_time,
            version: "2".to_owned(),
            files: vec![FileEntry {
                kind: manifest::APPIMAGE.to_owned(),
                name: "app.bin".to_owned(),
                size: app.len() as u64,
                sha256: manifest::hex(&Sha256::digest(app)),
            }],
        };
        let text = serde_json::to_vec(&manifest).unwrap();
        let signature = test_key(1).sign(&manifest::signed_bytes(&text)).to_vec();
        let router = Router::new()
            .route("/download/update.json", get(move || async move { text }))
            .route(
                "/download/update.json.sig",
                get(move || async move { signature }),
            )
            .route("/download/files/app.bin", get(move || async move { app }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await });
        format!("http://{address}")
    }

    fn installed(dir: &std::path::Path) -> Arc<Updater> {
        let target = dir.join("app");
        std::fs::write(&target, OLD).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        Arc::new(Updater {
            keys: vec![test_key(1).public_bytes()],
            build_time: 100,
            install: Install {
                kind: install::Kind::AppImage,
                path: target,
            },
            lock: dir.join("lock"),
        })
    }

    async fn staged(updater: &Arc<Updater>, server: String) -> Result<Arc<Staged>, Problem> {
        stage(Arc::clone(updater), server, 0, Arc::default()).await
    }

    async fn applied(staged: Arc<Staged>) -> Result<Handover, Problem> {
        tokio::task::spawn_blocking(move || apply(&staged, &[]))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_newer_build_is_offered_downloaded_swapped_and_started() {
        let dir = tempfile::tempdir().unwrap();
        let updater = installed(dir.path());
        let target = updater.install.path.clone();
        let url = server(101, NEW).await;
        let offer = check(Arc::clone(&updater), url.clone()).await.unwrap();
        assert_eq!(offer.unwrap().version, "2");
        let ready = staged(&updater, url.clone()).await.unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), OLD);
        // A second window has to wait.
        assert_eq!(
            staged(&updater, url.clone()).await.unwrap_err(),
            Problem::OtherWindow
        );
        let child = applied(ready).await.unwrap();
        assert_eq!(updater.installed(), 101);
        std::mem::forget(child);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), NEW);
        assert_eq!(
            std::fs::read_to_string(install::old_path(&target)).unwrap(),
            OLD
        );
        // A window that still runs the old build only restarts: nothing is downloaded.
        let again = staged(&updater, url).await.unwrap();
        assert!(again.placed);
    }

    #[tokio::test]
    async fn a_new_build_that_does_not_start_leaves_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let updater = installed(dir.path());
        let ready = staged(&updater, server(101, BROKEN).await).await.unwrap();
        assert_eq!(applied(ready).await.unwrap_err(), Problem::NotStarted);
        assert_eq!(updater.installed(), 0);
        let target = &updater.install.path;
        assert_eq!(std::fs::read_to_string(target).unwrap(), OLD);
        assert!(!install::old_path(target).exists());
    }

    #[tokio::test]
    async fn an_older_or_the_same_build_is_not_taken() {
        let dir = tempfile::tempdir().unwrap();
        let updater = installed(dir.path());
        for build_time in [99, 100] {
            let url = server(build_time, NEW).await;
            assert_eq!(check(Arc::clone(&updater), url.clone()).await, Ok(None));
            assert_eq!(
                staged(&updater, url).await.unwrap_err(),
                Problem::Other,
                "{build_time}"
            );
            assert!(!install::new_path(&updater.install.path).exists());
        }
    }

    #[tokio::test]
    async fn an_older_signed_manifest_cannot_be_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let updater = installed(dir.path());
        // Offered 103; the server then hands out 102, which is still newer than this app.
        let url = server(102, NEW).await;
        assert_eq!(
            stage(Arc::clone(&updater), url.clone(), 103, Arc::default())
                .await
                .unwrap_err(),
            Problem::Other
        );
        // 103 was installed once, by this or another window.
        updater.record(103);
        updater.record(101);
        assert_eq!(check(Arc::clone(&updater), url.clone()).await, Ok(None));
        assert_eq!(staged(&updater, url).await.unwrap_err(), Problem::Other);
        let same = server(103, NEW).await;
        assert!(staged(&updater, same).await.is_ok());
    }
}

#[test]
fn a_flatpak_is_only_told_that_there_is_a_new_version() {
    let found = crate::update::manifest::Manifest {
        build_time: 2,
        version: "2".to_owned(),
        files: vec![FileEntry {
            kind: manifest::FLATPAK.to_owned(),
            name: "h.flatpak".to_owned(),
            size: 1,
            sha256: "0".repeat(64),
        }],
    };
    let updater = |kind| Updater {
        keys: vec![],
        build_time: 1,
        install: Install {
            kind,
            path: PathBuf::new(),
        },
        lock: PathBuf::new(),
    };
    assert_eq!(updater(install::Kind::Flatpak).offers(&found), Some(None));
    // Nothing there for Windows or the AppImage: nothing to say.
    assert_eq!(updater(install::Kind::Windows).offers(&found), None);
    assert_eq!(updater(install::Kind::AppImage).offers(&found), None);
    // The plain Linux program only gets the download page.
    assert_eq!(updater(install::Kind::Linux).offers(&found), Some(None));
    #[cfg(unix)]
    {
        // A program the system installed is not replaced, only told of.
        let mut system = updater(install::Kind::AppImage);
        system.install.path = PathBuf::from("/usr/bin/harmony-desktop");
        let mut found = found.clone();
        found.files[0].kind = manifest::APPIMAGE.to_owned();
        assert_eq!(system.offers(&found), Some(None));
    }
}
