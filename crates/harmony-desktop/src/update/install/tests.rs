// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use super::*;

fn sha(content: &[u8]) -> String {
    manifest::hex(&Sha256::digest(content))
}

/// A folder with the running program and a downloaded new one.
fn folder(old: &[u8], new: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("harmony");
    fs::write(&target, old).unwrap();
    fs::write(new_path(&target), new).unwrap();
    (dir, target)
}

fn go(target: &Path, new: &[u8], style: Style) -> Result<PathBuf, SwapError> {
    swap(target, new.len() as u64, &sha(new), style, &mut |_| Ok(()))
}

#[test]
fn each_install_is_told_from_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("h.AppImage");
    fs::write(&image, "x").unwrap();
    let mut at = Surroundings {
        exe: PathBuf::from("/tmp/.mount_x/usr/bin/harmony-desktop"),
        appimage: Some(image.clone()),
        appdir: Some(PathBuf::from("/tmp/.mount_x")),
        ..Surroundings::default()
    };
    assert_eq!(detect(&at).kind, Kind::AppImage);
    assert_eq!(detect(&at).path, image);
    // Inherited from another AppImage.
    at.exe = PathBuf::from("/usr/bin/harmony-desktop");
    assert_eq!(detect(&at).kind, Kind::Linux);
    assert_eq!(detect(&at).path, at.exe);
    at.flatpak_info = true;
    assert_eq!(detect(&at).kind, Kind::Flatpak);
    at.windows = true;
    assert_eq!(detect(&at).kind, Kind::Windows);
}

#[cfg(unix)]
#[test]
fn a_symlink_stays_and_the_file_behind_it_is_the_program() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    let link = dir.path().join("link");
    fs::write(&real, "x").unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let at = Surroundings {
        exe: link,
        ..Surroundings::default()
    };
    assert_eq!(detect(&at).path, fs::canonicalize(&real).unwrap());
}

#[test]
fn a_swap_places_the_new_one_and_keeps_the_old() {
    for style in [Style::Over, Style::Aside] {
        let (_dir, target) = folder(b"old", b"new program");
        go(&target, b"new program", style).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new program");
        assert_eq!(fs::read(old_path(&target)).unwrap(), b"old");
        assert!(!new_path(&target).exists());
        roll_back(&target, &old_path(&target)).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert!(!old_path(&target).exists());
    }
}

#[cfg(unix)]
#[test]
fn the_file_mode_is_kept() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_dir, target) = folder(b"old", b"new");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(new_path(&target), fs::Permissions::from_mode(0o600)).unwrap();
    go(&target, b"new", Style::Over).unwrap();
    let mode = fs::metadata(&target).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
}

#[test]
fn a_changed_download_is_thrown_away() {
    let (_dir, target) = folder(b"old", b"new");
    fs::write(new_path(&target), "NEW").unwrap();
    assert!(matches!(
        go(&target, b"new", Style::Over),
        Err(SwapError::NotTheFile)
    ));
    assert_eq!(fs::read(&target).unwrap(), b"old");
    assert!(!new_path(&target).exists());
    assert!(!old_path(&target).exists());
}

#[test]
fn a_power_cut_after_any_step_leaves_a_working_program() {
    for style in [Style::Over, Style::Aside] {
        for cut in [Step::Checked, Step::Cleared, Step::Kept, Step::Placed] {
            let (_dir, target) = folder(b"old", b"new");
            let result = swap(&target, 3, &sha(b"new"), style, &mut |step| {
                if step == cut {
                    Err(io::Error::other("power"))
                } else {
                    Ok(())
                }
            });
            assert!(result.is_err());
            let at = fs::read(&target).ok();
            let old = fs::read(old_path(&target)).ok();
            if style == Style::Aside && cut == Step::Kept {
                // The one moment Windows has no program under the name: `.old` works.
                assert_eq!(at, None);
                assert_eq!(old.as_deref(), Some(&b"old"[..]));
            } else {
                let at = at.expect("a program under its name");
                assert!(at == b"old" || at == b"new", "{style:?} {cut:?}");
                assert_eq!(at == b"new", cut == Step::Placed);
            }
        }
    }
}

