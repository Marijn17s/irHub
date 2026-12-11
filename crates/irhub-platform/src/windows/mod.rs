//! Windows implementation on top of the `windows` crate

mod icon;
mod instance;
mod inventory;
mod launch;
mod process;
mod window;

use std::sync::Mutex;

use irhub_core::detect::Inventory;
use irhub_core::domain::ProcessSnapshot;
use irhub_core::ports::{LaunchError, LaunchSpec, Launched, Platform, WindowAction};

pub use icon::file_icon;
pub use instance::SingleInstance;
pub use window::{allow_any_foreground, bring_to_front};

pub fn trim_memory() {
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    let out = (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>();
    // SAFETY: `out` points to a live PROCESS_MEMORY_COUNTERS_EX and `cb` is its size, which the call accepts
    match unsafe { GetProcessMemoryInfo(GetCurrentProcess(), out, counters.cb) } {
        Ok(()) => tracing::debug!(
            "Trimming memory: {:.1} MB committed, {:.1} MB in RAM",
            counters.PrivateUsage as f64 / 1_048_576.0,
            counters.WorkingSetSize as f64 / 1_048_576.0
        ),
        Err(e) => tracing::debug!("Trimming memory (usage unavailable: {e})"),
    }
    // SAFETY: no pointers are passed; `usize::MAX` for both sizes is the documented way to trim the working set
    if let Err(e) = unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) } {
        tracing::debug!("Failed to trim memory: {e}");
    }
}

/// UTF-16, NUL-terminated copy of `s` for Win32 calls
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[derive(Default)]
pub struct OsPlatform {
    list_cache: Mutex<process::ListCache>,
}

impl OsPlatform {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Platform for OsPlatform {
    fn snapshot(&self) -> ProcessSnapshot {
        let procs = {
            let mut cache = self.list_cache.lock().unwrap_or_else(|p| p.into_inner());
            process::list(&mut cache)
        };
        ProcessSnapshot::new(procs)
    }

    fn launch(&self, spec: &LaunchSpec) -> Result<Launched, LaunchError> {
        launch::launch(spec)
    }

    fn has_visible_window(&self, pids: &[u32]) -> bool {
        !window::main_windows(pids).is_empty()
    }

    fn window_action(&self, pids: &[u32], action: WindowAction) -> usize {
        window::apply(&window::main_windows(pids), action)
    }
    fn terminate(&self, pid: u32, created: Option<u64>) -> bool {
        process::terminate(pid, created)
    }

    fn file_exists(&self, path: &str) -> bool {
        !path.is_empty() && std::path::Path::new(path).is_file()
    }

    fn inventory(&self, exes: &[String]) -> Inventory {
        inventory::collect(&self.snapshot(), exes)
    }

    fn set_autostart(&self, enabled: bool) -> Result<(), String> {
        crate::autostart::set_enabled(enabled)
    }

    fn autostart_enabled(&self) -> Option<bool> {
        crate::autostart::is_enabled()
    }
}
