//! Interfaces the engine needs from the outside world. Implemented by `irhub-platform` (OS) and `irhub-sim` (telemetry)

use crate::detect::Inventory;
use crate::domain::{ProcessSnapshot, Tracked};

/// What to execute
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSpec {
    pub path: String,
    pub args: String,
    pub working_dir: String,
    /// Whether to start the app without showing its window
    pub hidden: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Launched {
    pub tracked: Tracked,
    /// Whether the app required administrator rights
    pub elevated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaunchError {
    #[error("the file doesn't exist")]
    NotFound,
    #[error("administrator permission was declined")]
    ElevationCancelled,
    #[error("{0}")]
    Os(String),
    #[error("not supported on this operating system")]
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowAction {
    /// Minimize for apps that support minimize to tray
    Minimize,
    /// Ask the window to close for apps that support close to tray
    Close,
    /// Hide the window
    Hide,
}

/// Operating system services used by the engine
pub trait Platform: Send + Sync + 'static {
    /// All running processes
    fn snapshot(&self) -> ProcessSnapshot;
    fn launch(&self, spec: &LaunchSpec) -> Result<Launched, LaunchError>;
    /// Whether any of `pids` owns a visible top level window
    fn has_visible_window(&self, pids: &[u32]) -> bool;
    /// Applies `action` to the visible top-level windows of `pids` and returns how many were affected
    fn window_action(&self, pids: &[u32], action: WindowAction) -> usize;
    /// Terminates `pid` if it still has creation time `created` (when known) and returns `true` if the process exited
    fn terminate(&self, pid: u32, created: Option<u64>) -> bool;
    fn file_exists(&self, path: &str) -> bool;
    /// Installed programs, shortcuts, and the paths of running processes
    fn inventory(&self, exes: &[String]) -> Inventory;
    /// Enable or disable start at login
    fn set_autostart(&self, enabled: bool) -> Result<(), String>;
    /// Whether start at login is enabled or `None` if unknown
    fn autostart_enabled(&self) -> Option<bool>;
}

/// Control channel to the telemetry thread
pub trait SimLink: Send {
    fn set_sim_running(&self, running: bool);
}

/// A [`SimLink`] that does nothing (tests, or builds without telemetry)
pub struct NoSim;

impl SimLink for NoSim {
    fn set_sim_running(&self, _running: bool) {}
}
