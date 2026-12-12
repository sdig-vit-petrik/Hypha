//! The user this process runs as.

/// The effective user id of this process.
#[must_use]
pub fn effective_uid() -> u32 {
    // SAFETY: `geteuid` has no precondition and cannot fail.
    unsafe { libc::geteuid() }
}

/// The memory limit of a control group of this process and what is left under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLimit {
    /// The limit, in bytes.
    pub limit: u64,
    /// The limit less the group's charged memory, in bytes; zero at or past the limit.
    pub headroom: u64,
    /// The group's directory.
    pub group: std::path::PathBuf,
}

/// The tightest memory limit of this process's control group and its ancestors: the one with
/// the least headroom. `None` with no limit, no readable control group, or off Linux. A tmpfs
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
/// group and `root/memory` exists (`memory.limit_in_bytes`, `memory.usage_in_bytes`), else
/// version 2 at `root` (`memory.max`, `memory.current`). Each group from the process's own
/// up to the root is read; one whose files are missing or say `max` has no limit.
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
    let (base, path, files) = match line(&|controllers| {
        controllers.split(',').any(|c| c == "memory")
    }) {
        Some(path) if v1.is_dir() => (v1, path, ("memory.limit_in_bytes", "memory.usage_in_bytes")),
        _ => (root.to_path_buf(), line(&str::is_empty)?, ("memory.max", "memory.current")),
    };
    let read = |dir: &std::path::Path, name: &str| -> Option<u64> {
        std::fs::read_to_string(dir.join(name)).ok()?.trim().parse().ok()
    };
    let mut group = base.join(path);
    let mut tightest: Option<MemoryLimit> = None;
    loop {
        // A version 1 group without a limit reads a page-rounded `i64::MAX`.
        if let (Some(limit), Some(used)) = (read(&group, files.0), read(&group, files.1))
            && limit < 1 << 62
        {
            let headroom = limit.saturating_sub(used);
            if tightest.as_ref().is_none_or(|tight| headroom < tight.headroom) {
                tightest = Some(MemoryLimit { limit, headroom, group: group.clone() });
            }
        }
        if group == base || !group.pop() || !group.starts_with(&base) {
            return tightest;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MemoryLimit, memory_limit_in};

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
    /// a reservation must fit, in version 1 and version 2 alike; a group with no limit, or no
    /// group at all, gives none.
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
            ],
        );
        let found = memory_limit_in("0::/a/b/c\n", &v2).expect("a limit");
        assert_eq!((found.limit, found.headroom), (5000, 200), "c is tighter than a");
        assert_eq!(found.group, v2.join("a/b/c"));
        let found = memory_limit_in("0::/a/b\n", &v2).expect("a limit");
        assert_eq!((found.limit, found.headroom), (1000, 900), "b has none; a has one");
        let ancestor = tree(
            "ancestor",
            &[
                ("a", "memory.max", "1000\n"),
                ("a", "memory.current", "950\n"),
                ("a/b", "memory.max", "5000\n"),
                ("a/b", "memory.current", "100\n"),
            ],
        );
        let found = memory_limit_in("0::/a/b\n", &ancestor).expect("a limit");
        assert_eq!((found.limit, found.headroom), (1000, 50), "the ancestor is tighter");
        std::fs::remove_dir_all(ancestor).expect("remove");
        assert_eq!(memory_limit_in("0::/x\n", &v2), None, "no readable group");
        assert_eq!(memory_limit_in("", &v2), None, "no line");
        let v1 = tree(
            "v1",
            &[
                ("memory/p", "memory.limit_in_bytes", "9223372036854771712\n"),
                ("memory/p", "memory.usage_in_bytes", "10\n"),
                ("memory/p/q", "memory.limit_in_bytes", "64\n"),
                ("memory/p/q", "memory.usage_in_bytes", "80\n"),
            ],
        );
        let groups = "9:name=systemd:/\n4:cpu,memory:/p/q\n0::/\n";
        let expected = MemoryLimit { limit: 64, headroom: 0, group: v1.join("memory/p/q") };
        assert_eq!(memory_limit_in(groups, &v1), Some(expected), "past its limit: no headroom");
        assert_eq!(memory_limit_in("4:memory:/p\n", &v1), None, "an unlimited group");
        for root in [v1, v2] {
            std::fs::remove_dir_all(root).expect("remove");
        }
    }
}
