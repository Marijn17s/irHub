//! Exercise the Windows platform against real (disposable) processes: `irhub-test-dummy`
//! Run with `cargo test -p irhub-platform` after `cargo build -p test-dummy`
#![cfg(windows)]

use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use irhub_core::domain::program::parent_of;
use irhub_core::ports::{LaunchSpec, Platform, WindowAction};
use irhub_platform::OsPlatform;

fn dummy() -> Option<String> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.pop();
    path.pop();
    for profile in ["debug", "release"] {
        let p = path.join("target").join(profile).join("irhub-test-dummy.exe");
        if p.is_file() {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    eprintln!("irhub-test-dummy.exe not built; run `cargo build -p test-dummy` first. Skipping.");
    None
}

fn spec(path: &str, args: &str) -> LaunchSpec {
    LaunchSpec {
        path: path.into(),
        args: args.into(),
        working_dir: parent_of(path).into(),
        hidden: false,
    }
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        sleep(Duration::from_millis(50));
    }
}

#[test]
fn launch_track_close_to_tray_and_terminate_a_tree() {
    let Some(exe) = dummy() else { return };
    let os = OsPlatform::new();
    let launched = os
        .launch(&spec(&exe, "--child --window --tray-on-close"))
        .expect("launch");
    assert!(!launched.elevated);

    // The tree contains the root and its child
    wait_until("child process", || {
        os.snapshot().tree(launched.tracked).len() >= 2
    });
    let tree = os.snapshot().tree(launched.tracked);
    wait_until("windows visible", || os.has_visible_window(&tree));

    // "Close to tray": the root hides its window but keeps running
    let root_only = [launched.tracked.pid];
    assert!(os.window_action(&root_only, WindowAction::Close) >= 1);
    wait_until("root window hidden", || !os.has_visible_window(&root_only));
    assert!(os.snapshot().is_alive(launched.tracked));

    for pid in os.snapshot().tree(launched.tracked) {
        assert!(os.terminate(pid, None), "terminate {pid}");
    }
    wait_until("tree gone", || os.snapshot().tree(launched.tracked).is_empty());
}

#[test]
fn terminate_refuses_a_recycled_pid() {
    let Some(exe) = dummy() else { return };
    let os = OsPlatform::new();
    let launched = os.launch(&spec(&exe, "")).expect("launch");
    // Wrong creation time so it's not the process we started
    assert!(os.terminate(launched.tracked.pid, Some(launched.tracked.created + 1)));
    assert!(os.snapshot().is_alive(launched.tracked));
    assert!(os.terminate(launched.tracked.pid, Some(launched.tracked.created)));
}

#[test]
fn missing_file_is_reported() {
    let os = OsPlatform::new();
    let err = os.launch(&spec(r"C:\definitely\not\here.exe", "")).unwrap_err();
    assert_eq!(err, irhub_core::ports::LaunchError::NotFound);
}
