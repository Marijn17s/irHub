//! Engine behaviour against a scripted in-memory OS

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, unbounded};

use super::*;
use crate::domain::program::exe_name_of;
use crate::domain::sim::{IRACING_SIM_EXE, IRACING_UI_EXE};
use crate::domain::{ProcessInfo, ProcessSnapshot, Tracked, WindowBehaviour};
use crate::ports::{LaunchError, LaunchSpec, Launched, NoSim, WindowAction};
use crate::store::tracking_key;

#[derive(Clone, Default)]
struct AppScript {
    fail: Option<LaunchError>,
    crashes: bool,
    helper: Option<&'static str>,
    window_shows: u32,
    respawns_helper: bool,
}

#[derive(Default)]
struct Os {
    procs: Vec<ProcessInfo>,
    clock: u64,
    next_pid: u32,
    files: HashSet<String>,
    scripts: HashMap<String, AppScript>,
    windows: HashMap<u32, u32>, // pid -> remaining shows (visible while > 0)
    launches: Vec<LaunchSpec>,
    terminated: Vec<u32>,
    autostart: bool,
    inventory: crate::detect::Inventory,
    inventory_scans: u32,
}

#[derive(Clone, Default)]
struct FakePlatform(Arc<Mutex<Os>>);

impl FakePlatform {
    fn os(&self) -> std::sync::MutexGuard<'_, Os> {
        self.0.lock().unwrap()
    }
    fn add_file(&self, path: &str, script: AppScript) {
        let mut os = self.os();
        os.files.insert(path.to_owned());
        os.scripts.insert(exe_name_of(path), script);
    }
    fn spawn_process(&self, exe: &str) -> u32 {
        let mut os = self.os();
        os.clock += 1;
        os.next_pid += 1;
        let (pid, created) = (os.next_pid + 1000, os.clock);
        os.procs.push(ProcessInfo {
            pid,
            parent_pid: 1,
            exe: exe.into(),
            created: Some(created),
        });
        pid
    }
    fn kill_named(&self, exe: &str) {
        self.os().procs.retain(|p| *p.exe != *exe);
    }
    fn running(&self, exe: &str) -> bool {
        self.os().procs.iter().any(|p| *p.exe == *exe)
    }
}

impl Platform for FakePlatform {
    fn snapshot(&self) -> ProcessSnapshot {
        ProcessSnapshot::new(self.os().procs.clone())
    }

    fn launch(&self, spec: &LaunchSpec) -> Result<Launched, LaunchError> {
        let mut os = self.os();
        os.launches.push(spec.clone());
        let exe = exe_name_of(&spec.path);
        let script = os.scripts.get(&exe).cloned().unwrap_or_default();
        if let Some(e) = script.fail {
            return Err(e);
        }
        os.clock += 1;
        os.next_pid += 1;
        let (pid, created) = (os.next_pid + 1000, os.clock);
        if !script.crashes {
            os.procs.push(ProcessInfo {
                pid,
                parent_pid: 1,
                exe: exe.as_str().into(),
                created: Some(created),
            });
            if let Some(helper) = script.helper {
                os.clock += 1;
                os.next_pid += 1;
                let (hpid, hcreated) = (os.next_pid + 100, os.clock);
                os.procs.push(ProcessInfo {
                    pid: hpid,
                    parent_pid: pid,
                    exe: helper.into(),
                    created: Some(hcreated),
                });
            }
            if script.window_shows > 0 {
                os.windows.insert(pid, script.window_shows);
            }
        }
        Ok(Launched {
            tracked: Tracked { pid, created },
            elevated: false,
        })
    }

    fn has_visible_window(&self, pids: &[u32]) -> bool {
        let os = self.os();
        pids.iter().any(|p| os.windows.get(p).is_some_and(|n| *n > 0))
    }

    fn window_action(&self, pids: &[u32], _action: WindowAction) -> usize {
        let mut os = self.os();
        let mut n = 0;
        for pid in pids {
            if let Some(shows) = os.windows.get_mut(pid)
                && *shows > 0
            {
                *shows -= 1;
                n += 1;
            }
        }
        n
    }

