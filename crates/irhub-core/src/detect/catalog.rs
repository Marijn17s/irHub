//! The apps to auto detect

use std::sync::OnceLock;

use serde::Deserialize;

use crate::domain::{Program, WindowBehaviour};

const BUILTIN: &str = include_str!("../../catalog/apps.toml");

/// When to start or stop an app
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trigger {
    Session,
    Ui,
    Manual,
}

/// What to do with the app window on startup
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Window {
    #[default]
    Normal,
    Hidden,
    Minimize,
    Tray,
}

impl From<Window> for WindowBehaviour {
    fn from(window: Window) -> Self {
        match window {
            Window::Normal => WindowBehaviour::Normal,
            Window::Hidden => WindowBehaviour::StartHidden,
            Window::Minimize => WindowBehaviour::MinimizeToTray,
            Window::Tray => WindowBehaviour::CloseToTray,
        }
    }
}

/// The settings the catalog recommends for an app
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recommended {
    pub start: Trigger,
    pub stop: Trigger,
    pub window: Window,
}

impl Recommended {
    pub fn apply(self, program: &mut Program) {
        program.start_with_iracing_ui = self.start == Trigger::Ui;
        program.start_with_iracing_sim = self.start == Trigger::Session;
        program.stop_with_iracing_ui = self.stop == Trigger::Ui;
        program.stop_with_iracing_sim = self.stop == Trigger::Session;
        program.set_window_behaviour(self.window.into());
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogApp {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub exe: Vec<String>,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub start: Option<Trigger>,
    #[serde(default)]
    pub stop: Option<Trigger>,
    #[serde(default)]
    pub window: Option<Window>,
}

impl CatalogApp {
    pub fn all_names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str()).chain(self.names.iter().map(String::as_str))
    }

    pub fn has_exe(&self, exe_lower: &str) -> bool {
        self.exe.iter().any(|e| e.eq_ignore_ascii_case(exe_lower))
    }

    /// Recommended settings for app
    pub fn recommended(&self) -> Option<Recommended> {
        Some(Recommended {
            start: self.start?,
            stop: self.stop?,
            window: self.window.unwrap_or_default(),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    /// Whether apps added from the detected list get their recommended settings (otherwise the "Add app" defaults)
    #[serde(default)]
    pub apply_recommended: bool,
    #[serde(default, rename = "app")]
    pub apps: Vec<CatalogApp>,
}

impl Catalog {
    pub fn parse(toml_text: &str) -> Result<Self, String> {
        let catalog: Catalog = toml::from_str(toml_text).map_err(|e| e.to_string())?;
        catalog.validate()?;
        Ok(catalog)
    }

    pub fn builtin() -> &'static Catalog {
        static CATALOG: OnceLock<Catalog> = OnceLock::new();
        CATALOG.get_or_init(|| {
            Catalog::parse(BUILTIN).unwrap_or_else(|e| {
                tracing::error!("The built-in app catalog is invalid: {e}");
                Catalog::default()
            })
        })
    }

    pub fn get(&self, id: &str) -> Option<&CatalogApp> {
        self.apps.iter().find(|a| a.id == id)
    }

    pub fn exe_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .apps
            .iter()
            .flat_map(|a| a.exe.iter().map(|e| e.to_lowercase()))
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn validate(&self) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        for app in &self.apps {
            if app.id.is_empty() || app.name.trim().is_empty() {
                return Err("every app needs an id and a name".into());
            }
            if !ids.insert(app.id.as_str()) {
                return Err(format!("duplicate id \"{}\"", app.id));
            }
            if let Some(exe) = app.exe.iter().find(|e| !e.to_lowercase().ends_with(".exe")) {
                return Err(format!("{}: \"{exe}\" isn't an .exe", app.id));
            }
            if app.all_names().any(|n| super::normalize(n).len() < 3) {
                return Err(format!("{}: names need at least 3 letters or digits", app.id));
            }
            if app.start.is_some() != app.stop.is_some() || (app.window.is_some() && app.start.is_none()) {
                return Err(format!(
                    "{}: set both `start` and `stop` (and `window` only with them)",
                    app.id
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalog_is_valid() {
        let catalog = Catalog::parse(BUILTIN).unwrap();
        assert!(catalog.apps.len() >= 19);

        let missing: Vec<&str> = catalog
            .apps
            .iter()
            .filter(|a| a.recommended().is_none())
            .map(|a| a.id.as_str())
            .collect();
        assert!(missing.is_empty(), "no `start`/`stop` for {missing:?}");
        for id in [
            "itelemetry",
            "crew-chief",
            "irsidekick-livery",
            "trading-paints",
            "garage61",
            "racelab",
            "ioverlay",
            "track-titan",
            "gofast",
            "vrs-directforce",
            "simucube-tuner",
            "gsi-simos",
            "simhub",
            "kapps",
            "edge-overlays",
            "jrt",
            "marvins-aira",
            "coach-dave-delta",
        ] {
            assert!(catalog.get(id).is_some(), "{id} is missing");
        }
    }

    #[test]
    fn rejects_bad_entries() {
        let dup = "[[app]]\nid = \"a\"\nname = \"Alpha\"\n[[app]]\nid = \"a\"\nname = \"Beta\"\n";
        assert!(Catalog::parse(dup).unwrap_err().contains("duplicate"));
        let exe = "[[app]]\nid = \"a\"\nname = \"Alpha\"\nexe = [\"alpha.bat\"]\n";
        assert!(Catalog::parse(exe).is_err());
        let unknown = "[[app]]\nid = \"a\"\nname = \"Alpha\"\ncolour = \"red\"\n";
        assert!(Catalog::parse(unknown).is_err());
        let half = "[[app]]\nid = \"a\"\nname = \"Alpha\"\nstart = \"ui\"\n";
        assert!(Catalog::parse(half).unwrap_err().contains("`stop`"));
    }

    #[test]
    fn recommended_sets_triggers_and_window() {
        let mut p = Program::default();
        Recommended {
            start: Trigger::Ui,
            stop: Trigger::Manual,
            window: Window::Tray,
        }
        .apply(&mut p);
        assert!(p.start_with_iracing_ui && !p.start_with_iracing_sim);
        assert!(!p.stop_with_iracing_ui && !p.stop_with_iracing_sim);
        assert_eq!(p.window_behaviour(), WindowBehaviour::CloseToTray);
        Recommended {
            start: Trigger::Session,
            stop: Trigger::Session,
            window: Window::Normal,
        }
        .apply(&mut p);
        assert!(!p.start_with_iracing_ui && p.start_with_iracing_sim && p.stop_with_iracing_sim);
        assert_eq!(p.window_behaviour(), WindowBehaviour::Normal);
    }
}
