//! A throwaway app for irhub-platform's integration tests
//! Flags:
//! - `--window`        show a top-level window
//! - `--tray-on-close` hide the window on WM_CLOSE instead of exiting (like apps that close to tray)
//! - `--child`         start a copy of itself (without `--child`) as a child process

#[cfg(windows)]
fn main() {
    use std::process::Command;
    let args: Vec<String> = std::env::args().collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    if has("--child") {
        let me = std::env::current_exe().expect("own path");
        let _ = Command::new(me).arg("--window").spawn();
    }
    if has("--window") {
        win::run_window(has("--tray-on-close"));
    } else {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

#[cfg(not(windows))]
fn main() {
    std::thread::sleep(std::time::Duration::from_secs(60));
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win {
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, PostQuitMessage,
        RegisterClassW, SW_HIDE, SW_SHOW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE,
        WM_DESTROY, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };
    use windows::core::w;

    static TRAY_ON_CLOSE: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // SAFETY: Windows calls this with the window's own handle, and unhandled messages go to DefWindowProcW unchanged
        unsafe {
            match msg {
                WM_CLOSE if TRAY_ON_CLOSE.load(Ordering::Relaxed) => {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    LRESULT(0)
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, w, l),
            }
        }
    }

    pub fn run_window(tray_on_close: bool) {
        TRAY_ON_CLOSE.store(tray_on_close, Ordering::Relaxed);
        // SAFETY: the class and window names are static wide strings, `class` and `msg` are locals, and the window lives on this thread for the whole message loop
        unsafe {
            let instance = GetModuleHandleW(None).expect("module handle");
            let class = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance.into(),
                lpszClassName: w!("IrhubTestDummy"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("IrhubTestDummy"),
                w!("irHub test dummy"),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                320,
                200,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .expect("window");
            let _ = ShowWindow(hwnd, SW_SHOW);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