    fn terminate(&self, pid: u32, _created: Option<u64>) -> bool {
        let mut guard = self.os();
        let os = &mut *guard;
        os.terminated.push(pid);
        let Some(killed) = os.procs.iter().find(|p| p.pid == pid).cloned() else {
            return true;
        };
        os.procs.retain(|p| p.pid != pid);
        let parent = os.procs.iter().find(|p| p.pid == killed.parent_pid).cloned();
        if let Some(parent) = parent
            && os.scripts.get(&*parent.exe).is_some_and(|s| s.respawns_helper)
        {
            os.clock += 1;
            os.next_pid += 1;
            let (hpid, created) = (os.next_pid + 100, os.clock);
            os.procs.push(ProcessInfo {
                pid: hpid,
                parent_pid: parent.pid,
                exe: killed.exe,
                created: Some(created),
            });
        }
        true
    }

    fn file_exists(&self, path: &str) -> bool {
        self.os().files.contains(path)
    }

    fn inventory(&self, _exes: &[String]) -> crate::detect::Inventory {
        let mut os = self.os();
        os.inventory_scans += 1;
        os.inventory.clone()
    }

    fn set_autostart(&self, enabled: bool) -> Result<(), String> {
        self.os().autostart = enabled;
        Ok(())
    }

    fn autostart_enabled(&self) -> Option<bool> {
        Some(self.os().autostart)
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    store: Store,
    os: FakePlatform,
    engine: EngineHandle,
    events: Receiver<Event>,
    last: Option<ViewState>,
    toasts: Vec<Notice>,
}

impl Harness {
    fn new(programs: &[Program]) -> Self {
        Self::with(programs, |_| {})
    }

    fn with(programs: &[Program], setup: impl FnOnce(&FakePlatform)) -> Self {
        Self::start(programs, setup, Timing::fast(), true)
    }

    fn start(
        programs: &[Program],
        setup: impl FnOnce(&FakePlatform),
        timing: Timing,
        window_visible: bool,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store.create_profile("main", None).unwrap();
        store.save_programs("main", programs).unwrap();
        let os = FakePlatform::default();
        for p in programs {
            os.add_file(&p.file_path, AppScript::default());
        }
        setup(&os);
        let (tx, events) = unbounded();
        let (engine, _thread) = spawn(
            Arc::new(os.clone()),
            store.clone(),
            Box::new(NoSim),
            timing,
            move |e| {
                let _ = tx.send(e);
            },
        );
        if window_visible {
            engine.send(Command::WindowVisible(true));
        }
        Self {
            _dir: dir,
            store,
            os,
            engine,
            events,
            last: None,
            toasts: Vec::new(),
        }
    }

    fn wait(&mut self, what: &str, f: impl Fn(&ViewState) -> bool) -> ViewState {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(v) = &self.last
                && f(v)
            {
                return v.clone();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(Event::State(v)) => self.last = Some(Arc::unwrap_or_clone(v)),
                Ok(Event::Toast(n)) => self.toasts.push(n),
                Ok(_) => {}
                Err(_) => panic!("timed out waiting for: {what}; last state: {:#?}", self.last),
            }
        }
    }

    fn wait_toast(&mut self, needle: &str) -> Notice {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(t) = self.toasts.iter().find(|t| t.message.contains(needle)) {
                return t.clone();
            }
            match self
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(Event::State(v)) => self.last = Some(Arc::unwrap_or_clone(v)),
                Ok(Event::Toast(n)) => self.toasts.push(n),
                Ok(_) => {}
                Err(_) => panic!("no toast containing {needle:?}; got {:?}", self.toasts),
            }
        }
    }

    /// Take in every event so far without waiting
    fn drain(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::State(v) => self.last = Some(Arc::unwrap_or_clone(v)),
                Event::Toast(n) => self.toasts.push(n),
                _ => {}
            }
        }
    }

    fn current_state(&mut self, name: &str) -> RunState {
        self.drain();
        let view = self.last.as_ref().expect("a view");
        let app = view
            .apps
            .iter()
            .find(|a| a.program.name == name)
            .expect("app in view");
        app.state.clone()
    }

    fn wait_shutdown(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(Event::ShutdownComplete) => return,
                Ok(_) => {}
                Err(_) => panic!("no ShutdownComplete"),
            }
        }
    }

    fn state_of(&mut self, name: &str, want: RunState) {
        self.wait(&format!("{name} -> {want:?}"), |v| {
            v.apps.iter().any(|a| a.program.name == name && a.state == want)
        });
    }
}

