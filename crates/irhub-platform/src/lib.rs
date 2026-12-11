//! OS adapters

mod autostart;

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;
#[cfg(windows)]
pub use windows::{OsPlatform, SingleInstance, allow_any_foreground, bring_to_front, file_icon, trim_memory};

#[cfg(not(windows))]
mod unsupported;
#[cfg(not(windows))]
pub use unsupported::{
    OsPlatform, SingleInstance, allow_any_foreground, bring_to_front, file_icon, trim_memory,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub fn reveal_in_file_manager(path: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let p = std::path::Path::new(path);
        let mut cmd = std::process::Command::new("explorer.exe");
        if p.is_dir() {
            cmd.arg(p);
        } else {
            cmd.raw_arg(format!("/select,\"{path}\""));
        }
        cmd.spawn().map(|_| ())
    }
    #[cfg(not(windows))]
    {
        let dir = std::path::Path::new(path)
            .parent()
            .unwrap_or(std::path::Path::new(path));
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map(|_| ())
    }
}
