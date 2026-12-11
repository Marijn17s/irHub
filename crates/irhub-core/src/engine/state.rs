use std::collections::{BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Instant, SystemTime};

use crossbeam_channel::{Receiver, Sender, select, tick, unbounded};

use super::jobs::{self, JobResult, StartJob, StartOutcome, StopJob};
use super::{AppView, Command, Event, Level, Notice, Timing, ViewState};
use crate::detect::{Catalog, Detected};
use crate::domain::profile::{copy_name, resolve_active_profile};
use crate::domain::sim::{IRACING_SIM_EXE, IRACING_UI_EXE, IracingStatus};
use crate::domain::{Program, ProgramId, RunState, Settings, Tracked};
use crate::import::parse_iracing_manager;
use crate::ports::{Platform, SimLink};
use crate::store::{Store, tracking_key};

struct App {
    program: Program,
    state: RunState,
    exe: String,
    key: String,
    /// Whether the file of this program was checked since it was loaded or edited. Unchecked apps are checked on the next tick, the rest every `Timing::file_check`
    file_checked: bool,
}

impl App {
    fn new(program: Program, state: RunState) -> Self {
        Self {
            exe: program.exe_name(),
            key: tracking_key(&program.file_path),
            program,
            state,
            file_checked: false,
        }
    }

