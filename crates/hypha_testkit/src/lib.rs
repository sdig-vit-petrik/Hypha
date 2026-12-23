//! Helpers shared by the tests of the workspace.

mod env;

pub use env::{remove_env, set_env};

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How often [`wait_until`] looks again.
const POLL: Duration = Duration::from_millis(10);

/// Look at `done` every 10 ms until it holds or `limit` has passed; whether it held. The
/// one bounded condition poll of the tests: a test waits for a state, not for a time.
pub fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    loop {
        if done() {
            return true;
        }
        let left = limit.saturating_sub(began.elapsed());
        if left.is_zero() {
            return false;
        }
        std::thread::sleep(POLL.min(left));
    }
}

/// The last suffix [`unique_name`] gave in this process.
static LAST: AtomicU64 = AtomicU64::new(0);

/// A name no other test of this run and no leftover of an earlier run holds:
/// `<label>_<process id>_<n>`, where `n` is the UTC time in nanoseconds, kept unique
/// within this process.
#[must_use]
pub fn unique_name(label: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX));
    let mut previous = LAST.load(Ordering::Relaxed);
    let suffix = loop {
        let next = nanos.max(previous.saturating_add(1));
        match LAST.compare_exchange_weak(previous, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break next,
            Err(current) => previous = current,
        }
    };
    format!("{label}_{}_{suffix}", std::process::id())
}

/// A fresh directory under the system temp directory, removed when it is dropped.
#[derive(Debug)]
pub struct TempDir(PathBuf);

#[expect(clippy::expect_used, reason = "a test whose files cannot be written has failed")]
impl TempDir {
    /// # Panics
    /// When the directory cannot be created.
    #[must_use]
    pub fn new(label: &str) -> Self {
        let directory = std::env::temp_dir().join(unique_name(label));
        std::fs::create_dir_all(&directory).expect("create a temporary directory");
        Self(directory)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Write `text` to the file `relative`, creating the directories it needs; its path.
    ///
    /// # Panics
    /// When the file cannot be written.
    #[expect(clippy::must_use_candidate, reason = "a file that others include is not named again")]
    pub fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.0.join(relative);
        let directory = path.parent().unwrap_or(&self.0);
        std::fs::create_dir_all(directory).expect("create a directory of a temporary file");
        std::fs::write(&path, text).expect("write a temporary file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // A panic here would hide the failure of a test that is unwinding.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::{TempDir, unique_name};

    #[test]
    fn a_temporary_directory_holds_its_files_until_it_is_dropped() {
        let directory = TempDir::new("testkit");
        let file = directory.write("sub/a.toml", "x = 1\n");
        assert_eq!(file, directory.path().join("sub/a.toml"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "x = 1\n");
        let path = directory.path().to_owned();
        drop(directory);
        assert!(!path.exists());
    }

    #[test]
    fn two_names_of_one_label_differ_and_keep_the_label() {
        let first = unique_name("node");
        let second = unique_name("node");
        assert_ne!(first, second);
        assert!(first.starts_with(&format!("node_{}_", std::process::id())), "{first}");
    }
}
