//! Which processes belong to Teams: `ms-teams.exe` and its descendants (`WebView2` helpers
//! etc.). Pure, so the parent-chain rules are tested on every platform.

use std::collections::{HashMap, HashSet};

/// How many parent links are followed from a process up to `ms-teams.exe`.
const MAX_DEPTH: usize = 6;

/// One entry of the process list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcEntry {
    pub pid: u32,
    pub parent: u32,
    pub exe: String,
}

/// `ms-teams.exe` itself, and it plus all its descendants.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tree {
    pub main: HashSet<u32>,
    pub tree: HashSet<u32>,
}

/// Builds the Teams process tree.
///
/// Windows keeps the parent id of a process after the parent exits, and process ids are
/// reused. An orphan whose old parent id now belongs to a new `ms-teams.exe` would count as
/// Teams (#76 review N3). So a link only counts when the parent was created no later than
/// the child. `created` gives a process's creation time (FILETIME ticks); it is asked only
/// for processes on a chain that reaches Teams. When a time cannot be read, the link counts,
/// as before.
pub fn teams_tree(
    entries: &[ProcEntry],
    main_exe: &str,
    mut created: impl FnMut(u32) -> Option<u64>,
) -> Tree {
    let mut out = Tree::default();
    let parent: HashMap<u32, u32> = entries.iter().map(|e| (e.pid, e.parent)).collect();
    for e in entries {
        if e.exe.eq_ignore_ascii_case(main_exe) {
            out.main.insert(e.pid);
        }
    }
    let mut times: HashMap<u32, Option<u64>> = HashMap::new();
    let mut time = |pid: u32| *times.entry(pid).or_insert_with(|| created(pid));
    for e in entries {
        let mut chain = vec![e.pid];
        let mut cur = e.pid;
        let mut reached = out.main.contains(&cur);
        for _ in 0..MAX_DEPTH {
            if reached {
                break;
            }
            match parent.get(&cur) {
                Some(p) if *p != cur && *p != 0 => {
                    cur = *p;
                    chain.push(cur);
                    reached = out.main.contains(&cur);
                }
                _ => break,
            }
        }
        if !reached {
            continue;
        }
        let valid = chain.windows(2).all(|w| match (time(w[1]), time(w[0])) {
            (Some(parent_t), Some(child_t)) => parent_t <= child_t,
            _ => true,
        });
        if valid {
            out.tree.insert(e.pid);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: u32, exe: &str) -> ProcEntry {
        ProcEntry {
            pid,
            parent,
            exe: exe.into(),
        }
    }

    /// Synthetic process list: Teams (10) with two `WebView2` children and a grandchild, an
    /// unrelated explorer tree, and an orphan (77) whose old parent id 10 was reused by Teams.
    fn list() -> Vec<ProcEntry> {
        vec![
            p(4, 0, "System"),
            p(5, 4, "explorer.exe"),
            p(10, 5, "ms-teams.exe"),
            p(11, 10, "msedgewebview2.exe"),
            p(12, 10, "msedgewebview2.exe"),
            p(13, 12, "msedgewebview2.exe"),
            p(77, 10, "orphan.exe"),
            p(20, 5, "other.exe"),
        ]
    }

    fn times(pid: u32) -> Option<u64> {
        match pid {
            4 => Some(1),
            5 => Some(10),
            10 => Some(1_000),
            11 | 12 => Some(1_100),
            13 => Some(1_200),
            // Started long before this ms-teams.exe: its parent id 10 is a reused id.
            77 => Some(500),
            20 => Some(900),
            _ => None,
        }
    }

    #[test]
    fn descendants_count_orphan_with_reused_parent_id_does_not() {
        let t = teams_tree(&list(), "ms-teams.exe", times);
        assert_eq!(t.main, [10].into());
        assert_eq!(t.tree, [10, 11, 12, 13].into());
    }

    #[test]
    fn unreadable_times_keep_the_old_behaviour() {
        let t = teams_tree(&list(), "MS-Teams.exe", |_| None);
        assert_eq!(t.tree, [10, 11, 12, 13, 77].into());
    }

    #[test]
    fn times_are_asked_only_on_teams_chains() {
        let mut asked = Vec::new();
        let _ = teams_tree(&list(), "ms-teams.exe", |pid| {
            asked.push(pid);
            times(pid)
        });
        assert!(!asked.contains(&20) && !asked.contains(&4) && !asked.contains(&5));
    }

    #[test]
    fn no_teams_no_tree() {
        let l = vec![p(5, 4, "explorer.exe"), p(6, 5, "x.exe")];
        assert_eq!(teams_tree(&l, "ms-teams.exe", times), Tree::default());
    }
}
