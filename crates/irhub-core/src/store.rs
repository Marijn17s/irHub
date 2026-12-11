//! Persistence in the data folder (`Documents\irHub`)

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::domain::profile::{ProfileNameError, same_profile_name, validate_profile_name};
use crate::domain::program::{Program, file_name_of};
use crate::domain::{DEFAULT_PROFILE_NAME, Settings, Tracked};

const PROGRAMS_FILE: &str = "programs.json";

/// A failed store operation
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    InvalidName(#[from] ProfileNameError),
    #[error("A profile named \"{0}\" already exists.")]
    ProfileExists(String),
    #[error("Profile \"{0}\" doesn't exist.")]
    ProfileNotFound(String),
    #[error("Couldn't {action}: {source}")]
    Io {
        action: String,
        #[source]
        source: io::Error,
    },
}

fn io_err(action: impl Into<String>) -> impl FnOnce(io::Error) -> StoreError {
    move |source| StoreError::Io {
        action: action.into(),
        source,
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

/// `state\detected-apps.json`
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HiddenDetected {
    #[serde(default)]
    hidden: BTreeSet<String>,
}

/// Programs loaded from a profile and whether the file had to be recovered
#[derive(Debug, Default)]
pub struct LoadedPrograms {
    pub programs: Vec<Program>,
    /// The file was unreadable JSON and was moved aside
    pub recovered_from: Option<PathBuf>,
    pub needs_save: bool,
}

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// Open the data folder (and if needed create it) and migrate from v1
    pub fn open(root: impl Into<PathBuf>) -> StoreResult<Self> {
        let store = Self { root: root.into() };
        for dir in [
            store.root.clone(),
            store.profiles_dir(),
            store.logs_dir(),
            store.images_dir(),
            store.state_dir(),
        ] {
            fs::create_dir_all(&dir).map_err(io_err(format!("create {}", dir.display())))?;
        }
        store.migrate_root_programs()?;
        for profile in store.list_profiles()? {
            let file = store.programs_file(&profile);
            if !file.exists() {
                tracing::info!("Creating missing programs.json for profile: {profile}");
                write_atomic(&file, b"[]").map_err(io_err(format!("create {}", file.display())))?;
            }
        }
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn profiles_dir(&self) -> PathBuf {
        self.root.join("profiles")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn images_dir(&self) -> PathBuf {
        self.root.join("resources").join("images")
    }
    pub fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }
    fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    fn tracking_file(&self) -> PathBuf {
        self.state_dir().join("processes.json")
    }
    fn hidden_detected_file(&self) -> PathBuf {
        self.state_dir().join("detected-apps.json")
    }
    fn profile_dir(&self, profile: &str) -> PathBuf {
        self.profiles_dir().join(profile)
    }
    fn programs_file(&self, profile: &str) -> PathBuf {
        self.profile_dir(profile).join(PROGRAMS_FILE)
    }

    fn migrate_root_programs(&self) -> StoreResult<()> {
        let legacy = self.root.join(PROGRAMS_FILE);
        if !legacy.is_file() {
            return Ok(());
        }
        let target_dir = self.profile_dir(DEFAULT_PROFILE_NAME);
        fs::create_dir_all(&target_dir).map_err(io_err("create the default profile"))?;
        let target = target_dir.join(PROGRAMS_FILE);
        tracing::info!(
            "Migrating legacy {} into profile '{DEFAULT_PROFILE_NAME}'..",
            legacy.display()
        );
        if target.is_file() {
            let backup = target_dir.join("programs.before-migration.json");
            tracing::info!("Backing up existing {} to {}", target.display(), backup.display());
            fs::copy(&target, backup).map_err(io_err("back up the default profile"))?;
        }
        fs::copy(&legacy, &target).map_err(io_err("migrate programs.json"))?;
        fs::remove_file(&legacy).map_err(io_err("remove the old programs.json"))?;
        tracing::info!("Migrated legacy programs.json into profile '{DEFAULT_PROFILE_NAME}'");
        Ok(())
    }

    // settings

    /// Load settings or defaults if the file is missing or unreadable
    pub fn load_settings(&self) -> Settings {
        match read_json::<Settings>(&self.settings_file()) {
            Ok(Some(s)) => s,
            Ok(None) => Settings::default(),
            Err(e) => {
                tracing::warn!(
                    "settings.json is unreadable, using defaults (copy saved as settings.corrupt.json): {e}"
                );
                let _ = fs::copy(self.settings_file(), self.root.join("settings.corrupt.json"));
                Settings::default()
            }
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> StoreResult<()> {
        write_json(&self.settings_file(), settings).map_err(io_err("save settings"))
    }

    // profiles

    /// Profile names sorted case insensitive
    pub fn list_profiles(&self) -> StoreResult<Vec<String>> {
        let entries = fs::read_dir(self.profiles_dir()).map_err(io_err("read the profiles folder"))?;
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        Ok(names)
    }

    fn find_profile(&self, name: &str) -> StoreResult<Option<String>> {
        Ok(self
            .list_profiles()?
            .into_iter()
            .find(|p| same_profile_name(p, name)))
    }

    pub fn profile_exists(&self, name: &str) -> bool {
        self.profile_dir(name).is_dir()
    }

    /// Creates an empty profile or a copy of `copy_from` and returns the final name
    pub fn create_profile(&self, name: &str, copy_from: Option<&str>) -> StoreResult<String> {
        let name = validate_profile_name(name)?;
        if let Some(existing) = self.find_profile(&name)? {
            return Err(StoreError::ProfileExists(existing));
        }
        let dir = self.profile_dir(&name);
        if dir.exists() {
            return Err(StoreError::ProfileExists(name));
        }
        match copy_from {
            Some(source) => {
                let src = self.profile_dir(source);
                if !src.is_dir() {
                    return Err(StoreError::ProfileNotFound(source.to_owned()));
                }
                copy_dir(&src, &dir).map_err(io_err(format!("copy profile \"{source}\"")))?;
                if !dir.join(PROGRAMS_FILE).exists() {
                    write_atomic(&dir.join(PROGRAMS_FILE), b"[]").map_err(io_err("create programs.json"))?;
                }
            }
            None => {
                fs::create_dir(&dir).map_err(|e| match e.kind() {
                    io::ErrorKind::AlreadyExists => StoreError::ProfileExists(name.clone()),
                    _ => io_err(format!("create profile \"{name}\""))(e),
                })?;
                write_atomic(&dir.join(PROGRAMS_FILE), b"[]").map_err(io_err("create programs.json"))?;
            }
        }
        Ok(name)
    }

    pub fn rename_profile(&self, old: &str, new: &str) -> StoreResult<String> {
        let new = validate_profile_name(new)?;
        if !self.profile_exists(old) {
            return Err(StoreError::ProfileNotFound(old.to_owned()));
        }
        let case_only = same_profile_name(old, &new);
        if !case_only && let Some(existing) = self.find_profile(&new)? {
            return Err(StoreError::ProfileExists(existing));
        }
        let (from, to) = (self.profile_dir(old), self.profile_dir(&new));
        if case_only {
            let tmp = self.profiles_dir().join(format!(".rename-{}", ulid::Ulid::new()));
            fs::rename(&from, &tmp).map_err(io_err("rename the profile"))?;
            fs::rename(&tmp, &to).map_err(io_err("rename the profile"))?;
        } else {
            fs::rename(&from, &to).map_err(io_err("rename the profile"))?;
        }
        Ok(new)
    }

    pub fn delete_profile(&self, name: &str) -> StoreResult<()> {
        let dir = self.profile_dir(name);
        if !dir.is_dir() {
            return Err(StoreError::ProfileNotFound(name.to_owned()));
        }
        fs::remove_dir_all(dir).map_err(io_err(format!("delete profile \"{name}\"")))
    }

    // programs

    /// Load programs from a profile or returns an empty list if the file is missing or unreadable
    pub fn load_programs(&self, profile: &str) -> StoreResult<LoadedPrograms> {
        let file = self.programs_file(profile);
        if !self.profile_exists(profile) {
            return Err(StoreError::ProfileNotFound(profile.to_owned()));
        }
        let raw = match fs::read(&file) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                tracing::warn!("programs.json not found for profile '{profile}', using an empty app list");
                return Ok(LoadedPrograms::default());
            }
            Err(e) => return Err(io_err(format!("read {}", file.display()))(e)),
        };
        let has_ids = String::from_utf8_lossy(&raw).contains("\"Id\"");
        match serde_json::from_slice::<Vec<Program>>(strip_bom(&raw)) {
            Ok(mut programs) => {
                programs.iter_mut().for_each(Program::normalize);
                let needs_save = !has_ids && !programs.is_empty();
                Ok(LoadedPrograms {
                    programs,
                    recovered_from: None,
                    needs_save,
                })
            }
            Err(e) => {
                let aside = file.with_file_name(format!("programs.corrupt-{}.json", unix_now()));
                tracing::warn!(
                    "Invalid JSON in programs.json for profile '{profile}', moving it to {} and \
                     starting with an empty app list: {e}",
                    aside.display()
                );
                fs::rename(&file, &aside).map_err(io_err("move the unreadable programs.json aside"))?;
                write_atomic(&file, b"[]").map_err(io_err("recreate programs.json"))?;
                Ok(LoadedPrograms {
                    programs: Vec::new(),
                    recovered_from: Some(aside),
                    needs_save: false,
                })
            }
        }
    }

    /// Save programs to a profile
    pub fn save_programs(&self, profile: &str, programs: &[Program]) -> StoreResult<()> {
        let file = self.programs_file(profile);
        write_json(&file, &programs).map_err(io_err(format!("save the apps of \"{profile}\"")))
    }

    /// Copy a custom icon into `resources/images` so moving the original doesn't break it
    pub fn import_image(&self, source: &str) -> StoreResult<String> {
        let src = Path::new(source);
        if src.starts_with(self.images_dir()) {
            return Ok(source.to_owned());
        }
        let name = file_name_of(source);
        let mut dest = self.images_dir().join(name);
        if dest.exists() && !same_file_contents(src, &dest) {
            let stem = Path::new(name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("icon");
            let ext = Path::new(name)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("png");
            dest = self.images_dir().join(format!("{stem}-{}.{ext}", unix_now()));
        }
        fs::copy(src, &dest).map_err(io_err("copy the icon"))?;
        Ok(dest.to_string_lossy().into_owned())
    }

    // process tracking

    /// Apps started earlier, keyed by executable path
    pub fn load_tracking(&self) -> HashMap<String, Tracked> {
        read_json(&self.tracking_file())
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    /// Save process tracking
    pub fn save_tracking(&self, tracked: &HashMap<String, Tracked>) -> StoreResult<()> {
        write_json(&self.tracking_file(), tracked).map_err(io_err("save process state"))
    }

    // detected apps

    /// Catalog ids of detected apps that are hidden
    pub fn load_hidden_detected(&self) -> BTreeSet<String> {
        read_json::<HiddenDetected>(&self.hidden_detected_file())
            .ok()
            .flatten()
            .map(|h| h.hidden)
            .unwrap_or_default()
    }

    pub fn save_hidden_detected(&self, hidden: &BTreeSet<String>) -> StoreResult<()> {
        let file = HiddenDetected {
            hidden: hidden.clone(),
        };
        write_json(&self.hidden_detected_file(), &file).map_err(io_err("save the hidden apps"))
    }

    // logs

    /// Delete old logs
    pub fn cleanup_logs(&self, max_age: Duration) -> usize {
        let Ok(entries) = fs::read_dir(self.logs_dir()) else {
            return 0;
        };
        let cutoff = SystemTime::now()
            .checked_sub(max_age)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
            .filter(|e| {
                e.metadata()
                    .and_then(|m| m.created().or_else(|_| m.modified()))
                    .is_ok_and(|t| t < cutoff)
            })
            .filter(|e| match fs::remove_file(e.path()) {
                Ok(()) => {
                    tracing::debug!("Deleted old log file: {}", e.file_name().to_string_lossy());
                    true
                }
                Err(err) => {
                    tracing::warn!(
                        "Failed to delete log file {}: {err}",
                        e.file_name().to_string_lossy()
                    );
                    false
                }
            })
            .count()
    }
}

/// Path used as key for state per executable
pub fn tracking_key(file_path: &str) -> String {
    file_path.replace('/', "\\").to_lowercase()
}

fn strip_bom(raw: &[u8]) -> &[u8] {
    raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn same_file_contents(a: &Path, b: &Path) -> bool {
    matches!((fs::read(a), fs::read(b)), (Ok(x), Ok(y)) if x == y)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    match fs::read(path) {
        Ok(raw) => serde_json::from_slice(strip_bom(&raw))
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn write_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    write_atomic(path, &json)
}

pub fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, contents)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else {
            fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn open_creates_layout_and_migrates_root_programs() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("programs.json"),
            r#"[{"Name":"Old","FilePath":"C:\\old.exe"}]"#,
        )
        .unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert!(!dir.path().join("programs.json").exists());
        let loaded = store.load_programs(DEFAULT_PROFILE_NAME).unwrap();
        assert_eq!(loaded.programs[0].name, "Old");
        assert!(loaded.needs_save);
        assert!(store.logs_dir().is_dir() && store.images_dir().is_dir());
    }

    #[test]
    fn profile_lifecycle() {
        let (_d, s) = store();
        assert_eq!(s.create_profile("main", None).unwrap(), "main");
        assert!(matches!(
            s.create_profile("MAIN", None),
            Err(StoreError::ProfileExists(_))
        ));
        s.create_profile("öl", None).unwrap();
        s.save_programs("öl", &[Program::from_path(r"C:.exe")]).unwrap();
        assert!(matches!(
            s.create_profile("Öl", None),
            Err(StoreError::ProfileExists(_))
        ));
        assert_eq!(
            s.load_programs("öl").unwrap().programs.len(),
            1,
            "existing apps kept"
        );
        assert_eq!(s.rename_profile("öl", "Öl").unwrap(), "Öl");
        s.delete_profile("Öl").unwrap();
        fs::write(s.profile_dir("main").join("profile.json"), r#"{"CustomerId":1}"#).unwrap();

        assert_eq!(s.create_profile("copy", Some("main")).unwrap(), "copy");
        assert!(
            s.profile_dir("copy").join("profile.json").exists(),
            "duplicate keeps all files"
        );

        assert_eq!(s.rename_profile("copy", "Copy").unwrap(), "Copy");
        assert_eq!(s.list_profiles().unwrap(), vec!["Copy", "main"]);
        assert!(matches!(
            s.rename_profile("Copy", "main"),
            Err(StoreError::ProfileExists(_))
        ));

        s.delete_profile("Copy").unwrap();
        assert_eq!(s.list_profiles().unwrap(), vec!["main"]);
        assert!(matches!(
            s.create_profile("a|b", None),
            Err(StoreError::InvalidName(_))
        ));
    }

    #[test]
    fn programs_round_trip_keeps_unknown_fields() {
        let (_d, s) = store();
        s.create_profile("main", None).unwrap();
        let legacy = r#"[{"Name":"CrewChief","FilePath":"C:\\cc.exe","IconPath":"C:\\cc.exe",
            "UseExecutableIcon":true,"MinimizeToTrayDelay":1000,"StartWithIracingSim":true}]"#;
        fs::write(s.programs_file("main"), legacy).unwrap();

        let loaded = s.load_programs("main").unwrap();
        s.save_programs("main", &loaded.programs).unwrap();
        let written = fs::read_to_string(s.programs_file("main")).unwrap();
        assert!(written.contains("\"MinimizeToTrayDelay\": 1000"));
        assert!(written.contains("\"Id\""));

        let again = s.load_programs("main").unwrap();
        assert_eq!(again.programs, loaded.programs);
        assert!(!again.needs_save);
    }

    #[test]
    fn corrupt_programs_file_is_moved_aside() {
        let (_d, s) = store();
        s.create_profile("main", None).unwrap();
        fs::write(s.programs_file("main"), "{ not json").unwrap();
        let loaded = s.load_programs("main").unwrap();
        assert!(loaded.programs.is_empty());
        let aside = loaded.recovered_from.unwrap();
        assert_eq!(fs::read_to_string(aside).unwrap(), "{ not json");
    }

    #[test]
    fn settings_default_then_round_trip() {
        let (_d, s) = store();
        let mut settings = s.load_settings();
        assert_eq!(settings, Settings::default());
        settings.start_minimized = true;
        s.save_settings(&settings).unwrap();
        assert!(s.load_settings().start_minimized);
    }

    #[test]
    fn bom_is_accepted() {
        let (_d, s) = store();
        fs::write(s.settings_file(), b"\xEF\xBB\xBF{\"StartMinimized\":true}").unwrap();
        assert!(s.load_settings().start_minimized);
    }

    #[test]
    fn tracking_round_trip() {
        let (_d, s) = store();
        let mut map = HashMap::new();
        map.insert(tracking_key(r"C:\A\B.exe"), Tracked { pid: 4, created: 99 });
        s.save_tracking(&map).unwrap();
        assert_eq!(s.load_tracking(), map);
        assert_eq!(tracking_key(r"C:\A\B.exe"), r"c:\a\b.exe");
    }

    #[test]
    fn hidden_detected_round_trip() {
        let (_d, s) = store();
        assert!(s.load_hidden_detected().is_empty());
        let hidden = BTreeSet::from(["simhub".to_owned(), "obs".to_owned()]);
        s.save_hidden_detected(&hidden).unwrap();
        assert_eq!(s.load_hidden_detected(), hidden);
        let raw = fs::read_to_string(s.state_dir().join("detected-apps.json")).unwrap();
        assert!(raw.contains("\"Hidden\""));
    }
}
