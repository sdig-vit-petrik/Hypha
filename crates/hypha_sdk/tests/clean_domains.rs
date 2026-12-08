//! `hypha clean`'s rules: the resources of a domain nobody uses go, and a domain a live
//! node holds, a domain whose run lives, a domain outside the prefix and the domain
//! "none" stay.
//!
//! It works on scratch domains of its own, `t_<pid of this test>_c..._`, so a clean of
//! the test root `t_` by another run keeps them while this test runs, and removes what
//! it created. The nodes are real: the peer `tests/support/kill_peer.rs` creates a node
//! and a publisher in a domain, and a SIGKILL leaves that domain to a dead node. It
//! needs a writable shared-memory root (`/dev/shm`; `/tmp` on macOS), outside a
//! sandbox.

#![expect(clippy::expect_used, reason = "a failed setup is a test failure")]

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use hypha_sdk::clean::{DomainSelection, KeepReason, clean};

/// A file of `domain` (`""`: the domain "none") that the clean keeps or removes with it.
/// A domain is one directory, `<root>/hypha-<domain>`.
fn domain_file(domain: &str, name: &str) -> PathBuf {
    let directory = if domain.is_empty() { "hypha".to_owned() } else { format!("hypha-{domain}") };
    let root = if cfg!(target_os = "macos") { "/tmp" } else { "/dev/shm" };
    Path::new(root).join(directory).join(name)
}

/// A peer with a node and a publisher in `domain`, started when it said `ready`.
fn start_peer(domain: &str, node: &str) -> Child {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hypha_node_kill_peer"))
        .args(["flood", node, "/clean_probe", "c"])
        .env("HYPHA_DOMAIN", domain)
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn the peer");
    let mut line = String::new();
    BufReader::new(child.stdout.take().expect("the peer's stdout is piped"))
        .read_line(&mut line)
        .expect("read the peer's first line");
    assert_eq!(line.trim(), "ready", "the peer in {domain} did not start");
    child
}

/// SIGKILL: no destructor runs, so the node and its resources stay behind, dead.
fn kill(mut child: Child) {
    child.kill().expect("kill the peer");
    child.wait().expect("reap the peer");
}

fn touch(path: &Path) {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory).expect("create the directory");
    }
    std::fs::write(path, b"").expect("create the file");
}

/// The files of this test that the clean must not remove, removed when the test ends.
struct Scratch {
    prefix: String,
    paths: Vec<PathBuf>,
    holder: Option<Child>,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(holder) = self.holder.take() {
            kill(holder);
        }
        let _ = clean(&DomainSelection::Prefix(self.prefix.clone()));
        for path in &self.paths {
            let _ = std::fs::remove_dir_all(path).or_else(|_| std::fs::remove_file(path));
            // A domain's directory goes with its last file; one that holds others stays.
            let _ = path.parent().map(std::fs::remove_dir);
        }
    }
}

#[test]
fn a_domain_nobody_uses_goes_and_one_in_use_or_outside_the_prefix_stays() {
    let pid = std::process::id();
    let prefix = format!("t_{pid}_cl_");
    let dead = format!("{prefix}1_dead");
    let held = format!("{prefix}1_held");
    let running = format!("{prefix}{pid}_run");
    let other = format!("t_{pid}_cx_other");
    let default_file = domain_file("", &format!("cleantest{pid}"));
    let mut scratch = Scratch {
        prefix: prefix.clone(),
        paths: vec![default_file.clone(), domain_file(&running, "x"), domain_file(&other, "x")],
        holder: None,
    };

    kill(start_peer(&dead, "clean_dead_node"));
    scratch.holder = Some(start_peer(&held, "clean_held_node"));
    let holder_pid = scratch.holder.as_ref().map(std::process::Child::id);
    let dead_file = domain_file(&dead, "x");
    for path in [&dead_file, &default_file, &domain_file(&running, "x"), &domain_file(&other, "x")]
    {
        touch(path);
    }

    let report = clean(&DomainSelection::Prefix(prefix.clone()));

    assert!(report.failures.is_empty(), "failures: {:?}", report.failures);
    let removed: Vec<&str> = report.removed.iter().map(|domain| domain.domain.as_str()).collect();
    assert_eq!(removed, [dead.as_str()], "report: {report:?}");
    let kept: Vec<(&str, &KeepReason)> =
        report.kept.iter().map(|kept| (kept.domain.as_str(), &kept.reason)).collect();
    let alive = KeepReason::NodeAlive {
        name: "clean_held_node".to_owned(),
        pid: holder_pid.and_then(|pid| i32::try_from(pid).ok()),
    };
    let run = KeepReason::RunAlive(pid);
    // `CleanReport::kept` lists the domains by name, so the expected list is sorted by name
    // the same way: the order then does not depend on the pid in the domain names.
    let mut expected = [(held.as_str(), &alive), (running.as_str(), &run)];
    expected.sort_by_key(|(domain, _)| *domain);
    assert_eq!(kept, expected);

    assert!(!dead_file.exists(), "a dead domain's file stays");
    assert!(domain_file(&running, "x").exists(), "the domain of a live run is gone");
    assert!(domain_file(&other, "x").exists(), "a domain outside the prefix is gone");
    assert!(default_file.exists(), "a file of the domain \"none\" is gone");

    let again = clean(&DomainSelection::Prefix(dead.clone()));
    assert!(again.removed.is_empty() && again.kept.is_empty(), "the dead domain left {again:?}");

    kill(scratch.holder.take().expect("the holder runs"));
    let after_holder = clean(&DomainSelection::Exact(held.clone()));
    let removed: Vec<&str> =
        after_holder.removed.iter().map(|domain| domain.domain.as_str()).collect();
    assert_eq!(removed, [held.as_str()], "the held domain once its node died: {after_holder:?}");
}
