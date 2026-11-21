//! Placeholder for Linux if iRacing ever supports it

use irhub_core::detect::Inventory;
use irhub_core::domain::ProcessSnapshot;
use irhub_core::ports::{LaunchError, LaunchSpec, Launched, Platform, WindowAction};

use crate::RgbaImage;

#[derive(Default)]
pub struct OsPlatform;

impl OsPlatform {
    pub fn new() -> Self {
        Self
    }
}

impl Platform for OsPlatform {
    fn snapshot(&self) -> ProcessSnapshot {
        ProcessSnapshot::default()
    }
    fn launch(&self, _spec: &LaunchSpec) -> Result<Launched, LaunchError> {
        Err(LaunchError::Unsupported)
    }
    fn has_visible_window(&self, _pids: &[u32]) -> bool {
        false
    }
    fn window_action(&self, _pids: &[u32], _action: WindowAction) -> usize {
        0
    }
    fn terminate(&self, _pid: u32, _created: Option<u64>) -> bool {
        false
    }
    fn file_exists(&self, path: &str) -> bool {
        std::path::Path::new(path).is_file()
    }
    fn inventory(&self, _exes: &[String]) -> Inventory {
        Inventory::default()
    }
    fn set_autostart(&self, enabled: bool) -> Result<(), String> {
        crate::autostart::set_enabled(enabled)
    }
    fn autostart_enabled(&self) -> Option<bool> {
        crate::autostart::is_enabled()
    }
}

pub struct SingleInstance;

impl SingleInstance {
    pub fn acquire(_scope: &str) -> Option<Self> {
        Some(Self)
    }
}

pub fn file_icon(_path: &str, _size: u32) -> Option<RgbaImage> {
    None
}

pub fn bring_to_front(_hwnd: isize) {}

pub fn allow_any_foreground() {}

pub fn trim_memory() {}
