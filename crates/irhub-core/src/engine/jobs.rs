//! Blocking start/stop sequences that run on their own thread so the engine loop never waits on an app

use std::sync::Arc;
use std::thread;
use std::time::Instant;

use super::Timing;
use crate::app_handling::{PostStart, handling_for, resolve_launch_path};
use crate::detect::{self, Catalog, Detected};
use crate::domain::program::{Program, ProgramId, WindowBehaviour, parent_of};
use crate::domain::{ProcessSnapshot, Tracked};
use crate::ports::{LaunchSpec, Platform, WindowAction};

#[derive(Debug)]
pub(crate) enum JobResult {
    /// `key` is the tracking key of the started file, so the process stays tracked if the app left the profile meanwhile
    Started {
        id: ProgramId,
        key: String,
        outcome: StartOutcome,
    },
    Stopped {
        id: ProgramId,
        survivors: usize,
    },
    Detected(Vec<Detected>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StartOutcome {
    Started {
        tracked: Tracked,
        elevated: bool,
        window_handled: bool,
    },
    AlreadyRunning,
    Failed(String),
}

/// Detect installed apps
pub(crate) fn run_detect(platform: &dyn Platform, catalog: &Catalog) -> JobResult {
    let inventory = platform.inventory(&catalog.exe_names());
    tracing::debug!(
        "Looking for installed apps in {} installed program(s), {} shortcut(s) and {} running process(es)",
        inventory.installed.len(),
        inventory.shortcuts.len(),
        inventory.running.len()
    );
    JobResult::Detected(detect::detect(catalog, &inventory, |p| platform.file_exists(p)))
}

pub(crate) struct StartJob {
    pub id: ProgramId,
    pub key: String,
    pub program: Program,
}

pub(crate) fn run_start(platform: &dyn Platform, timing: &Timing, job: StartJob) -> JobResult {
    let program = &job.program;
    let exe = program.exe_name();
    let outcome = start(platform, timing, program, &exe);
    JobResult::Started {
        id: job.id,
        key: job.key,
        outcome,
    }
}

fn start(platform: &dyn Platform, timing: &Timing, program: &Program, exe: &str) -> StartOutcome {
    let name = program.name.as_str();
    if platform.snapshot().is_running(exe) {
        tracing::info!("{name} is already running ({exe} found)");
        return StartOutcome::AlreadyRunning;
    }
    let handling = handling_for(exe);
    let path = resolve_launch_path(&program.file_path, handling);
    if path != program.file_path {
        tracing::debug!("Resolved launch path for {name} to {path}");
    }
    let behaviour = program.window_behaviour();
    let spec = LaunchSpec {
        working_dir: parent_of(&path).to_owned(),
        path,
        args: program.start_arguments.clone(),
        hidden: behaviour == WindowBehaviour::StartHidden,
    };
    if spec.hidden {
        tracing::info!("Setting {name} to start hidden");
    }

    tracing::info!(
        "Starting process for {name}.. Path: {}, arguments: '{}', window: {behaviour:?}",
        spec.path,
        spec.args
    );
    let launched_at = Instant::now();
    let launched = match platform.launch(&spec) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("Failed to start process for {name}: {e}");
            return StartOutcome::Failed(e.to_string());
        }
    };
    tracing::info!(
        "Process for {name} started with process id {}{}",
        launched.tracked.pid,
        if launched.elevated {
            " (as administrator)"
        } else {
            ""
        }
    );

    let mut window_handled = true;
    match behaviour {
        WindowBehaviour::MinimizeToTray => {
            tracing::info!("Waiting for window and minimizing {name} to tray");
            window_handled = wait_for_window(platform, timing, launched.tracked, exe, name)
                .is_some_and(|pids| platform.window_action(&pids, WindowAction::Minimize) > 0);
            if window_handled {
                tracing::info!("Minimized {name} to tray");
            } else {
                tracing::warn!("Failed to minimize {name} to tray");
            }
        }
        WindowBehaviour::CloseToTray => {
            tracing::info!("Waiting for window and closing {name} to tray");
            window_handled = close_to_tray(platform, timing, launched.tracked, exe, name);
        }
        WindowBehaviour::Normal | WindowBehaviour::StartHidden => {}
    }
    if handling.post_start == PostStart::HideMainWindow {
        tracing::info!("Starting custom post-application-start logic for {name}: hiding its main window..");
        match wait_for_window(platform, timing, launched.tracked, exe, name) {
            Some(pids) => {
                let hidden = platform.window_action(&pids, WindowAction::Hide);
                tracing::info!("Hid {hidden} window(s) of {name}");
            }
            None => tracing::warn!("Could not find the main window of {name} to hide it"),
        }
    }

    // Make sure the app doesn't crash right after starting
    if let Some(rest) = timing.launch_settle.checked_sub(launched_at.elapsed()) {
        tracing::debug!("Checking if {name} is still running in {}ms..", rest.as_millis());
        thread::sleep(rest);
    }
    let snap = platform.snapshot();
    if !snap.tree_alive(launched.tracked) && !snap.is_running(exe) {
        tracing::warn!(
            "Process {name} has exited early: process id {} and {exe} are gone {}ms after starting",
            launched.tracked.pid,
            launched_at.elapsed().as_millis()
        );
        return StartOutcome::Failed("it closed right after starting".into());
    }
    StartOutcome::Started {
        tracked: launched.tracked,
        elevated: launched.elevated,
        window_handled,
    }
}

