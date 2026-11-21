use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use irhub_core::domain::ProcessInfo;
use windows::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS, SystemProcessInformation,
};
use windows::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW,
    TerminateProcess, WaitForSingleObject,
};
use windows::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;
use windows::core::PWSTR;

/// Close a handle when dropped
pub(crate) struct OwnedHandle(pub HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: the handle is valid and owned by this value, so it is closed exactly once
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Option<OwnedHandle> {
    // SAFETY: no pointers are passed and the returned handle is owned by `OwnedHandle`
    unsafe { OpenProcess(access, false, pid).ok().map(OwnedHandle) }
}

pub(crate) fn creation_time(process: HANDLE) -> Option<u64> {
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: `process` is an open process handle and the four out-pointers are locals
    unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user).ok()? };
    Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn creation_time_of(pid: u32) -> Option<u64> {
    let handle = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    creation_time(handle.0)
}

/// Full path of the executable of `pid`
pub(crate) fn image_path(pid: u32) -> Option<String> {
    let handle = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: `handle` is open with query access, `buf` holds `len` UTF-16 units and both outlive the call
    unsafe {
        QueryFullProcessImageNameW(handle.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).ok()?
    };
    Some(String::from_utf16_lossy(buf.get(..len as usize)?))
}

// Listing processes
//
// Two `NtQuerySystemInformation` classes are used:
// * `SystemBasicProcessInformation` (Windows 11 24H2+, undocumented): PID, parent, a per-boot sequence number and the image name. ~16 KB and ~0.16 M cycles per call. Processes are cached by (PID, sequence number) and their creation time is read once with `OpenProcess`
// * `SystemProcessInformation` (every version): the same plus the creation time, but also a record per thread of the whole system, so ~0.5 MB and ~6 M cycles per call with ~4000 threads. Used on older Windows, when the basic list fails its check, and to fill the creation time of processes that can't be opened
// Toolhelp32 wraps `SystemProcessInformation` and costs ~3x more

/// `SystemBasicProcessInformation`
const SYSTEM_BASIC_PROCESS_INFORMATION: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(252);

/// `SYSTEM_BASICPROCESS_INFORMATION` (layout as in phnt; checked against the full list on first use)
#[repr(C)]
#[derive(Clone, Copy)]
struct BasicProcessInformation {
    next_entry_offset: u32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    /// Unique per process since boot
    sequence_number: u64,
    image_name: UNICODE_STRING,
}

/// Name Toolhelp and Task Manager use for PID 0
const IDLE_PROCESS: &str = "[system process]";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Source {
    #[default]
    Untested,
    Basic,
    Full,
}

/// A process seen earlier
struct Known {
    exe: Arc<str>,
    created: Option<u64>,
    /// The listing that last saw it
    seen: u32,
}

/// State kept between process listings
#[derive(Default)]
pub(crate) struct ListCache {
    /// Keyed by (PID, sequence number) for the basic list or (PID, creation time) for the full one
    known: HashMap<(u32, u64), Known>,
    generation: u32,
    source: Source,
    /// Bytes the last query of each class needed plus some room so the next one usually fits in one call
    basic_hint: usize,
    full_hint: usize,
}

impl ListCache {
    #[cfg(test)]
    fn full_only() -> Self {
        Self {
            source: Source::Full,
            ..Self::default()
        }
    }

    fn use_full(&mut self) {
        self.source = Source::Full;
        self.known.clear();
    }
}

/// One record of either list
struct Record<'a> {
    pid: u32,
    parent_pid: u32,
    /// Sequence number (`BasicProcessInformation`) or creation time (`SystemProcessInformation`)
    identity: u64,
    created: Option<u64>,
    name: &'a [u16],
}

fn exe_name(pid: u32, name: &[u16]) -> String {
    if name.is_empty() && pid == 0 {
        return IDLE_PROCESS.to_owned();
    }
    String::from_utf16_lossy(name).to_lowercase()
}

impl Known {
    fn new(r: &Record, created: Option<u64>, seen: u32) -> Self {
        Self {
            exe: Arc::from(exe_name(r.pid, r.name)),
            created,
            seen,
        }
    }

    fn info(&self, r: &Record) -> ProcessInfo {
        ProcessInfo {
            pid: r.pid,
            parent_pid: r.parent_pid,
            exe: Arc::clone(&self.exe),
            created: self.created,
        }
    }
}

