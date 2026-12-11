use irhub_core::ports::WindowAction;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, SC_MINIMIZE, SW_HIDE, SW_MINIMIZE,
    SW_RESTORE, SetForegroundWindow, ShowWindow, WM_CLOSE, WM_SYSCOMMAND, WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

struct Search<'a> {
    pids: &'a [u32],
    found: Vec<HWND>,
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `&mut Search` that `main_windows` passes to EnumWindows, which outlives the enumeration and isn't used anywhere else meanwhile
    let search = unsafe { &mut *(lparam.0 as *mut Search) };
    let mut pid = 0u32;
    // SAFETY: `hwnd` comes from EnumWindows and `pid` is a local
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if search.pids.contains(&pid)
            && IsWindowVisible(hwnd).as_bool()
            && GetWindow(hwnd, GW_OWNER).is_err()
            && (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) == 0
        {
            search.found.push(hwnd);
        }
    }
    BOOL(1)
}

/// Visible unowned non-tool top-level windows of `pids`
pub(crate) fn main_windows(pids: &[u32]) -> Vec<HWND> {
    if pids.is_empty() {
        return Vec::new();
    }
    let mut search = Search {
        pids,
        found: Vec::new(),
    };
    // SAFETY: `collect` only uses `lparam` as this `search`, and EnumWindows returns before it is dropped
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut search as *mut Search as isize));
    }
    search.found
}

pub(crate) fn apply(windows: &[HWND], action: WindowAction) -> usize {
    windows
        .iter()
        // SAFETY: the calls take `hwnd` by value and no pointers; Windows rejects a window that has closed since
        .filter(|&&hwnd| unsafe {
            match action {
                WindowAction::Minimize => {
                    PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0)).is_ok()
                }
                WindowAction::Close => PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok(),
                WindowAction::Hide => {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    true
                }
            }
        })
        .count()
}

/// Restore and focus a window of this process (raw `HWND` value)
pub fn bring_to_front(hwnd: isize) {
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: the calls take `hwnd` by value and no pointers; Windows rejects a handle that isn't a window
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Allow the already running instance to take focus when this instance asks it to
pub fn allow_any_foreground() {
    // SAFETY: no pointers are passed
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
}
