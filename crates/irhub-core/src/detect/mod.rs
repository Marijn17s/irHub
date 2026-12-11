//! Detect installed apps (installed programs, shortcuts, running processes)

pub mod catalog;
pub mod lnk;

use std::collections::HashMap;

pub use catalog::{Catalog, CatalogApp, Recommended, Trigger, Window};

use crate::domain::Program;
use crate::domain::program::{exe_name_of, file_name_of, same_exe_name};

/// Windows installed apps registry
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    pub location: String,
    pub icon: String,
}

/// Start menu or desktop shortcut
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shortcut {
    pub name: String,
    pub target: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inventory {
    pub installed: Vec<Installed>,
    pub shortcuts: Vec<Shortcut>,
    pub running: Vec<String>,
    pub env: HashMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Installed,
    Shortcut,
    KnownPath,
    Running,
}

/// A detected app
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detected {
    pub id: String,
    pub name: String,
    pub path: String,
    pub source: Source,
    pub recommended: Option<Recommended>,
}

impl Detected {
    /// The app as it is added to a profile
    pub fn to_program(&self) -> Program {
        let mut program = Program::from_path(&self.path);
        program.name = self.name.clone();
        if let Some(recommended) = self.recommended {
            recommended.apply(&mut program);
        }
        program.normalize();
        program
    }

    pub fn is_added_as(&self, program: &Program) -> bool {
        same_exe_name(&program.file_path, &self.path)
    }
}

pub fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

struct Matcher<'a> {
    app: &'a CatalogApp,
    names: Vec<String>,
    folder: Option<String>,
}

impl<'a> Matcher<'a> {
    fn new(app: &'a CatalogApp) -> Self {
        Self {
            app,
            names: app.all_names().map(normalize).collect(),
            folder: app.folder.as_ref().map(|f| f.to_lowercase()),
        }
    }

    fn named(&self, normalized: &str) -> bool {
        self.names.iter().any(|n| normalized.starts_with(n.as_str()))
    }

    fn acceptable(&self, c: &Candidate) -> bool {
        let exe = c.exe.as_str();
        if !exe.ends_with(".exe")
            || exe.starts_with("unins")
            || exe.contains("uninstall")
            || exe == "update.exe"
        {
            return false;
        }
        if !self.app.exe.is_empty() && !self.app.has_exe(exe) {
            return false;
        }
        self.folder.as_ref().is_none_or(|f| c.lower.contains(f.as_str()))
    }
}

struct Candidate {
    path: String,
    lower: String,
    exe: String,
}

impl Candidate {
    fn new(path: String) -> Self {
        Self {
            lower: path.to_lowercase(),
            exe: exe_name_of(&path),
            path,
        }
    }
}