fn app(name: &str) -> Program {
    let mut p = Program::from_path(&format!("C:\\Apps\\{name}\\{name}.exe"));
    p.name = name.into();
    p
}

fn id_of(v: &ViewState, name: &str) -> ProgramId {
    v.apps.iter().find(|a| a.program.name == name).unwrap().program.id
}

#[test]
fn loads_active_profile_and_detects_running_apps() {
    let mut h = Harness::new(&[app("SimHub"), app("CrewChief")]);
    h.os.spawn_process("simhub.exe");
    h.state_of("SimHub", RunState::Running);
    h.state_of("CrewChief", RunState::Stopped);
    assert_eq!(h.last.as_ref().unwrap().active_profile, "main");
}

#[test]
fn start_all_reports_a_summary_and_tracks_processes() {
    let mut missing = app("Gone");
    missing.file_path = r"C:\nowhere\gone.exe".into();
    let mut h = Harness::new(&[app("SimHub"), app("CrewChief")]);
    h.engine.send(Command::SaveProgram(Box::new(missing)));
    h.wait("three apps", |v| v.apps.len() == 3);

    h.engine.send(Command::StartAll);
    let toast = h.wait_toast("Started 2 of 3 apps");
    assert!(toast.message.contains("1 not found"), "{}", toast.message);
    h.state_of("SimHub", RunState::Running);
    h.state_of("Gone", RunState::NotFound);
    assert_eq!(h.store.load_tracking().len(), 2);
    let os = h.os.os();
    let simhub = os
        .launches
        .iter()
        .find(|l| l.path == r"C:\Apps\SimHub\SimHub.exe")
        .expect("SimHub was launched");
    assert_eq!(simhub.working_dir, r"C:\Apps\SimHub");
}

#[test]
fn launch_failure_and_instant_crash_are_reported() {
    let mut h = Harness::with(&[app("Broken"), app("Crashy")], |os| {
        os.add_file(
            r"C:\Apps\Broken\Broken.exe",
            AppScript {
                fail: Some(LaunchError::ElevationCancelled),
                ..Default::default()
            },
        );
        os.add_file(
            r"C:\Apps\Crashy\Crashy.exe",
            AppScript {
                crashes: true,
                ..Default::default()
            },
        );
    });
    let v = h.wait("loaded", |v| v.apps.len() == 2);
    h.engine.send(Command::Start(id_of(&v, "Broken")));
    h.wait_toast("Couldn't start Broken: administrator permission was declined");
    h.engine.send(Command::Start(id_of(&v, "Crashy")));
    h.wait_toast("Couldn't start Crashy: it closed right after starting");
    h.state_of(
        "Crashy",
        RunState::Failed("it closed right after starting".into()),
    );
}

#[test]
fn stop_closes_the_whole_tree_including_helpers() {
    let mut h = Harness::with(&[app("Garage61")], |os| {
        os.add_file(
            r"C:\Apps\Garage61\Garage61.exe",
            AppScript {
                helper: Some("g61-agent.exe"),
                ..Default::default()
            },
        );
    });
    let v = h.wait("loaded", |v| v.apps.len() == 1);
    let id = id_of(&v, "Garage61");
    h.engine.send(Command::Start(id));
    h.state_of("Garage61", RunState::Running);
    assert!(h.os.running("g61-agent.exe"));

    h.engine.send(Command::Stop(id));
    h.state_of("Garage61", RunState::Stopped);
    assert!(!h.os.running("garage61.exe") && !h.os.running("g61-agent.exe"));
    assert!(h.store.load_tracking().is_empty());
}