fn app_pids(snap: &ProcessSnapshot, tracked: Tracked, exe: &str) -> Vec<u32> {
    let mut pids = snap.tree(tracked);
    pids.extend(snap.pids_named(exe));
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// Waits until the app (any process of its tree, or with its exe name) shows a window
fn wait_for_window(
    platform: &dyn Platform,
    timing: &Timing,
    tracked: Tracked,
    exe: &str,
    name: &str,
) -> Option<Vec<u32>> {
    let timeout = timing.window_timeout.as_millis();
    tracing::info!("Waiting for window to become available for {name} (timeout: {timeout}ms)");
    let started = Instant::now();
    let deadline = started + timing.window_timeout;
    loop {
        let pids = app_pids(&platform.snapshot(), tracked, exe);
        if !pids.is_empty() && platform.has_visible_window(&pids) {
            tracing::info!(
                "Window became available for {name} after {}ms (process ids: {pids:?})",
                started.elapsed().as_millis()
            );
            return Some(pids);
        }
        if Instant::now() >= deadline {
            let state = if pids.is_empty() {
                "none of its processes are running anymore"
            } else {
                "its processes have no visible window"
            };
            tracing::warn!("Timeout waiting for window for {name} after {timeout}ms: {state}");
            return None;
        }
        thread::sleep(timing.poll);
    }
}

/// Closes the app's window so it continues in its own tray icon and retries until it stays hidden
fn close_to_tray(platform: &dyn Platform, timing: &Timing, tracked: Tracked, exe: &str, name: &str) -> bool {
    const ATTEMPTS: u32 = 5;
    let Some(mut pids) = wait_for_window(platform, timing, tracked, exe, name) else {
        tracing::warn!("Failed to close {name} to tray: its window never appeared");
        return false;
    };
    for attempt in 1..=ATTEMPTS {
        tracing::debug!("Closing {name} to tray (attempt {attempt}/{ATTEMPTS})..");
        platform.window_action(&pids, WindowAction::Close);
        thread::sleep(timing.poll);
        pids = app_pids(&platform.snapshot(), tracked, exe);
        if !platform.has_visible_window(&pids) {
            tracing::info!("Closed {name} to tray after {attempt} attempt(s)");
            return true;
        }
    }
    tracing::warn!("Failed to close {name} to tray: its window was still visible after {ATTEMPTS} attempts");
    false
}

/// Everything needed to stop one app
pub(crate) struct StopJob {
    pub id: ProgramId,
    pub name: String,
    pub exe: String,
    pub tracked: Option<Tracked>,
}

struct Target {
    pid: u32,
    created: Option<u64>,
    exe: Arc<str>,
}

fn stop_targets(snap: &ProcessSnapshot, job: &StopJob) -> Vec<Target> {
    let mut pids = job.tracked.map(|t| snap.tree(t)).unwrap_or_default();
    pids.extend(snap.trees_named(std::slice::from_ref(&job.exe)));
    pids.extend(snap.pids_with_prefix(handling_for(&job.exe).related_prefixes));
    pids.sort_unstable();
    pids.dedup();
    let mut out: Vec<Target> = pids
        .into_iter()
        .map(|pid| {
            let info = snap.get(pid);
            Target {
                pid,
                created: info.and_then(|p| p.created),
                exe: info.map_or_else(|| "?".into(), |p| Arc::clone(&p.exe)),
            }
        })
        .collect();
    out.sort_by_key(|t| (t.created.unwrap_or(u64::MAX), t.pid));
    out
}

pub(crate) fn run_stop(platform: &dyn Platform, timing: &Timing, job: StopJob) -> JobResult {
    const ROUNDS: u32 = 3;
    let name = job.name.as_str();
    match job.tracked {
        Some(t) => tracing::debug!(
            "Looking for processes of {name}: tracked process id {}, {}",
            t.pid,
            job.exe
        ),
        None => tracing::debug!("Looking for processes of {name}: {} (not tracked)", job.exe),
    }
    for round in 1..=ROUNDS {
        let targets = stop_targets(&platform.snapshot(), &job);
        if targets.is_empty() {
            if round == 1 {
                tracing::info!("No running processes found for {name}");
            }
            break;
        }
        tracing::debug!(
            "Killing {} process(es) of {name} (round {round}/{ROUNDS})",
            targets.len()
        );
        for t in targets {
            tracing::info!("Killing process: {}, process id: {}", t.exe, t.pid);
            platform.terminate(t.pid, t.created);
        }
        thread::sleep(timing.poll);
    }
    let left = stop_targets(&platform.snapshot(), &job);
    if !left.is_empty() {
        let list: Vec<String> = left.iter().map(|t| format!("{} ({})", t.exe, t.pid)).collect();
        tracing::warn!(
            "{} process(es) of {name} kept running after stopping: {}",
            left.len(),
            list.join(", ")
        );
    }
    JobResult::Stopped {
        id: job.id,
        survivors: left.len(),
    }
}