/// The filled part of one `NtQuerySystemInformation` query
struct Query {
    buf: Vec<u64>,
    filled: usize,
}

impl Query {
    fn run(class: SYSTEM_INFORMATION_CLASS, hint: &mut usize) -> Result<Self, String> {
        let mut bytes = (*hint).max(16 * 1024);
        for _ in 0..8 {
            // Allocated per call
            let mut buf = vec![0u64; bytes.div_ceil(8)];
            let capacity = u32::try_from(buf.len() * 8).map_err(|e| e.to_string())?;
            let mut needed = 0u32;
            // SAFETY: `buf` is writable for `capacity` bytes and 8-byte aligned, `needed` is a local, and both outlive the call
            let status =
                unsafe { NtQuerySystemInformation(class, buf.as_mut_ptr().cast(), capacity, &mut needed) };
            let needed = needed as usize;
            if status.is_ok() {
                *hint = needed + needed / 4;
                return Ok(Self {
                    buf,
                    filled: needed.min(capacity as usize),
                });
            }
            if status != STATUS_INFO_LENGTH_MISMATCH {
                return Err(format!("NTSTATUS {:#x}", status.0));
            }
            // Processes can start between calls so leave room
            bytes = (needed + needed / 4).max(bytes * 2);
        }
        Err("the list kept growing".into())
    }

    fn base(&self) -> *const u8 {
        self.buf.as_ptr().cast()
    }

    fn name(&self, s: UNICODE_STRING) -> Option<&[u16]> {
        let (start, len) = (s.Buffer.0 as usize, usize::from(s.Length));
        if len == 0 {
            return Some(&[]);
        }
        let base = self.base() as usize;
        let inside = start >= base && start + len <= base + self.filled;
        if !inside || !start.is_multiple_of(2) || !len.is_multiple_of(2) {
            return None;
        }
        // SAFETY: the range lies within the filled part of `buf` (checked above), is u16-aligned, and the slice borrows `self`, which owns `buf`
        Some(unsafe { std::slice::from_raw_parts(start as *const u16, len / 2) })
    }

    fn records<T: Copy>(&self, mut f: impl FnMut(T)) -> bool {
        let mut offset = 0usize;
        while offset + size_of::<T>() <= self.filled {
            // SAFETY: the record lies within the filled part of `buf` (checked above) and `read_unaligned` has no alignment requirement
            let entry = unsafe { self.base().add(offset).cast::<T>().read_unaligned() };
            // SAFETY: as above, every record starts with its `NextEntryOffset`
            let next = unsafe { self.base().add(offset).cast::<u32>().read_unaligned() } as usize;
            f(entry);
            if next == 0 {
                return true;
            }
            if next < size_of::<T>() {
                return false;
            }
            offset += next;
        }
        offset == 0
    }

    fn for_each_full(&self, mut f: impl FnMut(Record)) -> bool {
        self.records::<SYSTEM_PROCESS_INFORMATION>(|e| {
            // `Reserved2` is InheritedFromUniqueProcessId and bytes 24..32 of `Reserved1` are CreateTime, a FILETIME like `GetProcessTimes` returns
            let mut created = [0u8; 8];
            created.copy_from_slice(&e.Reserved1[24..32]);
            let created = u64::try_from(i64::from_ne_bytes(created)).ok().filter(|&c| c > 0);
            f(Record {
                pid: e.UniqueProcessId.0 as usize as u32,
                parent_pid: e.Reserved2 as usize as u32,
                identity: created.unwrap_or(0),
                created,
                name: self.name(e.ImageName).unwrap_or_default(),
            });
        })
    }

    /// Returns `false` if the records don't look like `BasicProcessInformation`
    fn for_each_basic(&self, mut f: impl FnMut(Record)) -> bool {
        let mut valid = true;
        let chain = self.records::<BasicProcessInformation>(|e| {
            let Some(name) = self.name(e.image_name) else {
                valid = false;
                return;
            };
            f(Record {
                pid: e.unique_process_id as u32,
                parent_pid: e.inherited_from_unique_process_id as u32,
                identity: e.sequence_number,
                created: None,
                name,
            });
        });
        chain && valid
    }
}

/// All running processes with their creation times
pub(crate) fn list(cache: &mut ListCache) -> Vec<ProcessInfo> {
    cache.generation = cache.generation.wrapping_add(1);
    let out = match cache.source {
        Source::Full => list_full(cache),
        Source::Untested | Source::Basic => list_basic(cache).unwrap_or_else(|| {
            cache.use_full();
            list_full(cache)
        }),
    };
    let generation = cache.generation;
    cache.known.retain(|_, k| k.seen == generation);
    out
}