#[test]
fn stop_kills_parents_first_so_helpers_are_not_respawned() {
    let mut h = Harness::with(&[app("Overlay")], |os| {
        os.add_file(
            r"C:\Apps\Overlay\Overlay.exe",
            AppScript {
                helper: Some("overlay-gpu.exe"),
                respawns_helper: true,
                ..Default::default()
            },
        );
    });
    let v = h.wait("loaded", |v| v.apps.len() == 1);
    let id = id_of(&v, "Overlay");
    h.engine.send(Command::Start(id));
    h.state_of("Overlay", RunState::Running);

    h.engine.send(Command::Stop(id));
    h.state_of("Overlay", RunState::Stopped);
    assert!(!h.os.running("overlay.exe"));
    assert!(!h.os.running("overlay-gpu.exe"), "helper was respawned");
    // Parent first: the helper was never respawned, so exactly two processes were terminated
    let terminated = h.os.os().terminated.clone();
    assert_eq!(terminated.len(), 2, "{terminated:?}");
    // Nothing comes back on later ticks either
    std::thread::sleep(Duration::from_millis(100));
    assert!(!h.os.running("overlay-gpu.exe"));
}

#[test]
fn stop_never_touches_unrelated_processes_with_similar_names() {
    let mut h = Harness::new(&[app("Sim")]);
    h.os.spawn_process("sim.exe");
    let other = h.os.spawn_process("simhub.exe");
    let v = h.wait("running", |v| v.apps[0].state == RunState::Running);
    h.engine.send(Command::Stop(id_of(&v, "Sim")));
    h.state_of("Sim", RunState::Stopped);
    assert!(h.os.running("simhub.exe"));
    assert!(!h.os.os().terminated.contains(&other));
}

#[test]
fn iracing_ui_and_session_drive_automation() {
    let mut ui_app = app("Overlay");
    ui_app.start_with_iracing_ui = true;
    ui_app.stop_with_iracing_ui = true;
    ui_app.start_with_iracing_sim = false;
    ui_app.stop_with_iracing_sim = false;
    let sim_app = app("CrewChief"); // defaults: start/stop with the sim session
    let mut h = Harness::new(&[ui_app, sim_app]);
    h.wait("loaded", |v| v.apps.len() == 2);

    h.os.spawn_process(IRACING_UI_EXE);
    h.state_of("Overlay", RunState::Running);
    h.wait_toast("iRacing UI opened: started 1 app");
    h.state_of("CrewChief", RunState::Stopped);

    h.os.spawn_process(IRACING_SIM_EXE);
    h.engine.send(Command::SdkConnected(true));
    h.state_of("CrewChief", RunState::Running);

    // Closing the sim ends the session even without an SDK event
    h.os.kill_named(IRACING_SIM_EXE);
    h.state_of("CrewChief", RunState::Stopped);
    h.os.kill_named(IRACING_UI_EXE);
    h.state_of("Overlay", RunState::Stopped);
}

#[test]
fn close_to_tray_retries_until_the_window_stays_hidden() {
    let mut p = app("Tuner");
    p.set_window_behaviour(WindowBehaviour::CloseToTray);
    let mut h = Harness::with(&[p], |os| {
        os.add_file(
            r"C:\Apps\Tuner\Tuner.exe",
            AppScript {
                window_shows: 3,
                ..Default::default()
            },
        );
    });
    let v = h.wait("loaded", |v| v.apps.len() == 1);
    h.engine.send(Command::Start(id_of(&v, "Tuner")));
    h.state_of("Tuner", RunState::Running);
    let pid =
        h.os.os()
            .procs
            .iter()
            .find(|p| &*p.exe == "tuner.exe")
            .unwrap()
            .pid;
    assert_eq!(h.os.os().windows.get(&pid), Some(&0), "window closed three times");
}

