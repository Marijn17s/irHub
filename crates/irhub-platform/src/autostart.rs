use auto_launch::{AutoLaunch, AutoLaunchBuilder};

pub const APP_NAME: &str = "irHub";

fn entry() -> Result<AutoLaunch, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_string_lossy();
    #[cfg(windows)]
    let path = format!("\"{exe}\"");
    #[cfg(not(windows))]
    let path = exe.into_owned();
    AutoLaunchBuilder::new()
        .set_app_name(APP_NAME)
        .set_app_path(&path)
        .set_args(&["--minimized"])
        .build()
        .map_err(|e| e.to_string())
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let entry = entry()?;
    if enabled {
        entry.enable().map_err(|e| e.to_string())
    } else if entry.is_enabled().unwrap_or(true) {
        entry.disable().map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

pub fn is_enabled() -> Option<bool> {
    entry().ok()?.is_enabled().ok()
}
