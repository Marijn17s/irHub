//! The engine owns all runtime state (apps, profiles, settings, iRacing status) on one thread
//! The UI never mutates state: it sends [`Command`]s and renders the [`ViewState`] the engine publishes after every change. Blocking work (launching, window waits, stopping) runs on job threads that report back through a channel

mod jobs;
mod state;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use crossbeam_channel::{Sender, unbounded};

use crate::detect::Detected;
use crate::domain::sim::IracingStatus;
use crate::domain::{Program, ProgramId, RunState, Settings};
use crate::ports::{Platform, SimLink};
use crate::store::Store;

#[derive(Clone, Debug)]
pub struct Timing {
    /// How often processes are re-scanned
    pub tick: Duration,
    /// How long to wait for an app's window when it must be minimized/closed to tray
    pub window_timeout: Duration,
    /// Poll interval inside jobs
    pub poll: Duration,
    /// After launching, how long an app must survive to count as started
    pub launch_settle: Duration,
    /// How often installed apps are detected again if the window isn't hidden
    pub detect_every: Duration,
    /// How often the files of apps that aren't running are checked. New and edited apps are checked right away and every start checks first
    pub file_check: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(1),
            window_timeout: Duration::from_secs(10),
            poll: Duration::from_millis(100),
            launch_settle: Duration::from_millis(1500),
            detect_every: Duration::from_secs(5 * 60),
            file_check: Duration::from_secs(10),
        }
    }
}

impl Timing {
    pub fn fast() -> Self {
        Self {
            tick: Duration::from_millis(20),
            window_timeout: Duration::from_millis(200),
            poll: Duration::from_millis(5),
            launch_settle: Duration::from_millis(10),
            detect_every: Duration::from_millis(100),
            file_check: Duration::ZERO,
        }
    }
}

/// Requests from the UI (or the telemetry thread)
#[derive(Debug, Clone)]
pub enum Command {
    Start(ProgramId),
    Stop(ProgramId),
    StartAll,
    StopAll,
    SaveProgram(Box<Program>),
    RemoveProgram(ProgramId),
    DuplicateProgram(ProgramId),
    MoveProgram { id: ProgramId, offset: i32 },
    SwitchProfile(String),
    CreateProfile(String),
    DuplicateProfile(String),
    RenameProfile { from: String, to: String },
    DeleteProfile(String),
    SetDefaultProfile(String),
    UpdateSettings(Box<Settings>),
    ImportIracingManager(PathBuf),
    AddDetected(String),
    AddAllDetected,
    HideDetected(String),
    ShowHiddenDetected,
    SdkConnected(bool),
    WindowVisible(bool),
    Shutdown { stop_apps: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub level: Level,
    pub message: String,
    pub at: SystemTime,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppView {
    pub program: Program,
    pub state: RunState,
}

/// Everything the UI shows the engine publishes whenever it changes
#[derive(Clone, Debug, PartialEq)]
pub struct ViewState {
    pub profiles: Vec<String>,
    pub active_profile: String,
    pub settings: Settings,
    pub settings_updates: u64,
    pub apps: Vec<AppView>,
    pub detected: Vec<Detected>,
    pub hidden_detected: usize,
    pub iracing: IracingStatus,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// Shared with the engine, which keeps it to detect the next change
    State(Arc<ViewState>),
    /// Show a toast and add the message to the activity log
    Toast(Notice),
    /// Add to the activity log only
    Activity(Notice),
    ShutdownComplete,
}

#[derive(Clone)]
pub struct EngineHandle {
    tx: Sender<Command>,
}

impl EngineHandle {
    pub fn send(&self, command: Command) {
        if self.tx.send(command).is_err() {
            tracing::warn!("engine is gone; command dropped");
        }
    }
}

/// Starts the engine thread and calls `emit` from the engine thread for every [`Event`]
pub fn spawn(
    platform: Arc<dyn Platform>,
    store: Store,
    sim: Box<dyn SimLink>,
    timing: Timing,
    emit: impl Fn(Event) + Send + 'static,
) -> (EngineHandle, JoinHandle<()>) {
    let (tx, rx) = unbounded();
    let thread = thread::Builder::new()
        .name("irhub-engine".into())
        .spawn(move || state::Engine::new(platform, store, sim, timing, Box::new(emit)).run(rx))
        .unwrap_or_else(|e| panic!("cannot spawn the engine thread: {e}"));
    (EngineHandle { tx }, thread)
}