    fn set_program(&mut self, program: Program) {
        self.exe = program.exe_name();
        self.key = tracking_key(&program.file_path);
        self.program = program;
        self.file_checked = false;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BatchKind {
    Start,
    Stop,
}

/// Summary of a group of starts/stops
struct Batch {
    kind: BatchKind,
    reason: &'static str,
    total: usize,
    pending: HashSet<ProgramId>,
    done: usize,
    already: usize,
    failed: usize,
    not_found: usize,
}

#[derive(Clone, Copy)]
enum Trigger {
    IracingUi,
    IracingSim,
}

pub(super) struct Engine {
    platform: Arc<dyn Platform>,
    store: Store,
    sim: Box<dyn SimLink>,
    timing: Timing,
    emit: Box<dyn Fn(Event) + Send>,

    settings: Settings,
    settings_updates: u64,
    profiles: Vec<String>,
    active: String,
    apps: Vec<App>,
    tracking: HashMap<String, Tracked>,
    iracing: IracingStatus,
    batches: Vec<Batch>,
    detected: Vec<Detected>,
    hidden_detected: BTreeSet<String>,
    detecting: bool,
    last_detect: Option<Instant>,
    last_file_check: Option<Instant>,
    window_visible: bool,

    job_tx: Sender<JobResult>,
    job_rx: Receiver<JobResult>,
    last_view: Option<Arc<ViewState>>,
    shutting_down: bool,
    stop_on_exit: bool,
}

impl Engine {
    pub(super) fn new(
        platform: Arc<dyn Platform>,
        store: Store,
        sim: Box<dyn SimLink>,
        timing: Timing,
        emit: Box<dyn Fn(Event) + Send>,
    ) -> Self {
        tracing::info!("Starting engine..");
        let (job_tx, job_rx) = unbounded();
        tracing::info!("Loading application settings..");
        let settings = store.load_settings();
        tracing::info!(
            "Loaded application settings: StartMinimized={}, StartWithWindows={}, EnableGlobalHotkey={}, \
             DefaultProfile='{}', MinimizeToTray={}, CloseToTray={}",
            settings.start_minimized,
            settings.start_with_windows,
            settings.enable_global_hotkey,
            settings.default_profile,
            settings.minimize_to_tray,
            settings.close_to_tray
        );
        let tracking = store.load_tracking();
        if !tracking.is_empty() {
            let pids: Vec<String> = tracking.values().map(|t| t.pid.to_string()).collect();
            tracing::info!(
                "Loaded {} tracked process(es) from the previous session: {}",
                tracking.len(),
                pids.join(", ")
            );
        }
        let hidden_detected = store.load_hidden_detected();
        let mut engine = Self {
            platform,
            store,
            sim,
            timing,
            emit,
            settings,
            settings_updates: 0,
            profiles: Vec::new(),
            active: String::new(),
            apps: Vec::new(),
            tracking,
            iracing: IracingStatus::default(),
            batches: Vec::new(),
            detected: Vec::new(),
            hidden_detected,
            detecting: false,
            last_detect: None,
            last_file_check: None,
            window_visible: false,
            job_tx,
            job_rx,
            last_view: None,
            shutting_down: false,
            stop_on_exit: false,
        };
        engine.ensure_active_profile();
        engine.sync_autostart();
        engine.save_settings();
        engine
    }

    pub(super) fn run(mut self, commands: Receiver<Command>) {
        let ticker = tick(self.timing.tick);
        let job_rx = self.job_rx.clone();
        self.guard(Self::tick);
        self.publish();
        loop {
            select! {
                recv(commands) -> msg => match msg {
                    Ok(cmd) => self.guard(|e| e.handle(cmd)),
                    Err(_) => break,
                },
                recv(job_rx) -> msg => if let Ok(result) = msg { self.guard(|e| e.on_job(result)) },
                recv(ticker) -> _ => self.guard(Self::tick),
            }
            self.publish();
            if self.shutting_down && !self.apps.iter().any(|a| a.state.is_busy()) {
                self.finish();
                break;
            }
        }
    }

    /// Runs one handler and logs a panic instead of killing the engine
    fn guard(&mut self, f: impl FnOnce(&mut Self)) {
        if let Err(panic) = catch_unwind(AssertUnwindSafe(|| f(self))) {
            let msg = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown error".into());
            tracing::error!("Engine handler threw the following error: {msg}");
            self.toast(
                Level::Error,
                format!("Something went wrong: {msg}. Details are in the log."),
            );
        }
    }

    fn handle(&mut self, cmd: Command) {
        if self.shutting_down && !matches!(cmd, Command::SdkConnected(_)) {
            tracing::debug!("Ignoring {} while shutting down", command_name(&cmd));
            return;
        }
        match cmd {
            Command::Start(id) => match self.index(id) {
                Some(i) => self.begin_start(i, None),
                None => tracing::warn!("Cannot start app {id}: it's not in profile '{}'", self.active),
            },
            Command::Stop(id) => match self.index(id) {
                Some(i) => self.begin_stop(i, None),
                None => tracing::warn!("Cannot stop app {id}: it's not in profile '{}'", self.active),
            },
            Command::StartAll => {
                tracing::info!("Starting all apps");
                let ids = self.ids_where(|a| a.program.include_in_start_all);
                self.start_batch(ids, "");
            }
            Command::StopAll => {
                tracing::info!("Stopping all apps");
                let ids = self.ids_where(|a| a.program.stopped_by_stop_all(&a.state));
                self.stop_batch(ids, "");
            }
            Command::SaveProgram(program) => self.save_program(*program),
            Command::RemoveProgram(id) => self.remove_program(id),
            Command::DuplicateProgram(id) => self.duplicate_program(id),
            Command::MoveProgram { id, offset } => self.move_program(id, offset),
            Command::SwitchProfile(name) => self.switch_profile(&name, true),
            Command::CreateProfile(name) => self.create_profile(&name),
            Command::DuplicateProfile(name) => self.duplicate_profile(&name),
            Command::RenameProfile { from, to } => self.rename_profile(&from, &to),
            Command::DeleteProfile(name) => self.delete_profile(&name),
            Command::SetDefaultProfile(name) => self.set_default_profile(&name),
            Command::UpdateSettings(settings) => self.update_settings(*settings),
            Command::ImportIracingManager(path) => self.import_iracing_manager(&path),
            Command::AddDetected(id) => self.add_detected(Some(&id)),
            Command::AddAllDetected => self.add_detected(None),
            Command::HideDetected(id) => self.hide_detected(id),
            Command::ShowHiddenDetected => self.show_hidden_detected(),
            Command::SdkConnected(connected) => self.on_sdk(connected),
            Command::WindowVisible(visible) => {
                tracing::debug!("Main window {}", if visible { "shown" } else { "hidden" });
                self.window_visible = visible;
                self.detect_if_due();
            }
            Command::Shutdown { stop_apps } => {
                self.shutting_down = true;
                self.stop_on_exit = stop_apps;
                if stop_apps {
                    tracing::info!("Closing application.. Stopping running apps first");
                    let ids = self.ids_where(|a| a.program.stopped_by_stop_all(&a.state));
                    self.stop_batch(ids, "Quitting");
                } else {
                    tracing::info!("Closing application.. Running apps are left running");
                }
                let busy: Vec<&str> = self
                    .apps
                    .iter()
                    .filter(|a| a.state.is_busy())
                    .map(|a| a.program.name.as_str())
                    .collect();
                if !busy.is_empty() {
                    tracing::info!("Waiting for {} to finish starting/stopping", busy.join(", "));
                }
            }
        }
    }

    fn finish(&mut self) {
        tracing::info!("Saving state before exiting..");
        self.save_programs();
        self.save_tracking();
        self.save_settings();
        tracing::info!("Engine stopped");
        (self.emit)(Event::ShutdownComplete);
    }

    /// Change app state
    fn set_state(&mut self, i: usize, state: RunState) {
        let app = &mut self.apps[i];
        if app.state != state {
            log_state_change(&app.program.name, &app.state, &state);
            app.state = state;
        }
    }

    // notifications

    fn notice(level: Level, message: String) -> Notice {
        match level {
            Level::Error => tracing::error!("{message}"),
            Level::Warning => tracing::warn!("{message}"),
            Level::Info | Level::Success => tracing::info!("{message}"),
        }
        Notice {
            level,
            message,
            at: SystemTime::now(),
        }
    }

    fn toast(&self, level: Level, message: impl Into<String>) {
        (self.emit)(Event::Toast(Self::notice(level, message.into())));
    }

    fn activity(&self, level: Level, message: impl Into<String>) {
        (self.emit)(Event::Activity(Self::notice(level, message.into())));
    }

    fn notify(&self, batch: Option<usize>, level: Level, message: String) {
        if batch.is_some() {
            self.activity(level, message);
        } else {
            self.toast(level, message);
        }
    }

    /// Whether `view` still shows the current state. Compares in place so an unchanged tick builds nothing
    fn view_is_current(&self, view: &ViewState) -> bool {
        view.settings_updates == self.settings_updates
            && view.iracing == self.iracing
            && view.hidden_detected == self.hidden_detected.len()
            && view.active_profile == self.active
            && view.profiles == self.profiles
            && view.settings == self.settings
            && view.apps.len() == self.apps.len()
            && view
                .apps
                .iter()
                .zip(&self.apps)
                .all(|(v, a)| v.state == a.state && v.program == a.program)
            && self.visible_detected().eq(view.detected.iter())
    }

    fn publish(&mut self) {
        if self.last_view.as_deref().is_some_and(|v| self.view_is_current(v)) {
            return;
        }
        let view = Arc::new(ViewState {
            profiles: self.profiles.clone(),
            active_profile: self.active.clone(),
            settings: self.settings.clone(),
            settings_updates: self.settings_updates,
            apps: self
                .apps
                .iter()
                .map(|a| AppView {
                    program: a.program.clone(),
                    state: a.state.clone(),
                })
                .collect(),
            detected: self.visible_detected().cloned().collect(),
            hidden_detected: self.hidden_detected.len(),
            iracing: self.iracing,
        });
        self.last_view = Some(Arc::clone(&view));
        (self.emit)(Event::State(view));
    }

    // monitoring

    fn tick(&mut self) {
        let snap = self.platform.snapshot();

        let sim = snap.is_running(IRACING_SIM_EXE);
        if sim != self.iracing.sim_running {
            self.iracing.sim_running = sim;
            self.sim.set_sim_running(sim);
            self.activity(
                Level::Info,
                if sim {
                    "iRacing simulator started"
                } else {
                    "iRacing simulator closed"
                },
            );
            if !sim && self.iracing.sdk_connected {
                self.on_sdk(false);
            }
        }
        let ui = snap.is_running(IRACING_UI_EXE);
        if ui != self.iracing.ui_running {
            self.iracing.ui_running = ui;
            self.activity(
                Level::Info,
                if ui {
                    "iRacing UI opened"
                } else {
                    "iRacing UI closed"
                },
            );
            self.run_trigger(Trigger::IracingUi, ui);
        }

        let before = self.tracking.len();
        self.tracking.retain(|path, t| {
            let alive = snap.tree_alive(*t);
            if !alive {
                tracing::info!("Tracked process {} ({path}) and its children have exited", t.pid);
            }
            alive
        });
        if self.tracking.len() != before {
            self.save_tracking();
        }

        // A file check costs a file system call per app so files are checked every `file_check` instead of every tick
        let check_files = self
            .last_file_check
            .is_none_or(|t| t.elapsed() >= self.timing.file_check);
        if check_files {
            self.last_file_check = Some(Instant::now());
        }
        let mut changes = Vec::new();
        for app in self.apps.iter_mut().filter(|a| !a.state.is_busy()) {
            let running = self.tracking.contains_key(&app.key) || snap.is_running(&app.exe);
            let check = check_files || !app.file_checked || app.state == RunState::Running;
            let missing = if running {
                false
            } else if check {
                app.file_checked = true;
                !self.platform.file_exists(&app.program.file_path)
            } else {
                app.state == RunState::NotFound
            };
            let new_state = if running {
                RunState::Running
            } else if missing {
                RunState::NotFound
            } else if matches!(app.state, RunState::Failed(_)) {
                app.state.clone()
            } else {
                RunState::Stopped
            };
            if new_state != app.state {
                log_state_change(&app.program.name, &app.state, &new_state);
                match (&app.state, &new_state) {
                    (RunState::Running, RunState::Stopped) => {
                        changes.push(format!("{} closed", app.program.name))
                    }
                    (RunState::Stopped, RunState::Running) => {
                        changes.push(format!("{} is running", app.program.name));
                    }
                    _ => {}
                }
                app.state = new_state;
            }
        }
        for change in changes {
            self.activity(Level::Info, change);
        }
        self.detect_if_due();
    }

    /// Scans for installed apps when the last scan is older than `detect_every` if the window isn't hidden
    fn detect_if_due(&mut self) {
        let due = self
            .last_detect
            .is_none_or(|t| t.elapsed() >= self.timing.detect_every);
        if due
            && self.window_visible
            && !self.detecting
            && self.settings.show_detected_apps
            && !self.shutting_down
        {
            self.detecting = true;
            self.last_detect = Some(Instant::now());
            let catalog = Catalog::builtin();
            self.spawn_job(move |p, _| jobs::run_detect(p, catalog));
        }
    }

    fn on_sdk(&mut self, connected: bool) {
        if connected == self.iracing.sdk_connected {
            return;
        }
        self.iracing.sdk_connected = connected;
        self.activity(
            Level::Info,
            if connected {
                "iRacing session connected"
            } else {
                "iRacing session disconnected"
            },
        );
        self.run_trigger(Trigger::IracingSim, connected);
    }

    fn run_trigger(&mut self, trigger: Trigger, on: bool) {
        if self.shutting_down {
            tracing::info!("irHub is quitting and won't start or stop apps anymore");
            return;
        }
        let (ids, reason): (Vec<ProgramId>, &'static str) = match (trigger, on) {
            (Trigger::IracingUi, true) => (
                self.ids_where(|a| a.program.start_with_iracing_ui && is_startable(&a.state)),
                "iRacing UI opened",
            ),
            (Trigger::IracingUi, false) => (
                self.ids_where(|a| a.program.stop_with_iracing_ui && a.state == RunState::Running),
                "iRacing UI closed",
            ),
            (Trigger::IracingSim, true) => (
                self.ids_where(|a| a.program.start_with_iracing_sim && is_startable(&a.state)),
                "iRacing session connected",
            ),
            (Trigger::IracingSim, false) => (
                self.ids_where(|a| a.program.stop_with_iracing_sim && a.state == RunState::Running),
                "iRacing session ended",
            ),
        };
        let (verb, doing) = if on {
            ("start", "starting")
        } else {
            ("stop", "stopping")
        };
        if ids.is_empty() {
            tracing::debug!("{reason}: no apps to {verb}");
        } else {
            tracing::info!("{reason}: {doing} {}", self.names(&ids));
        }
        if on {
            self.start_batch(ids, reason);
        } else {
            self.stop_batch(ids, reason);
        }
    }

    // start / stop

    fn index(&self, id: ProgramId) -> Option<usize> {
        self.apps.iter().position(|a| a.program.id == id)
    }

    fn ids_where(&self, f: impl Fn(&App) -> bool) -> Vec<ProgramId> {
        self.apps.iter().filter(|a| f(a)).map(|a| a.program.id).collect()
    }

    /// Format app name list for logging
    fn names(&self, ids: &[ProgramId]) -> String {
        ids.iter()
            .filter_map(|id| self.index(*id))
            .map(|i| self.apps[i].program.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn start_batch(&mut self, ids: Vec<ProgramId>, reason: &'static str) {
        if ids.is_empty() {
            tracing::info!("No apps to start");
            return;
        }
        if reason.is_empty() {
            tracing::info!("Starting {} app(s): {}", ids.len(), self.names(&ids));
        }
        let b = self.batches.len();
        self.batches.push(Batch::new(BatchKind::Start, reason, ids.len()));
        for id in ids {
            if let Some(i) = self.index(id) {
                self.begin_start(i, Some(b));
            }
        }
        self.finish_batches();
    }

    fn stop_batch(&mut self, ids: Vec<ProgramId>, reason: &'static str) {
        if ids.is_empty() {
            tracing::info!("No running apps to stop");
            return;
        }
        if reason.is_empty() || reason == "Quitting" {
            tracing::info!("Stopping {} app(s): {}", ids.len(), self.names(&ids));
        }
        let b = self.batches.len();
        self.batches.push(Batch::new(BatchKind::Stop, reason, ids.len()));
        for id in ids {
            if let Some(i) = self.index(id) {
                self.begin_stop(i, Some(b));
            }
        }
        self.finish_batches();
    }

    fn begin_start(&mut self, i: usize, batch: Option<usize>) {
        let app = &self.apps[i];
        let id = app.program.id;
        tracing::info!("Starting {}..", app.program.name);
        if app.state.is_busy() {
            tracing::info!("{} is busy ({}), skipping start", app.program.name, app.state);
            if let Some(b) = batch {
                self.batches[b].total -= 1;
            }
            return;
        }
        if app.state == RunState::Running {
            tracing::info!("{} is already running", app.program.name);
            if let Some(b) = batch {
                self.batches[b].already += 1;
            }
            return;
        }
        if !self.platform.file_exists(&app.program.file_path) {
            let name = app.program.name.clone();
            tracing::warn!("Program {} doesn't exist (anymore)", app.program.file_path);
            self.set_state(i, RunState::NotFound);
            if let Some(b) = batch {
                self.batches[b].not_found += 1;
            }
            self.notify(
                batch,
                Level::Warning,
                format!("Couldn't start {name}: the file doesn't exist"),
            );
            return;
        }
        self.set_state(i, RunState::Starting);
        if let Some(b) = batch {
            self.batches[b].pending.insert(id);
        }
        let job = StartJob {
            id,
            key: self.apps[i].key.clone(),
            program: self.apps[i].program.clone(),
        };
        self.spawn_job(move |p, t| jobs::run_start(p, t, job));
    }

    fn begin_stop(&mut self, i: usize, batch: Option<usize>) {
        let app = &self.apps[i];
        tracing::info!("Stopping {}..", app.program.name);
        if app.state.is_busy() {
            tracing::info!("{} is busy ({}), skipping stop", app.program.name, app.state);
            if let Some(b) = batch {
                self.batches[b].total -= 1;
            }
            return;
        }
        let id = app.program.id;
        self.set_state(i, RunState::Stopping);
        if let Some(b) = batch {
            self.batches[b].pending.insert(id);
        }
        let job = StopJob {
            id,
            name: self.apps[i].program.name.clone(),
            exe: self.apps[i].exe.clone(),
            tracked: self.tracking.get(&self.apps[i].key).copied(),
        };
        self.spawn_job(move |p, t| jobs::run_stop(p, t, job));
    }

    fn spawn_job(&self, job: impl FnOnce(&dyn Platform, &Timing) -> JobResult + Send + 'static) {
        let (platform, timing, tx) = (
            Arc::clone(&self.platform),
            self.timing.clone(),
            self.job_tx.clone(),
        );
        let spawned = thread::Builder::new().name("irhub-job".into()).spawn(move || {
            let result = job(platform.as_ref(), &timing);
            let _ = tx.send(result);
        });
        if let Err(e) = spawned {
            tracing::error!("Failed to create a thread for the start/stop job: {e}");
        }
    }

    fn on_job(&mut self, result: JobResult) {
        let id = match &result {
            JobResult::Started { id, .. } | JobResult::Stopped { id, .. } => *id,
            JobResult::Detected(_) => {
                if let JobResult::Detected(found) = result {
                    self.on_detected(found);
                }
                return;
            }
        };
        let batch = self.batches.iter().position(|b| b.pending.contains(&id));
        if let Some(b) = batch {
            self.batches[b].pending.remove(&id);
        }
        // The app may have been removed (or the profile switched) while its job was running
        let Some(i) = self.index(id) else {
            if let JobResult::Started {
                key,
                outcome: StartOutcome::Started { tracked, .. },
                ..
            } = result
            {
                // Still tracked so the app shows as running and Stop will find it when it's back in view
                tracing::info!(
                    "Started process {} belongs to an app that is no longer in profile '{}', tracking it as {key}",
                    tracked.pid,
                    self.active
                );
                self.tracking.insert(key, tracked);
                self.save_tracking();
            }
            self.finish_batches();
            return;
        };
        let name = self.apps[i].program.name.clone();

        match result {
            JobResult::Started { outcome, .. } => match outcome {
                StartOutcome::Started {
                    tracked,
                    elevated,
                    window_handled,
                } => {
                    self.set_state(i, RunState::Running);
                    tracing::debug!("Tracking process {} for {name}", tracked.pid);
                    // The app's current key because its path may have been edited while it was starting
                    self.tracking.insert(self.apps[i].key.clone(), tracked);
                    self.save_tracking();
                    if let Some(b) = batch {
                        self.batches[b].done += 1;
                    }
                    let suffix = if elevated { " (as administrator)" } else { "" };
                    self.activity(Level::Success, format!("Started {name}{suffix}"));
                    if !window_handled {
                        self.activity(
                            Level::Warning,
                            format!("{name}'s window didn't appear in time, so it wasn't sent to the tray"),
                        );
                    }
                }
                StartOutcome::AlreadyRunning => {
                    self.set_state(i, RunState::Running);
                    if let Some(b) = batch {
                        self.batches[b].already += 1;
                    }
                }
                StartOutcome::Failed(reason) => {
                    self.set_state(i, RunState::Failed(reason.clone()));
                    if let Some(b) = batch {
                        self.batches[b].failed += 1;
                    }
                    self.notify(batch, Level::Error, format!("Couldn't start {name}: {reason}"));
                }
            },
            JobResult::Detected(_) => {}
            JobResult::Stopped { survivors, .. } => {
                self.set_state(i, RunState::Stopped);
                if let Some(b) = batch {
                    self.batches[b].done += 1;
                }
                if survivors == 0 {
                    self.tracking.remove(&self.apps[i].key);
                    self.save_tracking();
                    self.activity(Level::Info, format!("Stopped {name}"));
                } else {
                    // Tracking is kept so a later Stop still finds the whole tree
                    tracing::debug!("Keeping process tracking for {name} so a later stop finds the rest");
                    self.activity(
                        Level::Warning,
                        format!(
                            "Couldn't fully stop {name}: {survivors} of its processes kept running \
                             (they may run as administrator)"
                        ),
                    );
                }
            }
        }
        if self.stop_on_exit && self.apps[i].program.stopped_by_stop_all(&self.apps[i].state) {
            tracing::info!("{name} finished starting while irHub is quitting, stopping it");
            self.begin_stop(i, None);
        }
        self.finish_batches();
        self.tick();
    }

    fn finish_batches(&mut self) {
        let (done, open): (Vec<Batch>, Vec<Batch>) =
            self.batches.drain(..).partition(|b| b.pending.is_empty());
        self.batches = open;
        for batch in done {
            if let Some((level, msg)) = batch.summary() {
                self.toast(level, msg);
            }
        }
    }

    // programs

    fn save_program(&mut self, mut program: Program) {
        let existing = self.index(program.id);
        tracing::info!("Saving {}.. New: {}", program.name, existing.is_none());
        if let Some(icon) = program.custom_icon().map(str::to_owned)
            && !Path::new(&icon).starts_with(self.store.images_dir())
        {
            tracing::info!("Copying icon from path: {icon}");
            match self.store.import_image(&icon) {
                Ok(copied) => program.set_custom_icon(Some(copied)),
                Err(e) => {
                    self.toast(
                        Level::Warning,
                        format!("{e}. The app's own icon is used instead."),
                    );
                    program.set_custom_icon(None);
                }
            }
        }
        if program.name.trim().is_empty() {
            program.name = crate::domain::program::default_name_for(&program.file_path);
        }
        program.normalize();
        let name = program.name.clone();
        match existing {
            Some(i) => {
                log_program_changes(&self.apps[i].program, &program);
                let old_key = self.apps[i].key.clone();
                self.apps[i].set_program(program);
                self.move_tracking(&old_key, i);
                self.toast(Level::Success, format!("Saved {name}"));
            }
            None => {
                tracing::info!(
                    "Adding {name} to profile '{}': path: {}, arguments: '{}', window: {:?}",
                    self.active,
                    program.file_path,
                    program.start_arguments,
                    program.window_behaviour()
                );
                self.apps.push(App::new(program, RunState::Stopped));
                self.toast(Level::Success, format!("Added {name}"));
            }
        }
        self.save_programs();
        self.tick();
    }

    fn move_tracking(&mut self, old_key: &str, i: usize) {
        let new_key = &self.apps[i].key;
        if new_key == old_key {
            return;
        }
        let Some(&tracked) = self.tracking.get(old_key) else {
            return;
        };
        tracing::info!(
            "Path of {} changed, tracking process {} under {new_key}",
            self.apps[i].program.name,
            tracked.pid
        );
        self.tracking.insert(new_key.clone(), tracked);
        // Another app with the old path still owns the process too
        if !self.apps.iter().any(|a| a.key == old_key) {
            self.tracking.remove(old_key);
        }
        self.save_tracking();
    }

    fn remove_program(&mut self, id: ProgramId) {
        if let Some(i) = self.index(id) {
            tracing::info!("Deleting {}..", self.apps[i].program.name);
            let app = self.apps.remove(i);
            self.save_programs();
            self.toast(Level::Info, format!("Removed {}", app.program.name));
        }
    }

    fn duplicate_program(&mut self, id: ProgramId) {
        let Some(i) = self.index(id) else { return };
        tracing::info!("Duplicating {}..", self.apps[i].program.name);
        let mut copy = self.apps[i].program.clone();
        copy.id = ProgramId::new();
        copy.name = format!("{} (copy)", copy.name);
        let state = self.apps[i].state.clone();
        let name = copy.name.clone();
        let state = if state.is_busy() { RunState::Stopped } else { state };
        self.apps.insert(i + 1, App::new(copy, state));
        self.save_programs();
        self.toast(Level::Success, format!("Added {name}"));
    }

    fn move_program(&mut self, id: ProgramId, offset: i32) {
        let Some(i) = self.index(id) else { return };
        let target = (i as i64 + i64::from(offset)).clamp(0, self.apps.len() as i64 - 1) as usize;
        if target != i {
            tracing::debug!(
                "Moving {} from position {} to {}",
                self.apps[i].program.name,
                i + 1,
                target + 1
            );
            let app = self.apps.remove(i);
            self.apps.insert(target, app);
            self.save_programs();
        }
    }

    fn import_iracing_manager(&mut self, path: &Path) {
        tracing::info!("Importing apps from iRacing Manager: {}..", path.display());
        let xml = match std::fs::read_to_string(path) {
            Ok(xml) => xml,
            Err(e) => {
                self.toast(Level::Warning, format!("Couldn't read {}: {e}", path.display()));
                return;
            }
        };
        let imported = match parse_iracing_manager(&xml) {
            Ok(list) => list,
            Err(e) => {
                self.toast(
                    Level::Warning,
                    format!("Couldn't import from iRacing Manager: {e}"),
                );
                return;
            }
        };
        let mut known: HashSet<String> = self
            .apps
            .iter()
            .map(|a| tracking_key(&a.program.file_path))
            .collect();
        tracing::info!("Found {} app(s) in iRacing Manager", imported.len());
        let mut added = 0;
        for mut item in imported {
            if !known.insert(tracking_key(&item.program.file_path)) {
                tracing::debug!("Skipping {}: it's already in the profile", item.program.file_path);
                continue;
            }
            tracing::info!("Importing {} ({})", item.program.name, item.program.file_path);
            if let Some(icon) = item.custom_icon.take() {
                match self.store.import_image(&icon) {
                    Ok(copied) => item.program.set_custom_icon(Some(copied)),
                    Err(e) => {
                        tracing::warn!("Custom icon path {icon} is invalid, using the app's own icon: {e}")
                    }
                }
            }
            self.apps.push(App::new(item.program, RunState::Stopped));
            added += 1;
        }
        if added == 0 {
            self.toast(Level::Info, "No new apps found in iRacing Manager");
            return;
        }
        self.save_programs();
        self.toast(
            Level::Success,
            format!("Imported {added} app{} from iRacing Manager", plural(added)),
        );
        self.tick();
    }

    // detected apps

    fn on_detected(&mut self, found: Vec<Detected>) {
        self.detecting = false;
        if found != self.detected {
            let list: Vec<String> = found
                .iter()
                .map(|d| format!("{} ({:?}: {})", d.name, d.source, d.path))
                .collect();
            tracing::info!("Detected {} installed app(s): {}", found.len(), list.join(", "));
            self.detected = found;
        }
    }

    fn visible_detected(&self) -> impl Iterator<Item = &Detected> {
        let show = self.settings.show_detected_apps;
        self.detected.iter().filter(move |d| {
            show && !self.hidden_detected.contains(&d.id)
                && !self.apps.iter().any(|a| d.is_added_as(&a.program))
        })
    }

    fn add_detected(&mut self, id: Option<&str>) {
        let programs: Vec<Program> = self
            .visible_detected()
            .filter(|d| id.is_none_or(|id| d.id == id))
            .map(Detected::to_program)
            .collect();
        if programs.is_empty() {
            tracing::warn!("No detected app to add ({id:?})");
            return;
        }
        let names: Vec<String> = programs.iter().map(|p| p.name.clone()).collect();
        for program in programs {
            tracing::info!(
                "Adding detected app {} to profile '{}': path: {}",
                program.name,
                self.active,
                program.file_path
            );
            self.apps.push(App::new(program, RunState::Stopped));
        }
        self.save_programs();
        let message = match names.as_slice() {
            [one] => format!("Added {one}"),
            all => format!("Added {} apps", all.len()),
        };
        self.toast(Level::Success, message);
        self.tick();
    }

    fn hide_detected(&mut self, id: String) {
        tracing::info!("Hiding detected app '{id}'");
        if self.hidden_detected.insert(id) {
            self.save_hidden_detected();
        }
    }

    fn show_hidden_detected(&mut self) {
        tracing::info!(
            "Showing {} hidden detected app(s) again",
            self.hidden_detected.len()
        );
        self.hidden_detected.clear();
        self.save_hidden_detected();
    }

    fn save_hidden_detected(&self) {
        if let Err(e) = self.store.save_hidden_detected(&self.hidden_detected) {
            self.toast(Level::Error, e.to_string());
        }
    }

    // profiles

    fn refresh_profiles(&mut self) {
        match self.store.list_profiles() {
            Ok(list) => {
                if list.is_empty() {
                    tracing::warn!("No profiles found in profiles directory");
                } else {
                    tracing::info!("Found {} profile(s): {}", list.len(), list.join(", "));
                }
                self.profiles = list;
            }
            Err(e) => self.toast(Level::Error, e.to_string()),
        }
    }

    /// Make sure the active profile exists
    fn ensure_active_profile(&mut self) {
        self.refresh_profiles();
        if !self.active.is_empty() && self.profiles.contains(&self.active) {
            return;
        }
        tracing::info!(
            "Ensuring valid default profile is selected (configured default: '{}')",
            self.settings.default_profile
        );
        let pick = resolve_active_profile(&self.profiles, &self.settings.default_profile);
        if pick.create_default {
            tracing::info!("No profiles exist, creating default profile '{}'", pick.active);
            if let Err(e) = self.store.create_profile(&pick.active, None) {
                self.toast(Level::Error, e.to_string());
            }
            self.refresh_profiles();
        }
        if let Some(default) = pick.new_default {
            tracing::warn!(
                "Configured default profile '{}' doesn't exist, using '{default}' as default profile",
                self.settings.default_profile
            );
            self.settings.default_profile = default;
            self.save_settings();
        }
        self.active.clear();
        self.switch_profile(&pick.active, false);
    }

    fn switch_profile(&mut self, name: &str, announce: bool) {
        if name == self.active {
            tracing::debug!("Profile '{name}' is already active");
            return;
        }
        if self.active.is_empty() {
            tracing::info!("Loading profile '{name}'..");
        } else {
            tracing::info!("Switching from '{}' to '{name}'", self.active);
        }
        let loaded = match self.store.load_programs(name) {
            Ok(l) => l,
            Err(e) => {
                self.toast(Level::Error, e.to_string());
                return;
            }
        };
        if !self.active.is_empty() {
            tracing::debug!(
                "Saving current apps for profile '{}' before switching profile",
                self.active
            );
            self.save_programs();
        }
        if let Some(aside) = &loaded.recovered_from {
            self.toast(
                Level::Warning,
                format!(
                    "The app list of \"{name}\" was damaged and has been reset. A copy is at {}",
                    aside.display()
                ),
            );
        }
        self.active = name.to_owned();
        self.apps = loaded
            .programs
            .into_iter()
            .map(|program| App::new(program, RunState::Stopped))
            .collect();
        tracing::info!("{} app(s) loaded from profile '{name}'", self.apps.len());
        if loaded.needs_save {
            tracing::info!("Upgrading programs.json of profile '{name}' with app ids");
            self.save_programs();
        }
        if announce {
            self.toast(Level::Success, format!("Switched to profile \"{name}\""));
        }
        self.tick();
    }

    fn create_profile(&mut self, name: &str) {
        tracing::info!("Creating profile '{name}'..");
        match self.store.create_profile(name, None) {
            Ok(created) => {
                self.refresh_profiles();
                self.switch_profile(&created, false);
                self.toast(Level::Success, format!("Created profile \"{created}\""));
            }
            Err(e) => self.toast(Level::Warning, e.to_string()),
        }
    }

    fn duplicate_profile(&mut self, name: &str) {
        if name == self.active {
            self.save_programs();
        }
        let copy = copy_name(name, &self.profiles);
        tracing::info!("Duplicating profile '{name}' as '{copy}'..");
        match self.store.create_profile(&copy, Some(name)) {
            Ok(created) => {
                self.refresh_profiles();
                self.toast(Level::Success, format!("Created profile \"{created}\""));
            }
            Err(e) => self.toast(Level::Warning, e.to_string()),
        }
    }

    fn rename_profile(&mut self, from: &str, to: &str) {
        tracing::info!("Renaming profile from '{from}' to '{to}'..");
        if from == self.active {
            self.save_programs();
        }
        match self.store.rename_profile(from, to) {
            Ok(renamed) => {
                if self.active == from {
                    self.active = renamed.clone();
                }
                if self.settings.default_profile == from {
                    self.settings.default_profile = renamed.clone();
                    self.save_settings();
                }
                self.refresh_profiles();
                self.toast(Level::Success, format!("Renamed \"{from}\" to \"{renamed}\""));
            }
            Err(e) => self.toast(Level::Warning, e.to_string()),
        }
    }

    fn delete_profile(&mut self, name: &str) {
        tracing::info!("Deleting profile '{name}'..");
        match self.store.delete_profile(name) {
            Ok(()) => {
                if self.active == name {
                    tracing::info!(
                        "Deleted profile '{name}' was the active profile, switching to default profile"
                    );
                    self.apps.clear();
                    self.active.clear();
                }
                self.ensure_active_profile();
                self.ensure_default_profile();
                self.toast(Level::Success, format!("Deleted profile \"{name}\""));
            }
            Err(e) => self.toast(Level::Warning, e.to_string()),
        }
    }

    fn ensure_default_profile(&mut self) {
        if self.profiles.contains(&self.settings.default_profile) {
            return;
        }
        let pick = resolve_active_profile(&self.profiles, &self.settings.default_profile);
        if let Some(default) = pick.new_default {
            tracing::info!(
                "Default profile '{}' doesn't exist anymore, using '{default}' as default profile",
                self.settings.default_profile
            );
            self.settings.default_profile = default;
            self.save_settings();
        }
    }

    fn set_default_profile(&mut self, name: &str) {
        if !self.profiles.iter().any(|p| p == name) {
            tracing::warn!("Profile '{name}' does not exist, cannot set as default");
            return;
        }
        if self.settings.default_profile == name {
            tracing::debug!("Profile '{name}' is already the default profile");
            return;
        }
        tracing::info!(
            "Setting '{name}' as default profile (was '{}')",
            self.settings.default_profile
        );
        self.settings.default_profile = name.to_owned();
        self.save_settings();
        self.toast(Level::Success, format!("\"{name}\" now opens when irHub starts"));
    }

    // settings

    fn update_settings(&mut self, mut new: Settings) {
        self.settings_updates += 1;
        new.default_profile = self.settings.default_profile.clone();
        new.extra = self.settings.extra.clone();
        log_settings_changes(&self.settings, &new);
        if new.start_with_windows != self.settings.start_with_windows {
            match self.platform.set_autostart(new.start_with_windows) {
                Ok(()) => tracing::info!(
                    "Successfully {} startup with Windows",
                    if new.start_with_windows {
                        "enabled"
                    } else {
                        "disabled"
                    }
                ),
                Err(e) => {
                    self.toast(
                        Level::Error,
                        format!("Couldn't change the Windows startup setting: {e}"),
                    );
                    new.start_with_windows = self.settings.start_with_windows;
                }
            }
        }
        if new.show_detected_apps && !self.settings.show_detected_apps {
            self.last_detect = None;
        }
        self.settings = new;
        self.save_settings();
        self.tick();
    }

    /// Make the OS autostart entry follow the setting and refresh the registered path
    fn sync_autostart(&mut self) {
        let Some(registered) = self.platform.autostart_enabled() else {
            tracing::debug!("Startup with Windows is not supported here");
            return;
        };
        let wanted = self.settings.start_with_windows;
        tracing::info!(
            "Synchronizing Windows startup with StartWithWindows setting: setting={wanted}, registry={registered}"
        );
        if (wanted || registered)
            && let Err(e) = self.platform.set_autostart(wanted)
        {
            tracing::warn!("Failed to synchronize startup with Windows: {e}");
        }
    }

    // persistence

    fn save_programs(&self) {
        if self.active.is_empty() {
            return;
        }
        let programs: Vec<Program> = self.apps.iter().map(|a| a.program.clone()).collect();
        match self.store.save_programs(&self.active, &programs) {
            Ok(()) => tracing::debug!("Saved {} app(s) for profile '{}'", programs.len(), self.active),
            Err(e) => self.toast(Level::Error, e.to_string()),
        }
    }

    fn save_settings(&self) {
        match self.store.save_settings(&self.settings) {
            Ok(()) => tracing::debug!("Saved application settings"),
            Err(e) => self.toast(Level::Error, e.to_string()),
        }
    }

    fn save_tracking(&self) {
        if let Err(e) = self.store.save_tracking(&self.tracking) {
            tracing::warn!("Failed to save process tracking: {e}");
        }
    }
}

fn log_state_change(name: &str, from: &RunState, to: &RunState) {
    tracing::info!("{name} changing state from {from} to {to}");
}

/// Log every field that differs between the stored and the edited program
fn log_program_changes(old: &Program, new: &Program) {
    let name = new.name.as_str();
    let changes: Vec<String> = json_changes(old, new)
        .into_iter()
        .map(|(key, before, after)| {
            let before = before.map_or_else(|| "(none)".to_owned(), |v| v.to_string());
            format!("{key}: {before} -> {after}")
        })
        .collect();
    if changes.is_empty() {
        tracing::info!("No changes to {name}");
    } else {
        tracing::info!("Changed {name}: {}", changes.join(", "));
    }
}

fn log_settings_changes(old: &Settings, new: &Settings) {
    for (key, before, after) in json_changes(old, new) {
        if let Some(before) = before {
            tracing::info!("Setting {key} changed from {before} to {after}");
        }
    }
}

fn json_changes<T: serde::Serialize>(
    old: &T,
    new: &T,
) -> Vec<(String, Option<serde_json::Value>, serde_json::Value)> {
    let (Ok(serde_json::Value::Object(old)), Ok(serde_json::Value::Object(new))) =
        (serde_json::to_value(old), serde_json::to_value(new))
    else {
        return Vec::new();
    };
    new.into_iter()
        .filter(|(key, value)| old.get(key) != Some(value))
        .map(|(key, value)| {
            let before = old.get(&key).cloned();
            (key, before, value)
        })
        .collect()
}

/// Command name without its payload (a saved program would fill a whole line)
fn command_name(cmd: &Command) -> &'static str {
    match cmd {
        Command::Start(_) => "Start",
        Command::Stop(_) => "Stop",
        Command::StartAll => "StartAll",
        Command::StopAll => "StopAll",
        Command::SaveProgram(_) => "SaveProgram",
        Command::RemoveProgram(_) => "RemoveProgram",
        Command::DuplicateProgram(_) => "DuplicateProgram",
        Command::MoveProgram { .. } => "MoveProgram",
        Command::SwitchProfile(_) => "SwitchProfile",
        Command::CreateProfile(_) => "CreateProfile",
        Command::DuplicateProfile(_) => "DuplicateProfile",
        Command::RenameProfile { .. } => "RenameProfile",
        Command::DeleteProfile(_) => "DeleteProfile",
        Command::SetDefaultProfile(_) => "SetDefaultProfile",
        Command::UpdateSettings(_) => "UpdateSettings",
        Command::ImportIracingManager(_) => "ImportIracingManager",
        Command::AddDetected(_) => "AddDetected",
        Command::AddAllDetected => "AddAllDetected",
        Command::HideDetected(_) => "HideDetected",
        Command::ShowHiddenDetected => "ShowHiddenDetected",
        Command::SdkConnected(_) => "SdkConnected",
        Command::WindowVisible(_) => "WindowVisible",
        Command::Shutdown { .. } => "Shutdown",
    }
}

fn is_startable(state: &RunState) -> bool {
    matches!(state, RunState::Stopped | RunState::Failed(_))
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

impl Batch {
    fn new(kind: BatchKind, reason: &'static str, total: usize) -> Self {
        Self {
            kind,
            reason,
            total,
            pending: HashSet::new(),
            done: 0,
            already: 0,
            failed: 0,
            not_found: 0,
        }
    }

    /// Summary toast if anything happened
    fn summary(&self) -> Option<(Level, String)> {
        let prefix = if self.reason.is_empty() {
            String::new()
        } else {
            format!("{}: ", self.reason)
        };
        let (verb, verb_cap) = match self.kind {
            BatchKind::Start => ("started", "Started"),
            BatchKind::Stop => ("stopped", "Stopped"),
        };
        if self.done == 0 && self.failed == 0 && self.not_found == 0 {
            return (self.kind == BatchKind::Start && self.reason.is_empty() && self.already > 0)
                .then(|| (Level::Info, "All apps are already running".to_owned()));
        }
        let lead = if prefix.is_empty() { verb_cap } else { verb };
        let mut parts = Vec::new();
        if self.failed == 0 && self.not_found == 0 {
            parts.push(format!("{lead} {} app{}", self.done, plural(self.done)));
            if self.already > 0 {
                parts.push(format!("{} already running", self.already));
            }
            return Some((Level::Success, format!("{prefix}{}", parts.join(", "))));
        }
        parts.push(format!("{lead} {} of {} apps", self.done, self.total));
        if self.failed > 0 {
            parts.push(format!("{} failed", self.failed));
        }
        if self.not_found > 0 {
            parts.push(format!("{} not found", self.not_found));
        }
        let level = if self.done == 0 {
            Level::Error
        } else {
            Level::Warning
        };
        Some((level, format!("{prefix}{}", parts.join(", "))))
    }
}