#[test]
fn start_hidden_is_passed_to_the_os() {
    let mut p = app("Livery");
    p.set_window_behaviour(WindowBehaviour::StartHidden);
    let mut h = Harness::new(&[p]);
    let v = h.wait("loaded", |v| v.apps.len() == 1);
    h.engine.send(Command::Start(id_of(&v, "Livery")));
    h.state_of("Livery", RunState::Running);
    assert!(h.os.os().launches[0].hidden);
}

#[test]
fn profile_management() {
    let mut h = Harness::new(&[app("SimHub")]);
    h.wait("loaded", |v| v.active_profile == "main");

    h.engine.send(Command::DuplicateProfile("main".into()));
    h.wait("copy created", |v| {
        v.profiles.contains(&"main (copy)".to_string())
    });

    h.engine.send(Command::CreateProfile("Endurance".into()));
    let v = h.wait("switched", |v| v.active_profile == "Endurance");
    assert!(v.apps.is_empty());

    h.engine.send(Command::SetDefaultProfile("Endurance".into()));
    h.engine.send(Command::RenameProfile {
        from: "Endurance".into(),
        to: "Night".into(),
    });
    let v = h.wait("renamed", |v| v.active_profile == "Night");
    assert_eq!(v.settings.default_profile, "Night");

    h.engine.send(Command::DeleteProfile("Night".into()));
    let v = h.wait("fell back", |v| !v.profiles.contains(&"Night".to_string()));
    assert_eq!(v.active_profile, "main");
    assert_eq!(v.apps.len(), 1);

    h.engine.send(Command::CreateProfile("main".into()));
    h.wait_toast("already exists");
}

#[test]
fn save_remove_duplicate_and_reorder_programs() {
    let mut h = Harness::new(&[app("A"), app("B")]);
    let v = h.wait("loaded", |v| v.apps.len() == 2);
    let a = id_of(&v, "A");

    h.engine.send(Command::DuplicateProgram(a));
    let v = h.wait("dup", |v| v.apps.len() == 3);
    assert_eq!(v.apps[1].program.name, "A (copy)");

    h.engine.send(Command::MoveProgram { id: a, offset: 5 });
    let v = h.wait("moved", |v| v.apps.last().unwrap().program.id == a);

    h.engine.send(Command::RemoveProgram(id_of(&v, "B")));
    h.wait("removed", |v| v.apps.len() == 2);
    let saved = h.store.load_programs("main").unwrap().programs;
    assert_eq!(
        saved.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        vec!["A (copy)", "A"]
    );
}

#[test]
fn settings_drive_autostart() {
    let mut h = Harness::new(&[]);
    let v = h.wait("loaded", |v| v.active_profile == "main");
    let mut s = v.settings.clone();
    s.start_with_windows = true;
    h.engine.send(Command::UpdateSettings(Box::new(s)));
    h.wait("saved", |v| v.settings.start_with_windows);
    assert!(h.os.os().autostart);
    assert!(h.store.load_settings().start_with_windows);
}

#[test]
fn apps_view_choice_is_saved() {
    let mut h = Harness::new(&[]);
    let v = h.wait("loaded", |v| v.active_profile == "main");
    assert!(!v.settings.apps_as_list, "tiles by default");
    let mut s = v.settings.clone();
    s.apps_as_list = true;
    h.engine.send(Command::UpdateSettings(Box::new(s)));
    h.wait("saved", |v| v.settings.apps_as_list);
    assert!(h.store.load_settings().apps_as_list);
}

#[test]
fn every_settings_update_is_counted_in_the_view() {
    let mut h = Harness::new(&[]);
    let v = h.wait("loaded", |v| v.active_profile == "main");
    assert_eq!(v.settings_updates, 0);
    // Unchanged settings still publish a view so the UI knows the engine has caught up
    h.engine
        .send(Command::UpdateSettings(Box::new(v.settings.clone())));
    let after = h.wait("counted", |v| v.settings_updates == 1);
    assert_eq!(after.settings, v.settings);
}

