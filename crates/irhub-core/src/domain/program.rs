use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::RunState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProgramId(ulid::Ulid);

impl ProgramId {
    pub fn new() -> Self {
        Self(ulid::Ulid::new())
    }

    pub fn parse(s: &str) -> Option<Self> {
        ulid::Ulid::from_string(s).ok().map(Self)
    }
}

impl Default for ProgramId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for ProgramId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WindowBehaviour {
    #[default]
    Normal,
    StartHidden,
    MinimizeToTray,
    CloseToTray,
}

impl WindowBehaviour {
    pub const ALL: [WindowBehaviour; 4] = [
        WindowBehaviour::Normal,
        WindowBehaviour::StartHidden,
        WindowBehaviour::MinimizeToTray,
        WindowBehaviour::CloseToTray,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|b| *b == self).unwrap_or(0)
    }

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or_default()
    }
}

fn yes() -> bool {
    true
}

/// Managed app
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Program {
    #[serde(default)]
    pub id: ProgramId,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub file_path: String,
    #[serde(default)]
    icon_path: String,
    #[serde(default = "yes")]
    use_executable_icon: bool,
    #[serde(default)]
    pub start_arguments: String,
    #[serde(default)]
    start_hidden: bool,
    #[serde(default)]
    pub start_with_iracing_ui: bool,
    #[serde(default)]
    pub stop_with_iracing_ui: bool,
    #[serde(default = "yes")]
    pub start_with_iracing_sim: bool,
    #[serde(default = "yes")]
    pub stop_with_iracing_sim: bool,
    #[serde(default = "yes")]
    pub include_in_start_all: bool,
    #[serde(default = "yes")]
    pub include_in_stop_all: bool,
    #[serde(default)]
    minimize_to_tray: bool,
    #[serde(default)]
    close_to_tray: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Program {
    fn default() -> Self {
        Self {
            id: ProgramId::new(),
            name: String::new(),
            file_path: String::new(),
            icon_path: String::new(),
            use_executable_icon: true,
            start_arguments: String::new(),
            start_hidden: false,
            start_with_iracing_ui: false,
            stop_with_iracing_ui: false,
            start_with_iracing_sim: true,
            stop_with_iracing_sim: true,
            include_in_start_all: true,
            include_in_stop_all: true,
            minimize_to_tray: false,
            close_to_tray: false,
            extra: Map::new(),
        }
    }
}

impl Program {
    /// New program with name of executable
    pub fn from_path(file_path: &str) -> Self {
        Self {
            name: default_name_for(file_path),
            file_path: file_path.to_owned(),
            ..Self::default()
        }
    }

    pub fn exe_name(&self) -> String {
        exe_name_of(&self.file_path)
    }

    /// Whether Stop all (and quitting with "Stop & quit") stops this app in `state`
    pub fn stopped_by_stop_all(&self, state: &RunState) -> bool {
        self.include_in_stop_all && *state == RunState::Running
    }

    /// Stopped by "Stop & quit": running, or still starting (it's stopped once it has started)
    pub fn stopped_on_quit(&self, state: &RunState) -> bool {
        self.include_in_stop_all && matches!(state, RunState::Running | RunState::Starting)
    }

    pub fn window_behaviour(&self) -> WindowBehaviour {
        if self.minimize_to_tray {
            WindowBehaviour::MinimizeToTray
        } else if self.close_to_tray {
            WindowBehaviour::CloseToTray
        } else if self.start_hidden {
            WindowBehaviour::StartHidden
        } else {
            WindowBehaviour::Normal
        }
    }

    pub fn set_window_behaviour(&mut self, behaviour: WindowBehaviour) {
        self.start_hidden = behaviour == WindowBehaviour::StartHidden;
        self.minimize_to_tray = behaviour == WindowBehaviour::MinimizeToTray;
        self.close_to_tray = behaviour == WindowBehaviour::CloseToTray;
    }

    /// Custom icon file or `None` when using the executable's own icon
    pub fn custom_icon(&self) -> Option<&str> {
        (!self.use_executable_icon && !self.icon_path.is_empty()).then_some(self.icon_path.as_str())
    }

    /// File to take the displayed icon from
    pub fn icon_source(&self) -> &str {
        self.custom_icon().unwrap_or(&self.file_path)
    }

    pub fn set_custom_icon(&mut self, icon_path: Option<String>) {
        match icon_path {
            Some(path) if !path.is_empty() => {
                self.icon_path = path;
                self.use_executable_icon = false;
            }
            _ => {
                self.icon_path = self.file_path.clone();
                self.use_executable_icon = true;
            }
        }
    }

    /// Keep `IconPath` in sync with `FilePath`
    pub fn normalize(&mut self) {
        if self.use_executable_icon || self.icon_path.is_empty() {
            self.icon_path = self.file_path.clone();
            self.use_executable_icon = true;
        }
        self.name = self.name.trim().to_owned();
    }
}

pub fn exe_name_of(path: &str) -> String {
    file_name_of(path).to_lowercase()
}

/// `exe_name_of(a) == exe_name_of(b)` without allocating
pub fn same_exe_name(a: &str, b: &str) -> bool {
    let lower = |path| file_name_of(path).chars().flat_map(char::to_lowercase);
    lower(a).eq(lower(b))
}

pub fn file_name_of(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

pub fn parent_of(path: &str) -> &str {
    match path.rfind(['\\', '/']) {
        Some(i) => &path[..i],
        None => "",
    }
}

pub fn default_name_for(file_path: &str) -> String {
    let file = file_name_of(file_path);
    Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_booleans_map_to_one_behaviour() {
        let mut p = Program::default();
        assert_eq!(p.window_behaviour(), WindowBehaviour::Normal);
        p.set_window_behaviour(WindowBehaviour::CloseToTray);
        assert_eq!(p.window_behaviour(), WindowBehaviour::CloseToTray);
        p.set_window_behaviour(WindowBehaviour::StartHidden);
        assert_eq!(p.window_behaviour(), WindowBehaviour::StartHidden);
        assert!(!p.close_to_tray && !p.minimize_to_tray);
    }

    #[test]
    fn invalid_legacy_combination_resolves_with_1x_precedence() {
        let p: Program =
            serde_json::from_str(r#"{"StartHidden": true, "MinimizeToTray": true, "CloseToTray": true}"#)
                .unwrap();
        assert_eq!(p.window_behaviour(), WindowBehaviour::MinimizeToTray);
    }

    #[test]
    fn names_and_exe_from_windows_paths() {
        let p = Program::from_path(r"C:\Program Files\SimHub\SimHubWPF.exe");
        assert_eq!(p.name, "SimHubWPF");
        assert_eq!(p.exe_name(), "simhubwpf.exe");
        assert_eq!(parent_of(&p.file_path), r"C:\Program Files\SimHub");
    }

    #[test]
    fn same_exe_name_ignores_folder_and_case() {
        assert!(same_exe_name(r"C:\A\SimHubWPF.exe", "d:/b/simhubwpf.EXE"));
        assert!(same_exe_name("ÄPP.exe", r"C:\äpp.exe"));
        assert!(!same_exe_name(r"C:\A\SimHub.exe", r"C:\A\SimHubWPF.exe"));
        assert!(!same_exe_name(r"C:\A\app.exe", r"C:\A\app.exe2"));
    }

    #[test]
    fn icon_source_falls_back_to_executable() {
        let mut p = Program::from_path(r"C:\a\b.exe");
        assert_eq!(p.icon_source(), r"C:\a\b.exe");
        p.set_custom_icon(Some(r"C:\icons\b.png".into()));
        assert_eq!(p.icon_source(), r"C:\icons\b.png");
        p.set_custom_icon(None);
        assert_eq!(p.custom_icon(), None);
    }
}
