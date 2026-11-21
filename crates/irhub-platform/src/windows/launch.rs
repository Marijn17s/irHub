use std::path::Path;

use irhub_core::domain::Tracked;
use irhub_core::ports::{LaunchError, LaunchSpec, Launched};
use windows::Win32::Foundation::{ERROR_CANCELLED, ERROR_ELEVATION_REQUIRED};
use windows::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, GetProcessId,
    PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
use windows::core::{PCWSTR, PWSTR};

use super::process::{OwnedHandle, creation_time};
use super::wide;

fn is_script(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"))
}

/// Start `spec` and retry with UAC if the app needs administrator rights
pub(crate) fn launch(spec: &LaunchSpec) -> Result<Launched, LaunchError> {
    if !Path::new(&spec.path).is_file() {
        return Err(LaunchError::NotFound);
    }
    match create_process(spec) {
        Err(e) if e.code() == ERROR_ELEVATION_REQUIRED.to_hresult() => {
            tracing::info!(
                "Could not start process {}. Requires administrator privileges. Attempting to start with \
                 administrator privileges..",
                spec.path
            );
            let elevated = shell_execute_elevated(spec);
            if let Err(e) = &elevated {
                tracing::warn!("Failed to start {} with administrator privileges: {e}", spec.path);
            }
            elevated
        }
        Err(e) => Err(LaunchError::Os(e.message())),
        Ok(launched) => Ok(launched),
    }
}

fn create_process(spec: &LaunchSpec) -> windows::core::Result<Launched> {
    let args = spec.args.trim();
    // Batch files run through cmd.exe and the outer quotes are the documented `cmd /c ""x" args"` form
    let (application, command_line) = if is_script(&spec.path) {
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        (comspec, format!("/c \"\"{}\" {args}\"", spec.path))
    } else {
        (spec.path.clone(), format!("\"{}\" {args}", spec.path))
    };
    let application = wide(&application);
    let mut command_line = wide(command_line.trim_end());
    let working_dir = wide(&spec.working_dir);

    let mut startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut flags = CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT;
    if spec.hidden {
        startup.dwFlags |= STARTF_USESHOWWINDOW;
        startup.wShowWindow = SW_HIDE.0 as u16;
        flags |= CREATE_NO_WINDOW;
    }
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: the strings are NUL-terminated buffers that outlive the call, `command_line` is mutable as CreateProcessW requires, and `startup` and `info` are locals
    unsafe {
        CreateProcessW(
            PCWSTR(application.as_ptr()),
            Some(PWSTR(command_line.as_mut_ptr())),
            None,
            None,
            false,
            flags,
            None,
            if spec.working_dir.is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(working_dir.as_ptr())
            },
            &startup,
            &mut info,
        )?;
    }
    let process = OwnedHandle(info.hProcess);
    let _thread = OwnedHandle(info.hThread);
    let created = creation_time(process.0).unwrap_or_default();
    Ok(Launched {
        tracked: Tracked {
            pid: info.dwProcessId,
            created,
        },
        elevated: false,
    })
}

fn shell_execute_elevated(spec: &LaunchSpec) -> Result<Launched, LaunchError> {
    let verb = wide("runas");
    let file = wide(&spec.path);
    let params = wide(spec.args.trim());
    let dir = wide(&spec.working_dir);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        lpDirectory: PCWSTR(dir.as_ptr()),
        nShow: if spec.hidden { SW_HIDE.0 } else { SW_SHOWNORMAL.0 },
        ..Default::default()
    };
    // SAFETY: the strings `info` points to are NUL-terminated buffers that outlive the call
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        return Err(if e.code() == ERROR_CANCELLED.to_hresult() {
            LaunchError::ElevationCancelled
        } else {
            LaunchError::Os(e.message())
        });
    }
    if info.hProcess.is_invalid() {
        return Err(LaunchError::Os(
            "Windows didn't return the started process".into(),
        ));
    }
    let process = OwnedHandle(info.hProcess);
    // SAFETY: `process` is the open handle ShellExecuteExW returned
    let pid = unsafe { GetProcessId(process.0) };
    let created = creation_time(process.0).unwrap_or_default();
    Ok(Launched {
        tracked: Tracked { pid, created },
        elevated: true,
    })
}