fn list_full(cache: &mut ListCache) -> Vec<ProcessInfo> {
    let query = match Query::run(SystemProcessInformation, &mut cache.full_hint) {
        Ok(q) => q,
        Err(e) => {
            tracing::warn!("Failed to list the running processes: {e}");
            return Vec::new();
        }
    };
    let generation = cache.generation;
    let mut out = Vec::with_capacity(cache.known.len() + 32);
    let complete = query.for_each_full(|r| {
        let known = cache
            .known
            .entry((r.pid, r.identity))
            .or_insert_with(|| Known::new(&r, r.created, generation));
        known.seen = generation;
        out.push(known.info(&r));
    });
    if !complete {
        tracing::warn!("The list of running processes was cut short");
    }
    out
}

/// `None` when the basic list can't be used after which the full list is used for good
fn list_basic(cache: &mut ListCache) -> Option<Vec<ProcessInfo>> {
    let query = match Query::run(SYSTEM_BASIC_PROCESS_INFORMATION, &mut cache.basic_hint) {
        Ok(q) => q,
        Err(e) => {
            if cache.source == Source::Untested {
                tracing::debug!("The basic process list isn't available ({e}), using the full one");
            } else {
                tracing::warn!("The basic process list failed ({e}), using the full one from now on");
            }
            return None;
        }
    };
    let generation = cache.generation;
    let mut out = Vec::with_capacity(cache.known.len() + 32);
    // New processes whose creation time can't be read with `OpenProcess` (protected ones): (index in `out`, sequence number)
    let mut unknown = Vec::new();
    let valid = query.for_each_basic(|r| {
        let mut new = false;
        let known = cache.known.entry((r.pid, r.identity)).or_insert_with(|| {
            new = true;
            Known::new(&r, creation_time_of(r.pid), generation)
        });
        known.seen = generation;
        if new && known.created.is_none() {
            unknown.push((out.len(), r.identity));
        }
        out.push(known.info(&r));
    });
    if !valid {
        tracing::warn!("The basic process list has an unexpected layout, using the full one");
        return None;
    }
    let first = cache.source == Source::Untested;
    if (first || !unknown.is_empty()) && !complete_from_full(cache, &mut out, &unknown, first) {
        tracing::warn!("The basic process list doesn't match the full one, using the full one");
        return None;
    }
    if first {
        tracing::debug!("Using the basic process list");
        cache.source = Source::Basic;
    }
    Some(out)
}

/// Runs the full list once to fill the creation times of `unknown` and, when `validate`, to check that the basic list `out` agrees with it. Returns `false` if it doesn't
fn complete_from_full(
    cache: &mut ListCache,
    out: &mut [ProcessInfo],
    unknown: &[(usize, u64)],
    validate: bool,
) -> bool {
    let query = match Query::run(SystemProcessInformation, &mut cache.full_hint) {
        Ok(q) => q,
        Err(e) => {
            tracing::warn!("Failed to list the running processes: {e}");
            return !validate;
        }
    };
    let mut wanted: HashMap<u32, (usize, Option<u64>)> = HashMap::new();
    if validate {
        wanted.extend(out.iter().enumerate().map(|(i, p)| (p.pid, (i, None))));
    }
    wanted.extend(unknown.iter().map(|&(i, seq)| (out[i].pid, (i, Some(seq)))));
    let (mut same, mut different) = (0usize, 0usize);
    let complete = query.for_each_full(|r| {
        let Some(&(i, seq)) = wanted.get(&r.pid) else {
            return;
        };
        let p = &mut out[i];
        // Processes can start or exit between the two lists, but a PID in both is the same process
        if p.parent_pid != r.parent_pid || *p.exe != *exe_name(r.pid, r.name) {
            different += 1;
            return;
        }
        same += 1;
        if let Some(seq) = seq
            && p.created.is_none()
        {
            p.created = r.created;
            if let Some(known) = cache.known.get_mut(&(r.pid, seq)) {
                known.created = r.created;
            }
        }
    });
    if !validate {
        return true;
    }
    let generation = cache.generation;
    let listed = cache.known.iter().filter(|(_, k)| k.seen == generation);
    let sequences: HashSet<u64> = listed.map(|(key, _)| key.1).collect();
    let unique = sequences.len() == out.len();
    if !(complete && unique && different == 0 && same * 10 >= out.len() * 9) {
        tracing::debug!(
            "Basic vs full process list: {same} same, {different} different of {} (unique sequence numbers: {unique})",
            out.len()
        );
        return false;
    }
    true
}