#[test]
fn shutdown_stops_apps_when_asked() {
    let mut h = Harness::new(&[app("SimHub")]);
    h.os.spawn_process("simhub.exe");
    h.state_of("SimHub", RunState::Running);
    h.engine.send(Command::Shutdown { stop_apps: true });
    h.wait_shutdown();
    assert!(!h.os.running("simhub.exe"));
}

/// An app that waits for its window stays Starting for `Timing::fast().window_timeout`
fn slow_app(name: &str) -> Program {
    let mut p = app(name);
    p.set_window_behaviour(WindowBehaviour::MinimizeToTray);
    p
}

#[test]
fn stop_and_quit_also_stops_apps_that_are_still_starting() {
    let mut h = Harness::new(&[slow_app("SimHub")]);
    let v = h.wait("loaded", |v| v.apps.len() == 1);
    h.engine.send(Command::Start(id_of(&v, "SimHub")));
    h.state_of("SimHub", RunState::Starting);
    h.engine.send(Command::Shutdown { stop_apps: true });
    h.wait_shutdown();
    assert_eq!(h.os.os().launches.len(), 1);
    assert!(!h.os.running("simhub.exe"), "stopped once it had started");
}

#[test]
fn automation_starts_nothing_while_quitting() {
    let mut h = Harness::new(&[slow_app("SimHub"), app("CrewChief")]);
    let v = h.wait("loaded", |v| v.apps.len() == 2);
    h.engine.send(Command::Start(id_of(&v, "SimHub")));
    h.state_of("SimHub", RunState::Starting);
    h.engine.send(Command::Shutdown { stop_apps: false });
    h.engine.send(Command::SdkConnected(true));
    h.wait_shutdown();
    assert!(!h.os.running("crewchief.exe"));
    assert_eq!(h.os.os().launches.len(), 1, "only SimHub was launched");
}