#[test]
fn cleaning_removes_only_what_updates_leave() {
    let (dir, target) = folder(b"app", b"new");
    // The user's own backup, under the very name an update would use.
    fs::write(old_path(&target), "mine").unwrap();
    fs::write(dir.path().join("harmony.old.123"), "mine too").unwrap();
    let old = go(&target, b"new", Style::Over).unwrap();
    assert_ne!(old, old_path(&target));
    assert_eq!(fs::read(&old).unwrap(), b"app");
    fs::write(new_path(&target), "half a download").unwrap();
    clean(&target);
    let mut left: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["harmony", "harmony.old", "harmony.old.123"]);
    assert_eq!(fs::read(old_path(&target)).unwrap(), b"mine");
}

#[test]
fn a_list_somebody_else_wrote_removes_nothing() {
    let (dir, target) = folder(b"app", b"new");
    let elsewhere = tempfile::tempdir().unwrap();
    let secret = elsewhere.path().join("precious");
    let neighbour = dir.path().join("neighbour");
    let up = dir.path().parent().unwrap().join(format!(
        "{}-up",
        dir.path().file_name().unwrap().to_str().unwrap()
    ));
    for file in [&secret, &neighbour, &up] {
        fs::write(file, "keep").unwrap();
    }
    let up_name = format!("../{}", up.file_name().unwrap().to_str().unwrap());
    let list = [secret.to_str().unwrap(), "neighbour", &up_name, "harmony"].join("\n");
    fs::write(ours_path(&target), list).unwrap();
    clean(&target);
    let kept = [&secret, &neighbour, &up, &target].map(|f| f.exists());
    let _ = fs::remove_file(&up);
    assert_eq!(kept, [true; 4]);
}

#[test]
fn the_next_update_replaces_what_the_last_one_left() {
    let (_dir, target) = folder(b"one", b"two");
    let first = go(&target, b"two", Style::Over).unwrap();
    fs::write(new_path(&target), "three").unwrap();
    assert_eq!(go(&target, b"three", Style::Over).unwrap(), first);
    assert_eq!(fs::read(first).unwrap(), b"two");
}

#[test]
fn the_old_program_on_windows_can_still_be_started_by_its_name() {
    let old = |name: &str| old_path(Path::new(name));
    assert_eq!(
        old("harmony-desktop.exe"),
        Path::new("harmony-desktop.old.exe")
    );
    assert_eq!(old("Harmony.EXE"), Path::new("Harmony.old.EXE"));
    assert_eq!(old("h.AppImage"), Path::new("h.AppImage.old"));
    assert_eq!(old("harmony-desktop"), Path::new("harmony-desktop.old"));
}

#[cfg(unix)]
#[test]
fn a_program_of_the_system_or_of_another_user_is_not_replaced() {
    for path in [
        "/usr/bin/harmony-desktop",
        "/usr/lib/h/h",
        "/opt/h/h",
        "/var/opt/h/h",
        "/nix/store/x/bin/h",
    ] {
        assert!(system_place(Path::new(path)), "{path}");
    }
    for path in [
        "/usr/local/bin/h",
        "/var/usrlocal/bin/h",
        "/home/a/opt/h",
        "/usrx/h",
    ] {
        assert!(!system_place(Path::new(path)), "{path}");
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("h");
    fs::write(&file, "x").unwrap();
    assert!(replaceable(&file));
    let me = rustix::process::geteuid().as_raw();
    assert!(owned_by(&file, me));
    assert!(!owned_by(&file, me.wrapping_add(1)));
}

/// A program that says that it runs and then ends, as one whose window fails right after.
#[cfg(unix)]
#[test]
fn a_program_that_dies_right_after_it_reported_is_not_kept() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("app");
    fs::write(
        &target,
        "#!/bin/sh\n: > \"${0%/*}/.${0##*/}.started\"\nsleep 0.3\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(start(&target, &[], Duration::from_secs(10)).is_err());
}

#[test]
fn only_one_holds_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("data").join("update.lock");
    let first = lock(&file).unwrap().expect("free");
    assert!(lock(&file).unwrap().is_none());
    drop(first);
    assert!(lock(&file).unwrap().is_some());
}

