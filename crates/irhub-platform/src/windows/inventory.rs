//! Collect installed apps (Uninstall registry keys, Start Menu and desktop shortcuts, and running processes)

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use irhub_core::detect::{Installed, Inventory, Shortcut, lnk, shortcut_name};
use irhub_core::domain::ProcessSnapshot;
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const UNINSTALL_32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
const MAX_DEPTH: usize = 4;
const MAX_SHORTCUTS: usize = 4000;
const MAX_LINK_SIZE: u64 = 1 << 20;

pub fn collect(snapshot: &ProcessSnapshot, exes: &[String]) -> Inventory {
    Inventory {
        installed: installed(),
        shortcuts: shortcuts(),
        running: running(snapshot, exes),
        env: std::env::vars().map(|(k, v)| (k.to_uppercase(), v)).collect(),
    }
}

fn installed() -> Vec<Installed> {
    let roots: [(&Key, &str); 3] = [
        (LOCAL_MACHINE, UNINSTALL),
        (LOCAL_MACHINE, UNINSTALL_32),
        (CURRENT_USER, UNINSTALL),
    ];
    let mut out = Vec::new();
    for (root, path) in roots {
        let Ok(key) = root.options().read().open(path) else {
            continue;
        };
        let Ok(names) = key.keys() else { continue };
        for name in names {
            let Ok(entry) = key.options().read().open(&name) else {
                continue;
            };
            let value = |v: &str| entry.get_string(v).unwrap_or_default();
            let display_name = value("DisplayName");
            if display_name.trim().is_empty() {
                continue;
            }
            out.push(Installed {
                name: display_name,
                location: value("InstallLocation"),
                icon: value("DisplayIcon"),
            });
        }
    }
    out
}

fn shortcut_dirs() -> Vec<PathBuf> {
    let start_menu = |base: PathBuf| base.join(r"Microsoft\Windows\Start Menu\Programs");
    let env = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let mut dirs = Vec::new();
    dirs.extend(dirs::data_dir().map(start_menu));
    dirs.extend(env("ProgramData").map(start_menu));
    dirs.extend(dirs::desktop_dir());
    dirs.extend(env("PUBLIC").map(|p| p.join("Desktop")));
    dirs
}

fn shortcuts() -> Vec<Shortcut> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for dir in shortcut_dirs() {
        walk(&dir, 0, &mut |path, size| {
            if out.len() >= MAX_SHORTCUTS || size > MAX_LINK_SIZE {
                return;
            }
            let Some(target) = std::fs::read(path).ok().and_then(|data| lnk::target(&data)) else {
                return;
            };
            if seen.insert(target.to_lowercase()) {
                out.push(Shortcut {
                    name: shortcut_name(&path.to_string_lossy()),
                    target,
                });
            }
        });
    }
    out
}

fn walk(dir: &Path, depth: usize, visit: &mut impl FnMut(&Path, u64)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        if kind.is_dir() && depth < MAX_DEPTH {
            walk(&path, depth + 1, visit);
        } else if kind.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
            // On Windows the directory listing already holds the size so this costs no extra file system call
            let Ok(meta) = entry.metadata() else { continue };
            visit(&path, meta.len());
        }
    }
}

fn running(snapshot: &ProcessSnapshot, exes: &[String]) -> Vec<String> {
    let wanted: HashSet<&str> = exes.iter().map(String::as_str).collect();
    let mut paths: HashMap<String, String> = HashMap::new();
    for p in snapshot.processes().iter().filter(|p| wanted.contains(&*p.exe)) {
        if let Some(path) = super::process::image_path(p.pid) {
            paths.entry(path.to_lowercase()).or_insert(path);
        }
    }
    paths.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_installed_programs_without_failing() {
        let list = installed();
        assert!(list.iter().all(|e| !e.name.trim().is_empty()));
    }

    #[test]
    fn finds_the_path_of_a_running_process() {
        let me = std::env::current_exe().unwrap();
        let exe = me.file_name().unwrap().to_string_lossy().to_lowercase();
        let snapshot = crate::OsPlatform::new();
        let snap = irhub_core::ports::Platform::snapshot(&snapshot);
        let paths = running(&snap, &[exe]);
        assert!(
            paths.iter().any(|p| Path::new(p) == me),
            "{me:?} not in {paths:?}"
        );
    }

    #[test]
    fn walks_nested_folders_for_shortcuts() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a").join("b");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("App.LNK"), b"x").unwrap();
        std::fs::write(nested.join("readme.txt"), b"x").unwrap();
        let mut found = Vec::new();
        walk(dir.path(), 0, &mut |p, size| found.push((p.to_path_buf(), size)));
        assert_eq!(found, [(nested.join("App.LNK"), 1)]);
    }
}