#[test]
fn a_started_process_stays_tracked_when_the_profile_changes_meanwhile() {
    let p = slow_app("Overlay");
    let key = tracking_key(&p.file_path);
    let mut h = Harness::new(&[p]);
    let v = h.wait("loaded", |v| v.apps.len() == 1);
    h.engine.send(Command::Start(id_of(&v, "Overlay")));
    h.state_of("Overlay", RunState::Starting);
    h.engine.send(Command::CreateProfile("Other".into()));
    h.wait("switched", |v| v.active_profile == "Other");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !h.store.load_tracking().contains_key(&key) {
        assert!(Instant::now() < deadline, "the started process wasn't tracked");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn editing_the_path_of_a_running_app_keeps_its_process_tracked() {
    let mut h = Harness::new(&[app("Overlay")]);
    let v = h.wait("loaded", |v| v.apps.len() == 1);
    let id = id_of(&v, "Overlay");
    h.engine.send(Command::Start(id));
    h.state_of("Overlay", RunState::Running);
    let old = tracking_key(&app("Overlay").file_path);
    let tracked = h.store.load_tracking()[&old];

    let mut edited = h.last.as_ref().unwrap().apps[0].program.clone();
    edited.file_path = r"C:\Moved\Overlay\Overlay.exe".into();
    h.os.add_file(&edited.file_path, AppScript::default());
    h.engine.send(Command::SaveProgram(Box::new(edited.clone())));
    h.wait("saved", |v| v.apps[0].program.file_path == edited.file_path);
    let tracking = h.store.load_tracking();
    assert_eq!(tracking.get(&tracking_key(&edited.file_path)), Some(&tracked));
    assert!(!tracking.contains_key(&old));
}

#[test]
fn deleting_the_default_profile_picks_a_new_default() {
    let mut h = Harness::new(&[]);
    h.wait("loaded", |v| v.active_profile == "main");
    h.engine.send(Command::CreateProfile("Night".into()));
    h.wait("created", |v| v.active_profile == "Night");
    h.engine.send(Command::SetDefaultProfile("Night".into()));
    h.engine.send(Command::SwitchProfile("main".into()));
    h.wait("default set", |v| {
        v.active_profile == "main" && v.settings.default_profile == "Night"
    });

    h.engine.send(Command::DeleteProfile("Night".into()));
    let v = h.wait("deleted", |v| v.profiles.len() == 1);
    assert_eq!(v.settings.default_profile, "main");
    assert_eq!(h.store.load_settings().default_profile, "main");
}

#[test]
fn a_settings_update_never_changes_the_default_profile() {
    let mut h = Harness::new(&[]);
    let v = h.wait("loaded", |v| v.active_profile == "main");
    h.engine.send(Command::CreateProfile("Night".into()));
    h.wait("created", |v| v.active_profile == "Night");
    // UI built this from a view older than the SetDefaultProfile it sent first
    let mut stale = v.settings.clone();
    stale.start_minimized = true;
    h.engine.send(Command::SetDefaultProfile("Night".into()));
    h.engine.send(Command::UpdateSettings(Box::new(stale)));
    let v = h.wait("updated", |v| v.settings.start_minimized);
    assert_eq!(v.settings.default_profile, "Night");
}

#[test]
fn imports_from_iracing_manager_without_duplicates() {
    let mut h = Harness::new(&[app("SimHub")]);
    h.wait("loaded", |v| v.apps.len() == 1);
    let xml = h._dir.path().join("settings.xml");
    std::fs::write(
        &xml,
        r#"<S><Programs>
            <Program><FileName>SimHub.exe</FileName><InstallLocation>C:\Apps\SimHub</InstallLocation></Program>
            <Program><DisplayName>Crew Chief</DisplayName><FileName>cc.exe</FileName><InstallLocation>C:\CC</InstallLocation></Program>
        </Programs></S>"#,
    )
    .unwrap();
    h.engine.send(Command::ImportIracingManager(xml));
    h.wait_toast("Imported 1 app from iRacing Manager");
    let v = h.wait("imported", |v| v.apps.len() == 2);
    assert_eq!(v.apps[1].program.name, "Crew Chief");
}

// detected apps

const SIMHUB: &str = r"C:\Program Files (x86)\SimHub\SimHubWPF.exe";
const CREW_CHIEF: &str = r"C:\CC\CrewChiefV4.exe";

fn installed_apps(os: &FakePlatform) {
    let mut guard = os.os();
    let os = &mut *guard;
    os.files.insert(SIMHUB.into());
    os.files.insert(CREW_CHIEF.into());
    os.inventory.installed.push(crate::detect::Installed {
        name: "SimHub version 9.9.3".into(),
        location: r"C:\Program Files (x86)\SimHub\".into(),
        icon: String::new(),
    });
    os.inventory.shortcuts.push(crate::detect::Shortcut {
        name: "CrewChiefV4".into(),
        target: CREW_CHIEF.into(),
    });
}

fn detected_ids(v: &ViewState) -> Vec<&str> {
    v.detected.iter().map(|d| d.id.as_str()).collect()
}

#[test]
fn detected_apps_can_be_added() {
    let mut h = Harness::with(&[], installed_apps);
    let v = h.wait("detection", |v| v.detected.len() == 2);
    assert_eq!(detected_ids(&v), ["crew-chief", "simhub"]);

    h.engine.send(Command::AddDetected("simhub".into()));
    let v = h.wait("simhub added", |v| v.apps.len() == 1);
    let simhub = &v.apps[0].program;
    assert_eq!(
        (simhub.name.as_str(), simhub.file_path.as_str()),
        ("SimHub", SIMHUB)
    );
    let recommended = crate::detect::Catalog::builtin().apply_recommended;
    assert_eq!(
        (simhub.start_with_iracing_ui, simhub.start_with_iracing_sim),
        (recommended, !recommended)
    );
    assert_eq!(detected_ids(&v), ["crew-chief"]);
    h.wait_toast("Added SimHub");

    h.engine.send(Command::AddAllDetected);
    let v = h.wait("all added", |v| v.apps.len() == 2 && v.detected.is_empty());
    assert_eq!(v.apps[1].program.name, "Crew Chief");
    assert_eq!(h.store.load_programs("main").unwrap().programs.len(), 2);

    // Removing an app offers it again
    let id = v.apps[0].program.id;
    h.engine.send(Command::RemoveProgram(id));
    h.wait("simhub offered again", |v| detected_ids(v) == ["simhub"]);
}

#[test]
fn an_app_already_in_the_profile_is_not_offered() {
    let existing = Program::from_path(r"D:\Elsewhere\SimHubWPF.exe");
    let mut h = Harness::with(&[existing], installed_apps);
    let v = h.wait("detection", |v| !v.detected.is_empty());
    assert_eq!(detected_ids(&v), ["crew-chief"]);
}

#[test]
fn hidden_detected_apps_stay_hidden_until_shown_again() {
    let mut h = Harness::with(&[], installed_apps);
    h.wait("detection", |v| v.detected.len() == 2);
    h.engine.send(Command::HideDetected("simhub".into()));
    let v = h.wait("hidden", |v| v.detected.len() == 1);
    assert_eq!(v.hidden_detected, 1);
    assert!(h.store.load_hidden_detected().contains("simhub"));

    h.engine.send(Command::ShowHiddenDetected);
    let v = h.wait("shown again", |v| v.detected.len() == 2);
    assert_eq!(v.hidden_detected, 0);
}

#[test]
fn detected_apps_follow_the_setting_and_new_installs() {
    let mut h = Harness::with(&[], |_| {});
    h.wait("first view", |_| true);
    installed_apps(&h.os);
    h.wait("installed later", |v| v.detected.len() == 2);

    let mut settings = h.last.as_ref().unwrap().settings.clone();
    settings.show_detected_apps = false;
    h.engine.send(Command::UpdateSettings(Box::new(settings.clone())));
    h.wait("switched off", |v| v.detected.is_empty());
    settings.show_detected_apps = true;
    h.engine.send(Command::UpdateSettings(Box::new(settings)));
    h.wait("switched on", |v| v.detected.len() == 2);
}

#[test]
fn installed_apps_are_only_detected_while_the_window_is_shown() {
    let mut h = Harness::start(&[], installed_apps, Timing::fast(), false);
    h.wait("first view", |_| true);
    std::thread::sleep(Duration::from_millis(300)); // 3 detection intervals
    assert_eq!(h.os.os().inventory_scans, 0, "scanned while in the tray");

    h.engine.send(Command::WindowVisible(true));
    h.wait("detected once shown", |v| v.detected.len() == 2);

    h.engine.send(Command::WindowVisible(false));
    std::thread::sleep(Duration::from_millis(50)); // let a scan already running finish
    let scans = h.os.os().inventory_scans;
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.os.os().inventory_scans, scans, "kept scanning after hiding");
}

#[test]
fn files_are_checked_periodically_and_right_away_when_needed() {
    let timing = Timing {
        file_check: Duration::from_secs(3600),
        ..Timing::fast()
    };
    let mut h = Harness::start(&[app("SimHub")], |_| {}, timing, true);
    h.state_of("SimHub", RunState::Stopped);

    // A file that disappears is only noticed by the periodic check
    h.os.os().files.clear();
    std::thread::sleep(Duration::from_millis(200)); // 10 ticks
    assert_eq!(h.current_state("SimHub"), RunState::Stopped);

    // A new app is checked on the next tick
    h.engine.send(Command::SaveProgram(Box::new(app("Gone"))));
    h.state_of("Gone", RunState::NotFound);

    // Starting always checks first
    let id = id_of(h.last.as_ref().unwrap(), "SimHub");
    h.engine.send(Command::Start(id));
    h.state_of("SimHub", RunState::NotFound);

    // An app that closes is checked right away
    h.os.add_file(&app("Tuner").file_path, AppScript::default());
    h.engine.send(Command::SaveProgram(Box::new(app("Tuner"))));
    h.state_of("Tuner", RunState::Stopped);
    h.os.spawn_process("tuner.exe");
    h.state_of("Tuner", RunState::Running);
    h.os.os().files.clear();
    h.os.kill_named("tuner.exe");
    h.state_of("Tuner", RunState::NotFound);
}
