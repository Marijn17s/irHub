use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

use super::sim::is_protected;

/// One running process. `exe` is the lowercase executable file name (`simhub.exe`)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub exe: Arc<str>,
    /// Creation time in OS ticks (Windows: 100 ns since 1601)
    pub created: Option<u64>,
}

/// A process irHub started, identified by PID and creation time so a recycled PID is never mistaken for it
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracked {
    pub pid: u32,
    pub created: u64,
}

/// All processes at one moment
#[derive(Clone, Debug, Default)]
pub struct ProcessSnapshot {
    procs: Vec<ProcessInfo>,
    by_parent: OnceLock<Vec<u32>>,
}

impl ProcessSnapshot {
    pub fn new(mut procs: Vec<ProcessInfo>) -> Self {
        procs.sort_unstable_by_key(|p| p.pid);
        Self {
            procs,
            by_parent: OnceLock::new(),
        }
    }

    pub fn processes(&self) -> &[ProcessInfo] {
        &self.procs
    }

    pub fn get(&self, pid: u32) -> Option<&ProcessInfo> {
        let i = self.procs.binary_search_by_key(&pid, |p| p.pid).ok()?;
        Some(&self.procs[i])
    }

    /// Processes whose parent PID is `pid`
    fn children(&self, pid: u32) -> impl Iterator<Item = &ProcessInfo> {
        let index = self.by_parent.get_or_init(|| {
            let mut index: Vec<u32> = (0..self.procs.len() as u32).collect();
            index.sort_by_key(|&i| self.procs[i as usize].parent_pid);
            index
        });
        let start = index.partition_point(|&i| self.procs[i as usize].parent_pid < pid);
        index[start..]
            .iter()
            .map(|&i| &self.procs[i as usize])
            .take_while(move |p| p.parent_pid == pid)
            .filter(|p| p.pid != p.parent_pid)
    }

    /// Whether any process has this executable name
    pub fn is_running(&self, exe_lower: &str) -> bool {
        self.procs.iter().any(|p| *p.exe == *exe_lower)
    }

    /// PIDs of every process with this executable name
    pub fn pids_named(&self, exe_lower: &str) -> Vec<u32> {
        self.procs
            .iter()
            .filter(|p| *p.exe == *exe_lower)
            .map(|p| p.pid)
            .collect()
    }

    /// Whether the tracked process itself is still alive (same PID, same creation time)
    pub fn is_alive(&self, t: Tracked) -> bool {
        self.get(t.pid).is_some_and(|p| p.created == Some(t.created))
    }

    fn tree_children(&self, pid: u32, created: u64) -> impl Iterator<Item = (&ProcessInfo, u64)> {
        let impostor = self.get(pid).and_then(|p| p.created).filter(|&c| c != created);
        self.children(pid).filter_map(move |child| {
            let child_created = child.created?;
            let ours = child_created >= created
                && impostor.is_none_or(|ic| child_created < ic)
                && !is_protected(&child.exe);
            ours.then_some((child, child_created))
        })
    }

    pub fn tree_alive(&self, root: Tracked) -> bool {
        self.is_alive(root) || self.tree_children(root.pid, root.created).next().is_some()
    }

    /// The tracked process and all its children, excluding protected processes (sims, Steam, Explorer) and everything below them
    /// Works even when the root has exited: Windows keeps the dead parent's PID in each child, which is exactly how launcher stubs (Squirrel apps like RaceLab) behave. A child only counts if it was created after its parent; if the parent PID was recycled by an unrelated process, children created after that impostor are excluded
    pub fn tree(&self, root: Tracked) -> Vec<u32> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from([(root.pid, root.created)]);
        if self.is_alive(root) {
            out.push(root.pid);
        }
        seen.insert(root.pid);

