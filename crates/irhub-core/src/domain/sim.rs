//! Known simulator processes

pub const IRACING_UI_EXE: &str = "iracingui.exe";
pub const IRACING_SIM_EXE: &str = "iracingsim64dx11.exe";

pub const PROTECTED_EXES: &[&str] = &[
    IRACING_UI_EXE,
    IRACING_SIM_EXE,
    "iracingservice64.exe",
    "steam.exe",
    "explorer.exe",
];

pub fn is_protected(exe_lower: &str) -> bool {
    PROTECTED_EXES.contains(&exe_lower)
}

/// Live iRacing status as shown in the status strip and used by automation rules
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IracingStatus {
    pub ui_running: bool,
    pub sim_running: bool,
    pub sdk_connected: bool,
}
