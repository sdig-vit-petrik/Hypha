use super::*;
use hypha_sdk::parameters::ParamValue;
use std::path::PathBuf;

/// The files of a process as `/proc` shows them, in a directory of its own.
pub(crate) struct Process(pub(crate) PathBuf);

impl Process {
    /// A process in the directory `work`, started with `arguments` and `environment`.
    pub(crate) fn new(label: &str, arguments: &str, environment: &[u8]) -> Self {
        let dir = std::env::temp_dir().join(format!("sovd_proc_{}_{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("work")).unwrap();
        // `/proc` gives the real path of the directory.
        let dir = dir.canonicalize().unwrap();
        std::fs::write(dir.join("cmdline"), format!("node\0{arguments}")).unwrap();
        std::fs::write(dir.join("environ"), environment).unwrap();
        std::os::unix::fs::symlink(dir.join("work"), dir.join("cwd")).unwrap();
        std::os::unix::fs::symlink("/", dir.join("root")).unwrap();
        Self(dir)
    }

    pub(crate) fn write(&self, name: &str, text: &str) -> &Self {
        std::fs::write(self.0.join("work").join(name), text).unwrap();
        self
    }

    pub(crate) fn read(&self) -> Result<NodeParameters, NoParameters> {
        NodeParameters::read(&self.0, Duration::ZERO)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_file_is_loaded_as_the_node_loads_it() {
    let process = Process::new("load", "node.toml\0", b"A=1\0HYPHA_TEST_SOVD_SIDE=left\0");
    process
        .write("base.toml", "topic = '/${HYPHA_TEST_SOVD_SIDE}/scan'\nrate = 10\n")
        .write("node.toml", "include = ['base.toml']\nrate = 20\n");
    assert!(std::env::var("HYPHA_TEST_SOVD_SIDE").is_err(), "the server does not have it");
    let read = process.read().unwrap();
    assert_eq!(read.values.value("topic"), Some(&ParamValue::Text("/left/scan".into())));
    assert_eq!(read.values.value("rate"), Some(&ParamValue::Int(20)));
    assert!(!read.changed, "both files are older than the process");
    let older = NodeParameters::read(&process.0, Duration::from_secs(3600)).unwrap();
    assert!(older.changed, "both files were written while the process ran");
}

#[test]
fn parameters_that_are_not_known_give_the_reason() {
    for (label, arguments, text, reason) in [
        ("none", "", "", "without a parameter file"),
        ("two", "node.toml\0--fast\0", "", "not one parameter file"),
        ("flag", "--help\0", "", "not one parameter file"),
        ("missing", "other.toml\0", "", "could not load"),
        ("broken", "node.toml\0", "rate = \n", "could not load"),
        ("unset", "node.toml\0", "a = '${HYPHA_TEST_SOVD_UNSET}'\n", "is unset"),
        ("bytes", "node.toml\0", "a = '${HYPHA_TEST_SOVD_BYTES}'\n", "not readable text"),
    ] {
        let process = Process::new(label, arguments, b"HYPHA_TEST_SOVD_BYTES=caf\xe9\0");
        let error = process.write("node.toml", text).read().unwrap_err().to_string();
        assert!(error.contains(reason), "{label}: {error}");
    }
    let gone = NodeParameters::read(Path::new("/nonexistent"), Duration::ZERO).unwrap_err();
    let cmdline = PathBuf::from("/nonexistent/cmdline");
    assert_eq!(gone, NoParameters::Unreadable(cmdline, io::ErrorKind::NotFound));
}

/// A node in a container has a root of its own, where the same name is another file or none.
#[test]
fn a_file_that_the_node_sees_otherwise_is_not_shown() {
    let process = Process::new("root", "node.toml\0", b"");
    process.write("node.toml", "rate = 10\n");
    let file = process.0.join("work/node.toml");
    let other = process.0.join("other");
    std::fs::remove_file(process.0.join("root")).unwrap();
    std::os::unix::fs::symlink(&other, process.0.join("root")).unwrap();
    let refused = |what: &str| {
        let error = process.read().unwrap_err();
        assert_eq!(error, NoParameters::AnotherFile(process.0.join("work/node.toml")), "{what}");
    };
    refused("no such file");
    let inside = other.join(file.strip_prefix("/").unwrap());
    std::fs::create_dir_all(inside.parent().unwrap()).unwrap();
    std::fs::write(&inside, "rate = 99\n").unwrap();
    refused("another file");
    std::fs::remove_file(&inside).unwrap();
    std::fs::hard_link(&file, &inside).unwrap();
    assert!(process.read().is_ok(), "the same file, as a mount gives it");
}

#[test]
fn a_change_counts_from_the_start_of_the_node_to_now() {
    let at = Duration::from_secs;
    for (changed, now, uptime, expected) in [
        (at(50), at(100), at(40), false),
        (at(60), at(100), at(40), false),
        (at(61), at(100), at(40), true),
        (at(100), at(100), at(40), true),
        // The clock of this boot is not set yet.
        (at(1_700_000_000), at(100), at(40), false),
        (at(50), at(100), at(400), true),
    ] {
        let case = format!("{changed:?} {now:?} {uptime:?}");
        assert_eq!(changed_since_start(changed, now, uptime), expected, "{case}");
    }
}
