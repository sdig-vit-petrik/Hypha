//! The user this process runs as.

/// The effective user id of this process.
#[must_use]
pub fn effective_uid() -> u32 {
    // SAFETY: `geteuid` has no precondition and cannot fail.
    unsafe { libc::geteuid() }
}

/// The memory limit of one control group of this process and what is left under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupLimit {
    /// The limit, in bytes.
    pub limit: u64,
    /// The limit less the group's working set (its charged memory less its inactive file
    /// cache), in bytes; zero at or past the limit.
    pub headroom: u64,
    /// The group's directory.
    pub group: std::path::PathBuf,
}

/// The memory limits of this process's control group and its ancestors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLimit {
    /// Each group with a limit, the process's own first: a reservation must fit each.
    pub groups: Vec<GroupLimit>,
    /// The smallest limit of the groups: no file larger than it can ever fit.
    pub smallest: u64,
}

impl MemoryLimit {
    /// The group with the least headroom, the nearest to the process on a tie.
    #[must_use]
    pub fn tightest(&self) -> Option<&GroupLimit> {
        self.groups
            .iter()
            .reduce(|tight, next| if next.headroom < tight.headroom { next } else { tight })
    }
}

/// The memory limits of this process's control group and its ancestors, each group with a
/// limit. `None` with no limit, no readable control group, or off Linux. A tmpfs
/// page counts against the group of the process that reserves it, and a reservation past
/// the limit is answered by the OOM killer, not by an error.
#[must_use]
pub fn memory_limit() -> Option<MemoryLimit> {
    if cfg!(target_os = "linux") {
        let groups = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        memory_limit_in(&groups, std::path::Path::new("/sys/fs/cgroup"))
    } else {
        None
    }
}