pub fn expand_env(s: &str, env: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => match env.get(&after[..end].to_uppercase()) {
                Some(value) => {
                    out.push_str(value);
                    rest = &after[end + 1..];
                }
                None => {
                    out.push('%');
                    rest = after;
                }
            },
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn clean_path(raw: &str, env: &HashMap<String, String>) -> String {
    let mut s = expand_env(raw.trim(), env);
    if let Some(rest) = s.strip_prefix('"') {
        s = rest.split('"').next().unwrap_or_default().to_owned();
    } else if let Some((path, index)) = s.rsplit_once(',')
        && index
            .trim()
            .trim_start_matches('-')
            .chars()
            .all(|c| c.is_ascii_digit())
    {
        s = path.to_owned();
    }
    s.trim().to_owned()
}

fn join(dir: &str, file: &str) -> String {
    format!("{}\\{file}", dir.trim_end_matches(['\\', '/']))
}

pub fn detect(catalog: &Catalog, inventory: &Inventory, exists: impl Fn(&str) -> bool) -> Vec<Detected> {
    let env = &inventory.env;
    let installed: Vec<(String, &Installed)> = inventory
        .installed
        .iter()
        .map(|e| (normalize(&e.name), e))
        .collect();
    let shortcuts: Vec<(String, Candidate)> = inventory
        .shortcuts
        .iter()
        .map(|s| (normalize(&s.name), Candidate::new(clean_path(&s.target, env))))
        .collect();
    let running: Vec<Candidate> = inventory.running.iter().cloned().map(Candidate::new).collect();

    let mut found: Vec<Detected> = catalog
        .apps
        .iter()
        .filter_map(|app| {
            let m = Matcher::new(app);
            let ok = |c: &Candidate| m.acceptable(c) && exists(&c.path);
            let hit = |path: String, source| {
                Some(Detected {
                    id: app.id.clone(),
                    name: app.name.clone(),
                    path,
                    source,
                    recommended: app.recommended().filter(|_| catalog.apply_recommended),
                })
            };

            for (_, entry) in installed.iter().filter(|(name, _)| m.named(name)) {
                let location = clean_path(&entry.location, env);
                let mut candidates = vec![clean_path(&entry.icon, env)];
                if !location.is_empty() {
                    candidates.extend(app.exe.iter().map(|e| join(&location, e)));
                }
                if let Some(c) = candidates.into_iter().map(Candidate::new).find(|c| ok(c)) {
                    return hit(c.path, Source::Installed);
                }
            }
            for (name, target) in &shortcuts {
                let relevant = !app.exe.is_empty() || m.named(name);
                if relevant && ok(target) {
                    return hit(target.path.clone(), Source::Shortcut);
                }
            }
            for path in &app.paths {
                let c = Candidate::new(clean_path(path, env));
                if ok(&c) {
                    return hit(c.path, Source::KnownPath);
                }
            }
            if !app.exe.is_empty()
                && let Some(c) = running.iter().find(|c| m.acceptable(c))
            {
                return hit(c.path.clone(), Source::Running);
            }
            None
        })
        .collect();
    found.sort_by_key(|d| d.name.to_lowercase());
    found
}

/// Display name of a shortcut file
pub fn shortcut_name(file: &str) -> String {
    let name = file_name_of(file);
    name.strip_suffix(".lnk")
        .or_else(|| name.strip_suffix(".LNK"))
        .unwrap_or(name)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        Catalog::parse(
            r#"
[[app]]
id = "simhub"
name = "SimHub"
exe = ["SimHubWPF.exe"]
paths = ['%ProgramFiles(x86)%\SimHub\SimHubWPF.exe']
start = "ui"
stop = "manual"
window = "tray"

[[app]]
id = "jrt"
name = "Joel Real Timing"
exe = ["Timing.exe"]
folder = "Joel Real Timing"

[[app]]
id = "trading-paints"
name = "Trading Paints"

[[app]]
id = "gofast"
name = "GO FAST"
exe = ["GOFast.App.exe"]
"#,
        )
        .unwrap()
    }

    fn env() -> HashMap<String, String> {
        HashMap::from([
            (
                "PROGRAMFILES(X86)".to_owned(),
                r"C:\Program Files (x86)".to_owned(),
            ),
            ("LOCALAPPDATA".to_owned(), r"C:\Users\me\AppData\Local".to_owned()),
        ])
    }

    fn installed(name: &str, location: &str, icon: &str) -> Installed {
        Installed {
            name: name.into(),
            location: location.into(),
            icon: icon.into(),
        }
    }

    fn shortcut(name: &str, target: &str) -> Shortcut {
        Shortcut {
            name: name.into(),
            target: target.into(),
        }
    }

    fn run(inventory: &Inventory, files: &[&str]) -> Vec<(String, String, Source)> {
        detect(&catalog(), inventory, |p| files.contains(&p))
            .into_iter()
            .map(|d| (d.id, d.path, d.source))
            .collect()
    }

    #[test]
    fn finds_exe_in_install_location_and_ignores_namesakes() {
        let inv = Inventory {
            installed: vec![
                installed("SimHub USBD480 1.4.0.0 Screen driver", r"C:\USBD480\", ""),
                installed("SimHub version 9.9.3", r"C:\Program Files (x86)\SimHub\", ""),
            ],
            ..Inventory::default()
        };
        let simhub = r"C:\Program Files (x86)\SimHub\SimHubWPF.exe";
        assert_eq!(
            run(&inv, &[simhub]),
            [("simhub".into(), simhub.into(), Source::Installed)]
        );
    }

    #[test]
    fn uses_the_display_icon_with_env_quotes_and_index() {
        let inv = Inventory {
            installed: vec![installed(
                "GO FAST            ",
                "",
                r#""%LOCALAPPDATA%\GOFast\current\GOFast.App.exe",0"#,
            )],
            env: env(),
            ..Inventory::default()
        };
        let path = r"C:\Users\me\AppData\Local\GOFast\current\GOFast.App.exe";
        assert_eq!(
            run(&inv, &[path]),
            [("gofast".into(), path.into(), Source::Installed)]
        );
    }

    #[test]
    fn apps_without_known_exe_need_a_matching_name() {
        let tp = r"C:\Program Files (x86)\Rhinode LLC\Trading Paints\Trading Paints.exe";
        let inv = Inventory {
            shortcuts: vec![
                shortcut("Some other app", r"C:\Other\Other.exe"),
                shortcut("Uninstall Trading Paints", r"C:\TP\unins000.exe"),
                shortcut("Trading Paints", tp),
            ],
            ..Inventory::default()
        };
        assert_eq!(
            run(&inv, &[tp, r"C:\Other\Other.exe", r"C:\TP\unins000.exe"]),
            [("trading-paints".into(), tp.into(), Source::Shortcut)]
        );
    }

    #[test]
    fn known_exe_is_found_through_any_shortcut_but_folder_must_match() {
        let jrt = r"C:\Joel Real Timing - no CUDA\Timing.exe";
        let inv = Inventory {
            shortcuts: vec![
                shortcut("Stopwatch", r"C:\Tools\Timing.exe"),
                shortcut("JRT Server no CUDA", jrt),
            ],
            ..Inventory::default()
        };
        assert_eq!(
            run(&inv, &[jrt, r"C:\Tools\Timing.exe"]),
            [("jrt".into(), jrt.into(), Source::Shortcut)]
        );
    }

    #[test]
    fn catalog_automation_is_used_only_when_switched_on() {
        let simhub = r"C:\Program Files (x86)\SimHub\SimHubWPF.exe";
        let inv = Inventory {
            env: env(),
            ..Inventory::default()
        };
        let mut catalog = catalog();
        let recommended = |c: &Catalog| detect(c, &inv, |p| p == simhub)[0].recommended;
        assert_eq!(recommended(&catalog), None);
        catalog.apply_recommended = true;
        let expected = Recommended {
            start: Trigger::Ui,
            stop: Trigger::Manual,
            window: Window::Tray,
        };
        assert_eq!(recommended(&catalog), Some(expected));
    }

    #[test]
    fn known_paths_and_running_processes() {
        let simhub = r"C:\Program Files (x86)\SimHub\SimHubWPF.exe";
        let gofast = r"D:\Sim\GOFast\GOFast.App.exe";
        let inv = Inventory {
            running: vec![gofast.into()],
            env: env(),
            ..Inventory::default()
        };
        assert_eq!(
            run(&inv, &[simhub]),
            [
                ("gofast".into(), gofast.into(), Source::Running),
                ("simhub".into(), simhub.into(), Source::KnownPath),
            ]
        );
    }

    #[test]
    fn missing_files_are_not_detected() {
        let inv = Inventory {
            shortcuts: vec![shortcut("SimHub", r"C:\Gone\SimHubWPF.exe")],
            env: env(),
            ..Inventory::default()
        };
        assert!(run(&inv, &[]).is_empty());
    }

    #[test]
    fn detected_program_uses_catalog_defaults() {
        let mut d = Detected {
            id: "simhub".into(),
            name: "SimHub".into(),
            path: r"C:\SimHub\SimHubWPF.exe".into(),
            source: Source::KnownPath,
            recommended: None,
        };
        let p = d.to_program();
        assert_eq!(p.name, "SimHub");
        let new_app = Program::from_path(&d.path);
        assert_eq!(
            (
                p.start_with_iracing_ui,
                p.start_with_iracing_sim,
                p.stop_with_iracing_sim
            ),
            (
                new_app.start_with_iracing_ui,
                new_app.start_with_iracing_sim,
                new_app.stop_with_iracing_sim
            )
        );
        d.recommended = Some(Recommended {
            start: Trigger::Ui,
            stop: Trigger::Manual,
            window: Window::Hidden,
        });
        let p = d.to_program();
        assert!(p.start_with_iracing_ui && !p.start_with_iracing_sim && !p.stop_with_iracing_ui);
        assert_eq!(p.window_behaviour(), crate::domain::WindowBehaviour::StartHidden);
        assert!(d.is_added_as(&Program::from_path(r"D:\Other\SIMHUBWPF.EXE")));
    }

    #[test]
    fn expands_environment_variables() {
        let env = env();
        assert_eq!(
            expand_env(r"%LocalAppData%\x\%UNKNOWN%\100%", &env),
            r"C:\Users\me\AppData\Local\x\%UNKNOWN%\100%"
        );
        assert_eq!(clean_path(r"C:\a\b.exe,-101", &env), r"C:\a\b.exe");
        assert_eq!(clean_path(r"C:\a,b\b.exe", &env), r"C:\a,b\b.exe");
        assert_eq!(shortcut_name(r"C:\x\SimHub.lnk"), "SimHub");
    }
}
