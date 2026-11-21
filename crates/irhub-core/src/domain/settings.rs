use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const DEFAULT_PROFILE_NAME: &str = "default profile";

fn yes() -> bool {
    true
}

fn default_profile() -> String {
    DEFAULT_PROFILE_NAME.to_owned()
}

/// App settings
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Settings {
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default)]
    pub start_with_windows: bool,
    #[serde(default = "yes")]
    pub enable_global_hotkey: bool,
    #[serde(default = "default_profile")]
    pub default_profile: String,
    #[serde(default = "yes")]
    pub minimize_to_tray: bool,
    #[serde(default)]
    pub close_to_tray: bool,
    #[serde(default)]
    pub apps_as_list: bool,
    #[serde(default = "yes")]
    pub show_detected_apps: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beta_updates: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            start_minimized: false,
            start_with_windows: false,
            enable_global_hotkey: true,
            default_profile: default_profile(),
            minimize_to_tray: true,
            close_to_tray: false,
            apps_as_list: false,
            show_detected_apps: true,
            beta_updates: None,
            extra: Map::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_object_gives_defaults() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn beta_updates_is_only_saved_once_chosen() {
        let out = serde_json::to_string(&Settings::default()).unwrap();
        assert!(!out.contains("BetaUpdates"), "unset follows the installed build");
        let chosen = Settings {
            beta_updates: Some(false),
            ..Settings::default()
        };
        let back: Settings = serde_json::from_str(&serde_json::to_string(&chosen).unwrap()).unwrap();
        assert_eq!(back.beta_updates, Some(false));
    }

    #[test]
    fn unknown_fields_survive_round_trip() {
        let json = r#"{"StartMinimized":true,"SetupSyncSettings":{"Enabled":true}}"#;
        let s: Settings = serde_json::from_str(json).unwrap();
        assert!(s.start_minimized);
        let out = serde_json::to_string(&s).unwrap();
        assert!(out.contains("SetupSyncSettings"));
    }
}