/// [`memory_limit`] for the text `groups` of `/proc/self/cgroup` and the control group
/// file systems mounted at `root`. Version 1 when a `memory` controller line names its
/// group and `root/memory` exists, else version 2 at `root` (the `0::` line). Each group from
/// the process's own up to the root is read; one whose files are missing or say `max` has no
/// limit. A group path with a `..` component is refused: it would read outside `root`.
///
/// The headroom is the limit less the working set, as the kubelet counts it: the charged
/// memory (v1 `memory.usage_in_bytes`, v2 `memory.current`) less the inactive file cache of
/// `memory.stat` (v1 `total_inactive_file`, v2 `inactive_file`). The inactive page cache of a
/// container that writes to disk is reclaimed first under the limit and is not counted
/// against a reservation. A tmpfs page is `shmem` on the anonymous LRU lists: that file field
/// never holds it, so it stays counted.
#[must_use]
pub fn memory_limit_in(groups: &str, root: &std::path::Path) -> Option<MemoryLimit> {
    let line = |wanted: &dyn Fn(&str) -> bool| {
        groups.lines().find_map(|line| {
            let mut fields = line.splitn(3, ':');
            let (_, controllers, path) = (fields.next()?, fields.next()?, fields.next()?);
            wanted(controllers).then(|| path.trim_start_matches('/').to_owned())
        })
    };
    let v1 = root.join("memory");
    let memory = line(&|controllers| controllers.split(',').any(|c| c == "memory"));
    let (base, path, files) = match memory {
        Some(path) if v1.is_dir() => {
            (v1, path, ["memory.limit_in_bytes", "memory.usage_in_bytes", "total_inactive_file"])
        }
        _ => (
            root.to_path_buf(),
            line(&str::is_empty)?,
            ["memory.max", "memory.current", "inactive_file"],
        ),
    };
    if path.split('/').any(|part| part == "..") {
        return None;
    }
    let read = |dir: &std::path::Path, name: &str| -> Option<u64> {
        std::fs::read_to_string(dir.join(name)).ok()?.trim().parse().ok()
    };
    let cache = |dir: &std::path::Path| -> u64 {
        let Ok(stat) = std::fs::read_to_string(dir.join("memory.stat")) else { return 0 };
        stat.lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(name, _)| *name == files[2])
            .filter_map(|(_, value)| value.trim().parse::<u64>().ok())
            .fold(0, u64::saturating_add)
    };
    let mut group = base.join(path);
    let mut groups = Vec::new();
    let mut smallest = u64::MAX;
    loop {
        // A version 1 group without a limit reads a page-rounded `i64::MAX`.
        if let (Some(limit), Some(used)) = (read(&group, files[0]), read(&group, files[1]))
            && limit < 1 << 62
        {
            smallest = smallest.min(limit);
            let headroom = limit.saturating_sub(used.saturating_sub(cache(&group)));
            groups.push(GroupLimit { limit, headroom, group: group.clone() });
        }
        if group == base || !group.pop() {
            return (!groups.is_empty()).then_some(MemoryLimit { groups, smallest });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::memory_limit_in;

    /// The limit found, its headroom, its group and the smallest limit.
    type Found<'a> = Option<(u64, u64, &'a str, u64)>;

    /// A fake control group tree: `files` are (group, file, text) under a fresh root.
    fn tree(label: &str, files: &[(&str, &str, &str)]) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("hypha_sys_cgroup_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (group, file, text) in files {
            let dir = root.join(group);
            std::fs::create_dir_all(&dir).expect("a group");
            std::fs::write(dir.join(file), text).expect("a file");
        }
        std::fs::create_dir_all(&root).expect("the root");
        root
    }

    /// The limit with the least headroom of the process's group and its ancestors is the one
    /// a reservation must fit, in version 1 and version 2 alike; its headroom counts the
    /// working set, not the inactive file cache; the smallest limit of the walk is kept;
    /// a group with no limit, a path out of the root, or no group at all gives none.
    #[test]
    fn the_tightest_limit_of_the_group_and_its_ancestors_is_found() {
        let v2 = tree(
            "v2",
            &[
                ("a", "memory.max", "1000\n"),
                ("a", "memory.current", "100\n"),
                ("a/b", "memory.max", "max\n"),
                ("a/b", "memory.current", "50\n"),
                ("a/b/c", "memory.max", "5000\n"),
                ("a/b/c", "memory.current", "4800\n"),
                ("k/d", "memory.max", "800\n"),
                ("k/d", "memory.current", "700\n"),
                ("k/d", "memory.stat", "anon 10\ninactive_file 300\nactive_file 200\nshmem 90\n"),
                ("t", "memory.max", "500\n"),
                ("t", "memory.current", "400\n"),
                ("t/u", "memory.max", "300\n"),
                ("t/u", "memory.current", "200\n"),
                ("outside", "memory.max", "10\n"),
                ("outside", "memory.current", "10\n"),
            ],
        );
        // The text of /proc/self/cgroup, and what it finds.
        let rows: [(&str, Found<'_>); 8] = [
            ("0::/a/b/c\n", Some((5000, 200, "a/b/c", 1000))),
            ("0::/a/b\n", Some((1000, 900, "a", 1000))),
            // 700 charged, 300 of it inactive file cache: a working set of 400 under 800 (the
            // active file cache counts, as the kubelet counts it).
            ("0::/k/d\n", Some((800, 400, "k/d", 800))),
            // A tie keeps the group nearest the process.
            ("0::/t/u\n", Some((300, 100, "t/u", 300))),
            // The `0::` line is version 2's, wherever it stands.
            ("9:cpu:/x\n4:pids:/x\n0::/a/b\n", Some((1000, 900, "a", 1000))),
            // A memory line with no version 1 tree falls back to version 2.
            ("4:memory:/x\n0::/a/b\n", Some((1000, 900, "a", 1000))),
            ("0::/a/../outside\n", None),
            ("0::/x\n", None),
        ];
        for (groups, expected) in rows {
            let found = memory_limit_in(groups, &v2).map(|found| {
                let tight = found.tightest().expect("a group").clone();
                (tight.limit, tight.headroom, tight.group, found.smallest)
            });
            let expected = expected.map(|(limit, headroom, group, smallest)| {
                (limit, headroom, v2.join(group), smallest)
            });
            assert_eq!(found, expected, "{groups:?}");
        }
        assert_eq!(memory_limit_in("", &v2), None, "no line");
        let v1 = tree(
            "v1",
            &[
                ("memory/p", "memory.limit_in_bytes", "9223372036854771712\n"),
                ("memory/p", "memory.usage_in_bytes", "10\n"),
                ("memory/p/q", "memory.limit_in_bytes", "64\n"),
                ("memory/p/q", "memory.usage_in_bytes", "80\n"),
                ("memory/p/r", "memory.limit_in_bytes", "64\n"),
                ("memory/p/r", "memory.usage_in_bytes", "80\n"),
                (
                    "memory/p/r",
                    "memory.stat",
                    "cache 70\nshmem 20\ntotal_shmem 20\ntotal_inactive_file 30\ntotal_active_file 20\ninactive_file 1\n",
                ),
            ],
        );
        let groups = "9:name=systemd:/\n4:cpu,memory:/p/q\n0::/\n";
        let found = memory_limit_in(groups, &v1)
            .and_then(|found| found.tightest().map(|tight| (tight.limit, tight.headroom)));
        assert_eq!(found, Some((64, 0)), "past its limit: no headroom");
        let found = memory_limit_in("4:memory:/p/r\n", &v1)
            .and_then(|found| found.tightest().map(|tight| tight.headroom));
        assert_eq!(
            found,
            Some(14),
            "80 charged less 30 of inactive file cache: a working set of 50"
        );
        assert_eq!(memory_limit_in("4:memory:/p\n", &v1), None, "an unlimited group");
        for root in [v1, v2] {
            std::fs::remove_dir_all(root).expect("remove");
        }
    }
}
