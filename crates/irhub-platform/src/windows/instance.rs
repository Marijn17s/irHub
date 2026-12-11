use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::PCWSTR;

use super::process::OwnedHandle;
use super::wide;

/// Single instance mutex for current user
pub struct SingleInstance {
    _handle: OwnedHandle,
}

impl SingleInstance {
    /// `Some` if this is the first instance of the current user and `None` if another one is running
    pub fn acquire(scope: &str) -> Option<Self> {
        let user = std::env::var("USERNAME").unwrap_or_default();
        let name = wide(&format!("Global\\irHub_SingleInstance_Mutex_{user}{scope}"));
        // SAFETY: `name` is a NUL-terminated buffer that outlives the call
        let handle = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) };
        // SAFETY: no pointers are passed; it reads the error CreateMutexW just set
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        match handle {
            Ok(h) if !existed => {
                tracing::debug!("Single instance mutex created. Owns mutex: true");
                Some(Self {
                    _handle: OwnedHandle(h),
                })
            }
            Ok(h) => {
                tracing::debug!("Single instance mutex already exists. Owns mutex: false");
                drop(OwnedHandle(h));
                None
            }
            Err(e) => {
                tracing::warn!(
                    "Failed to create or acquire single instance mutex, continuing as primary instance: {e}"
                );
                Some(Self {
                    _handle: OwnedHandle(Default::default()),
                })
            }
        }
    }
}
