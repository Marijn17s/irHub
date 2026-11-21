//! App-specific handling

use crate::domain::program::{file_name_of, parent_of};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchMode {
    Direct,
    /// Squirrel installed apps (`<root>\App.exe` + `<root>\app-x.y.z\App.exe`): launch the newest `app-*` directory
    SquirrelLatestAppDir,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostStart {
    None,
    HideMainWindow,
}

#[derive(Clone, Copy, Debug)]
pub struct AppHandling {
    /// Substring of the executable name this handling applies to
    pub exe_contains: &'static str,
    pub launch: LaunchMode,
    pub post_start: PostStart,
    /// Extra process name prefixes that belong to the app and must be stopped with it (helpers that are not started as children, so tree tracking can't see them)
    pub related_prefixes: &'static [&'static str],
}

impl AppHandling {
    /// Handling for apps without special handling
    pub const DEFAULT: AppHandling = AppHandling {
        exe_contains: "",
        launch: LaunchMode::Direct,
        post_start: PostStart::None,
        related_prefixes: &[],
    };
}

const SPECIAL_HANDLING: &[AppHandling] = &[
    AppHandling {
        exe_contains: "racelab",
        launch: LaunchMode::SquirrelLatestAppDir,
        post_start: PostStart::None,
        related_prefixes: &[],
    },
    AppHandling {
        exe_contains: "1simracing",
        launch: LaunchMode::Direct,
        post_start: PostStart::HideMainWindow,
        related_prefixes: &[],
    },
    AppHandling {
        exe_contains: "garage61",
        launch: LaunchMode::Direct,
        post_start: PostStart::None,
        related_prefixes: &["garage61"],
    },
];

/// The handling for an executable or the default handling
pub fn handling_for(exe_lower: &str) -> &'static AppHandling {
    SPECIAL_HANDLING
        .iter()
        .find(|h| exe_lower.contains(h.exe_contains))
        .unwrap_or(&AppHandling::DEFAULT)
}

/// For a Squirrel stub path, the newest `app-*` directory name among `dir_names`
pub fn newest_squirrel_app_dir<'a>(dir_names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    dir_names
        .into_iter()
        .filter_map(|d| {
            let version = d.strip_prefix("app-")?;
            let parts: Option<Vec<u64>> = version.split('.').map(|p| p.parse().ok()).collect();
            Some((parts?, d))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, d)| d)
}

/// Resolves the file to execute for `file_path` under the app's handling
pub fn resolve_launch_path(file_path: &str, handling: &AppHandling) -> String {
    if handling.launch != LaunchMode::SquirrelLatestAppDir {
        return file_path.to_owned();
    }
    let dir = parent_of(file_path);
    if file_name_of(dir).to_lowercase().starts_with("app-") {
        return file_path.to_owned();
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return file_path.to_owned();
    };
    let names: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    let file = file_name_of(file_path);
    match newest_squirrel_app_dir(names.iter().map(String::as_str)) {
        Some(app_dir) => {
            let candidate = std::path::Path::new(dir).join(app_dir).join(file);
            if candidate.is_file() {
                candidate.to_string_lossy().into_owned()
            } else {
                file_path.to_owned()
            }
        }
        None => file_path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_handling_by_exe_substring() {
        assert_eq!(
            handling_for("racelabapps.exe").launch,
            LaunchMode::SquirrelLatestAppDir
        );
        assert_eq!(
            handling_for("1simracing.exe").post_start,
            PostStart::HideMainWindow
        );
        assert_eq!(
            handling_for("garage61-launcher.exe").related_prefixes,
            &["garage61"]
        );
        assert_eq!(handling_for("simhub.exe").launch, LaunchMode::Direct);
    }

    #[test]
    fn newest_squirrel_dir_uses_numeric_versions() {
        let dirs = ["app-1.9.0", "app-1.10.2", "packages", "app-1.10.10", "app-bad"];
        assert_eq!(newest_squirrel_app_dir(dirs), Some("app-1.10.10"));
        assert_eq!(newest_squirrel_app_dir(["packages"]), None);
    }

    #[test]
    fn squirrel_resolution_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let stub = root.path().join("RacelabApps.exe");
        std::fs::write(&stub, b"").unwrap();
        for v in ["app-2.1.0", "app-2.10.0"] {
            std::fs::create_dir(root.path().join(v)).unwrap();
            std::fs::write(root.path().join(v).join("RacelabApps.exe"), b"").unwrap();
        }
        let resolved = resolve_launch_path(&stub.to_string_lossy(), handling_for("racelabapps.exe"));
        let expected = root.path().join("app-2.10.0").join("RacelabApps.exe");
        assert_eq!(std::path::Path::new(&resolved), expected);
    }
}