        while let Some((pid, created)) = queue.pop_front() {
            for (child, child_created) in self.tree_children(pid, created) {
                if seen.insert(child.pid) {
                    out.push(child.pid);
                    queue.push_back((child.pid, child_created));
                }
            }
        }
        out
    }

    /// Every living process with one of these names plus their children, minus protected ones
    pub fn trees_named(&self, exes_lower: &[String]) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        for p in self
            .procs
            .iter()
            .filter(|p| exes_lower.iter().any(|e| **e == *p.exe) && !is_protected(&p.exe))
        {
            let Some(created) = p.created else {
                out.push(p.pid);
                continue;
            };
            out.extend(self.tree(Tracked { pid: p.pid, created }));
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Processes whose name starts with one of the given lowercase prefixes
    pub fn pids_with_prefix(&self, prefixes: &[&str]) -> Vec<u32> {
        self.procs
            .iter()
            .filter(|p| !is_protected(&p.exe) && prefixes.iter().any(|pre| p.exe.starts_with(pre)))
            .map(|p| p.pid)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, parent: u32, exe: &str, created: u64) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent_pid: parent,
            exe: exe.into(),
            created: Some(created),
        }
    }

    #[test]
    fn tree_includes_descendants_created_after_root() {
        let snap = ProcessSnapshot::new(vec![
            proc(10, 1, "app.exe", 100),
            proc(11, 10, "helper.exe", 110),
            proc(12, 11, "grandchild.exe", 120),
            proc(13, 10, "old.exe", 50), // older than root: PID reuse artefact, not ours
        ]);
        let mut t = snap.tree(Tracked {
            pid: 10,
            created: 100,
        });
        t.sort();
        assert_eq!(t, vec![10, 11, 12]);
    }

    #[test]
    fn tree_survives_root_exit_like_launcher_stubs() {
        let snap = ProcessSnapshot::new(vec![proc(21, 20, "racelabapps.exe", 210)]);
        assert_eq!(
            snap.tree(Tracked {
                pid: 20,
                created: 200
            }),
            vec![21]
        );
    }

    #[test]
    fn tree_ignores_children_of_a_recycled_pid() {
        // Root 30 (created 300) exited; PID 30 was reused by an unrelated process at 400
        let snap = ProcessSnapshot::new(vec![
            proc(30, 1, "unrelated.exe", 400),
            proc(31, 30, "ours.exe", 350),
            proc(32, 30, "theirs.exe", 450),
        ]);
        assert_eq!(
            snap.tree(Tracked {
                pid: 30,
                created: 300
            }),
            vec![31]
        );
    }

    #[test]
    fn tree_never_includes_sims() {
        let snap = ProcessSnapshot::new(vec![
            proc(40, 1, "launcher.exe", 100),
            proc(41, 40, "iracingsim64dx11.exe", 110),
            proc(42, 41, "sim-child.exe", 120),
        ]);
        assert_eq!(
            snap.tree(Tracked {
                pid: 40,
                created: 100
            }),
            vec![40]
        );
    }

    #[test]
    fn tree_alive_matches_a_non_empty_tree() {
        let snap = ProcessSnapshot::new(vec![
            proc(30, 1, "unrelated.exe", 400), // recycled PID of root 30 (created 300)
            proc(31, 30, "ours.exe", 350),
            proc(32, 30, "theirs.exe", 450),
            proc(21, 20, "racelabapps.exe", 210),      // root 20 exited
            proc(41, 40, "iracingsim64dx11.exe", 110), // root 40 exited, only a sim left
            proc(10, 1, "app.exe", 100),
            proc(13, 50, "old.exe", 50), // older than its dead parent 50
        ]);
        let roots = [
            (10, 100),
            (10, 99),
            (20, 200),
            (30, 300),
            (30, 360),
            (40, 100),
            (50, 100),
            (99, 1),
        ];
        for root in roots.map(|(pid, created)| Tracked { pid, created }) {
            assert_eq!(snap.tree_alive(root), !snap.tree(root).is_empty(), "{root:?}");
        }
    }

    #[test]
    fn lookups_work_on_unordered_input() {
        let snap = ProcessSnapshot::new(vec![
            proc(9, 1, "c.exe", 3),
            proc(2, 1, "a.exe", 1),
            proc(5, 2, "b.exe", 2),
        ]);
        assert_eq!(snap.get(5).map(|p| &*p.exe), Some("b.exe"));
        assert_eq!(snap.get(9).map(|p| p.parent_pid), Some(1));
        assert!(snap.get(3).is_none());
        assert_eq!(snap.tree(Tracked { pid: 2, created: 1 }), vec![2, 5]);
    }

    #[test]
    fn exact_name_matching_not_substring() {
        let snap = ProcessSnapshot::new(vec![
            proc(1, 0, "simhub.exe", 1),
            proc(2, 0, "simhubhelper.exe", 1),
        ]);
        assert_eq!(snap.trees_named(&["simhub.exe".into()]), vec![1]);
        assert!(snap.is_running("simhub.exe"));
        assert!(!snap.is_running("sim.exe"));
    }
}