/// The old app while it is updated: this test binary, run again as a program of its own.
#[test]
#[ignore = "a program the other tests start"]
fn stays_running() {
    let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
}

/// The new app: the same, taking over as the real one does at its start.
#[test]
#[ignore = "a program the other tests start"]
fn takes_over() {
    let exe = std::env::current_exe().unwrap();
    take_over(&exe);
    fs::write(beside(&exe, "", ".after"), "here").unwrap();
}

fn child_args(test: &str) -> Vec<String> {
    let name = format!("update::install::tests::{test}");
    ["--exact", &name, "--ignored", "--"]
        .map(str::to_owned)
        .to_vec()
}

fn wait_for(what: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !what() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// On Windows as on Linux: a running program is swapped, the new one starts and takes over,
/// and a second update works while the first old one still runs.
#[test]
fn a_running_program_is_replaced_and_the_new_one_takes_over() {
    let dir = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let target = dir
        .path()
        .join(format!("app{}", std::env::consts::EXE_SUFFIX));
    fs::copy(&exe, &target).unwrap();
    let program = fs::read(&target).unwrap();
    // The user's own copy, which stays.
    fs::write(old_path(&target), "mine").unwrap();
    let mut old_app = loop {
        let spawned = Command::new(&target)
            .args(child_args("stays_running"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn();
        match spawned {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy => {}
            child => break child.unwrap(),
        }
    };
    for _ in 0..2 {
        fs::write(new_path(&target), &program).unwrap();
        let old = go(&target, &program, Style::HERE).unwrap();
        assert!(old.exists());
        assert_ne!(old, old_path(&target));
    }
    let mut new = start(&target, &child_args("takes_over"), Duration::from_secs(60)).unwrap();
    let after = beside(&target, "", ".after");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!after.exists(), "it waits for the old one");
    drop(new.stdin.take());
    wait_for(|| after.exists());
    new.wait().unwrap();
    drop(old_app.stdin.take());
    old_app.wait().unwrap();
    // The new one may still be ending.
    wait_for(|| {
        clean(&target);
        let left = fs::read_dir(dir.path()).unwrap().count();
        left == 3 // the program, the user's copy and `.after`
    });
}

/// Broken programs: shell scripts stand for the app.
#[cfg(unix)]
mod programs {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    const RUNS: &[u8] = b"#!/bin/sh\necho \"$*\" > \"$0.args\"\n: > \"${0%/*}/.${0##*/}.started\"\ncat >/dev/null\necho done > \"$0.after\"\n";
    const BROKEN: &[u8] = b"#!/bin/sh\nexit 3\n";

    fn installed(new: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let (dir, target) = folder(b"#!/bin/sh\necho old\n", new);
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        go(&target, new, Style::Over).unwrap();
        (dir, target)
    }

    #[test]
    fn the_new_program_starts_and_goes_on_when_the_old_one_ends() {
        let (dir, target) = installed(RUNS);
        let args = ["--profile", "a b", AFTER_UPDATE].map(str::to_owned);
        let mut new = start(&target, &args, Duration::from_secs(10)).unwrap();
        let after = dir.path().join("harmony.after");
        std::thread::sleep(Duration::from_millis(200));
        assert!(!after.exists(), "it waits while the pipe is open");
        drop(new.stdin.take());
        let until = Instant::now() + Duration::from_secs(10);
        while !after.exists() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(20));
        }
        new.wait().unwrap();
        let args = fs::read_to_string(dir.path().join("harmony.args")).unwrap();
        assert_eq!(args, "--profile a b --after-update\n");
    }

    #[test]
    fn a_new_program_that_does_not_start_is_reported_and_taken_back() {
        for broken in [BROKEN, b"not a program", b"#!/bin/sh\nexec sleep 20\n"] {
            let (_dir, target) = installed(broken);
            assert!(start(&target, &[], Duration::from_millis(500)).is_err());
            roll_back(&target, &old_path(&target)).unwrap();
            let out = Command::new(&target).output().unwrap();
            assert_eq!(out.stdout, b"old\n");
        }
    }
}