/// Terminate `pid` if it is still the process created at `created`
pub(crate) fn terminate(pid: u32, created: Option<u64>) -> bool {
    let Some(handle) = open(
        pid,
        PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
    ) else {
        // Already exited or unable to kill due to elevation
        let gone = creation_time_of(pid).is_none();
        if !gone {
            tracing::warn!("Cannot open process {pid} to kill it (it may run as administrator)");
        }
        return gone;
    };
    if let Some(expected) = created
        && creation_time(handle.0) != Some(expected)
    {
        tracing::debug!("Process id {pid} was reused by another process, the original has already exited");
        return true;
    }
    // SAFETY: `handle` stays open for the whole block and has terminate and synchronize access
    unsafe {
        if let Err(e) = TerminateProcess(handle.0, 1) {
            // Fails with "access denied" when the process is already exiting
            let gone = WaitForSingleObject(handle.0, 1000) == WAIT_OBJECT_0;
            if !gone {
                tracing::warn!("Failed to kill process {pid}: {}", e.message());
            }
            return gone;
        }
        let gone = WaitForSingleObject(handle.0, 2000) == WAIT_OBJECT_0;
        if !gone {
            tracing::warn!("Process {pid} did not exit within 2000ms after killing it");
        }
        gone
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lists_the_current_process(mut cache: ListCache) {
        let me = std::process::id();
        let procs = list(&mut cache);
        let mine = procs.iter().find(|p| p.pid == me).expect("own process listed");
        let exe = std::env::current_exe().unwrap();
        let exe = exe.file_name().unwrap().to_string_lossy().to_lowercase();
        assert_eq!(*mine.exe, *exe);
        // Must equal GetProcessTimes which tracked processes from launch and processes.json use
        assert_eq!(mine.created, creation_time_of(me));
        assert!(mine.created.is_some());
        assert!(procs.iter().any(|p| p.pid == 0 && &*p.exe == IDLE_PROCESS));
        // Second call reuses the interned name and returns the same data
        let again = list(&mut cache);
        let mine_again = again.iter().find(|p| p.pid == me);
        assert_eq!(mine_again, Some(mine));
        assert!(mine_again.is_some_and(|p| Arc::ptr_eq(&p.exe, &mine.exe)));
    }

    #[test]
    fn lists_the_current_process_with_either_source() {
        lists_the_current_process(ListCache::default());
        lists_the_current_process(ListCache::full_only());
    }

    #[test]
    fn basic_and_full_lists_agree() {
        let mut basic = ListCache::default();
        let from_basic = list(&mut basic);
        if basic.source != Source::Basic {
            eprintln!("The basic process list isn't available here, skipping");
            return;
        }
        let from_full = list(&mut ListCache::full_only());
        let full: HashMap<u32, &ProcessInfo> = from_full.iter().map(|p| (p.pid, p)).collect();
        let mut compared = 0;
        for p in &from_basic {
            // Ignore processes that started or exited between the two lists
            let same = |f: &&&ProcessInfo| f.parent_pid == p.parent_pid && f.exe == p.exe;
            let Some(f) = full.get(&p.pid).filter(same) else {
                continue;
            };
            assert_eq!(p.created, f.created, "creation time of {} ({})", p.exe, p.pid);
            compared += 1;
        }
        let total = from_basic.len();
        assert!(compared * 10 >= total * 9, "{compared} of {total}");
        // Protected processes got their creation time from the full list
        let with_time = |l: &[ProcessInfo]| l.iter().filter(|p| p.created.is_some()).count();
        assert!(with_time(&from_basic) + 3 >= with_time(&from_full));
    }

    #[test]
    fn exited_processes_leave_the_cache() {
        let gone = (u32::MAX - 3, 1);
        for mut cache in [ListCache::default(), ListCache::full_only()] {
            list(&mut cache);
            let (exe, created, seen) = (Arc::from("gone.exe"), None, 0);
            cache.known.insert(gone, Known { exe, created, seen });
            list(&mut cache);
            assert!(!cache.known.contains_key(&gone));
        }
    }
}
