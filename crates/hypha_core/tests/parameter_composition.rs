//! Config-file composition: a top-level `include` key merges other TOML files.
#![cfg(test)]

use std::path::{Path, PathBuf};

use hypha_core::parameters::{ParamValue, ParameterLoadError, Parameters};
use hypha_testkit::TempDir;

fn load(path: &Path) -> Parameters {
    Parameters::from_toml_file(path).expect("load composed parameters")
}

fn refused(path: &Path) -> ParameterLoadError {
    Parameters::from_toml_file(path).expect_err("composition must be refused")
}

/// Write `chain_0.toml` to `chain_<count>.toml`, each including the next.
fn write_chain(fixture: &TempDir, count: usize) -> PathBuf {
    for (index, next) in (0..count).zip(1..) {
        fixture
            .write(&format!("chain_{index}.toml"), &format!("include = [\"chain_{next}.toml\"]\n"));
    }
    fixture.write(&format!("chain_{count}.toml"), "leaf = true\n");
    fixture.path().join("chain_0.toml")
}

/// Every file adds its keys to one table, and an include is found from the file that names it.
#[test]
fn an_include_tree_loads_as_one_table() {
    let fixture = TempDir::new("composition_tree");
    fixture.write("sub/a.toml", "include = ['c.toml']\n[drive]\nspeed = 2\n");
    fixture.write("sub/c.toml", "list = [1, 2]\n[drive.limits]\nmax = 9\n");
    fixture.write("c.toml", "wrong = true\n");
    fixture.write("b.toml", "[drive]\nmode = 'safe'\n[drive.limits]\nmin = 1\n");
    let params = load(&fixture.write("root.toml", "include = ['sub/a.toml', 'b.toml']\n"));
    assert_eq!(
        params.names(),
        ["drive.limits.max", "drive.limits.min", "drive.mode", "drive.speed"]
    );
    assert_eq!(params.list_len("list"), Some(2));
    assert_eq!(params.value("drive.limits.max"), Some(&ParamValue::Int(9)));
    assert_eq!(params.value("drive.limits.min"), Some(&ParamValue::Int(1)));
}

/// Load `root` beside `a.toml`, `b.toml` and a `c.toml` with `x = 1`: the refusal, as the
/// name of its file, its key and its reason.
fn refusal(a: &str, b: &str, root: &str) -> (String, String, String) {
    let fixture = TempDir::new("composition_refused");
    fixture.write("a.toml", a);
    fixture.write("b.toml", b);
    fixture.write("c.toml", "x = 1");
    let error = refused(&fixture.write("root.toml", root));
    let file = Path::new(&error.path).strip_prefix(fixture.path()).expect("a file of the fixture");
    (file.display().to_string(), error.key, error.reason)
}

#[test]
fn a_name_that_two_files_give_in_ways_that_do_not_fit_is_refused() {
    const BOTH: &str = "include = ['a.toml', 'b.toml']";
    let cases = [
        // (a.toml, b.toml, root.toml, the file that is refused)
        ("x = 1", "x = 1", BOTH, "root.toml"),
        ("[x]\ny = 1", "x = 1", BOTH, "root.toml"),
        ("x = [1]", "x = [2]", BOTH, "root.toml"),
        // A file that two include is no cycle: its key is there twice.
        ("include = ['c.toml']", "include = ['c.toml']", BOTH, "root.toml"),
        ("[x]\ny = 1", "", "include = ['a.toml']\nx = 1", "root.toml"),
        ("[x]\ny = 1", "", "include = ['a.toml']\n[[x]]\ny = 1", "root.toml"),
        ("[x]\ny = 1", "include = ['a.toml']\nx = 1", "include = ['b.toml']", "b.toml"),
    ];
    for (a, b, root, file) in cases {
        let (refused_file, key, reason) = refusal(a, b, root);
        assert_eq!((refused_file.as_str(), key.as_str()), (file, "x"), "{a:?} {b:?} {root:?}");
        assert_eq!(reason, "conflicts with an included file", "{a:?} {b:?} {root:?}");
    }
}

#[test]
fn an_include_that_cannot_be_read_is_refused_at_the_file_that_names_it() {
    let cases = [
        // (a.toml, root.toml, the file that is refused, its key, part of the reason)
        ("", "include = ['missing.toml']", "root.toml", "include", "missing.toml"),
        ("", "include = 'a.toml'", "root.toml", "include", "array of strings"),
        ("", "include = [1]", "root.toml", "include", "array of strings"),
        ("", "include = ['${HYPHA_TEST_UNSET_K2}']", "root.toml", "include", "is unset"),
        ("x = '${HYPHA_TEST_UNSET_K2}'", "include = ['a.toml']", "a.toml", "x", "is unset"),
        ("", "include = ['root.toml']", "root.toml", "include", "include cycle at"),
        ("include = ['b.toml']", "include = ['a.toml']", "b.toml", "include", "include cycle at"),
    ];
    for (a, root, file, key, part) in cases {
        let (refused_file, refused_key, reason) = refusal(a, "include = ['a.toml']", root);
        assert_eq!((refused_file.as_str(), refused_key.as_str()), (file, key), "{a:?} {root:?}");
        assert!(reason.contains(part), "{a:?} {root:?}: {reason}");
    }
}

#[test]
fn the_nearest_file_wins_over_two_levels_of_overrides() {
    let fixture = TempDir::new("composition_nearest");
    let c =
        fixture.write("deep/c.toml", "[node]\nname = 'c'\n[topic]\nin = '/c'\nout = '/c_out'\n");
    let b = fixture
        .write("b.toml", "include = ['deep/c.toml']\n[node]\nname = 'b'\n[topic]\nin = '/b'\n");
    let root = fixture.write("root.toml", "include = ['b.toml']\n[topic]\nin = '/root'\n");
    let params = load(&root);
    let read = |name: &str| params.value(name).map(ToString::to_string);
    assert_eq!(read("node.name").as_deref(), Some("\"b\""));
    assert_eq!(read("topic.in").as_deref(), Some("\"/root\""));
    assert_eq!(read("topic.out").as_deref(), Some("\"/c_out\""), "not overridden");
    assert_eq!(params.origin_of("topic.in"), Some(fixture.path()));
    assert_eq!(params.origin_of("topic.out"), c.parent());
    let pairs: Vec<_> = params
        .overrides()
        .iter()
        .map(|o| (o.key.as_str(), o.winner.as_path(), o.overridden.as_path()))
        .collect();
    assert_eq!(pairs, [("node.name", &*b, &*c), ("topic.in", &*b, &*c), ("topic.in", &*root, &*b)]);
}

#[test]
fn sixteen_nested_includes_load_and_seventeen_are_refused() {
    let fixture = TempDir::new("composition_depth_ok");
    let root = write_chain(&fixture, 16);
    assert_eq!(load(&root).value("leaf"), Some(&ParamValue::Bool(true)));

    let deep = TempDir::new("composition_depth_too_deep");
    let root = write_chain(&deep, 17);
    let error = refused(&root);
    assert_eq!(error.key, "include");
    assert!(error.path.ends_with("chain_16.toml"), "path: {}", error.path);
    assert!(error.reason.contains("16 levels"), "reason: {}", error.reason);
}

/// A tool reads the file of another process: with its variables, and with every file named.
#[test]
fn a_file_is_read_with_the_environment_given() {
    let fixture = TempDir::new("composition_env_given");
    let sub = fixture.write("sub/a.toml", "topic = '/${HYPHA_TEST_UNSET_K2_GIVEN}/scan'\n");
    let empty = fixture.write("empty.toml", "");
    let root = fixture
        .write("root.toml", "include = ['${HYPHA_TEST_UNSET_K2_GIVEN}/a.toml', 'empty.toml']\n");
    let environment = |name: &str| match name {
        "HYPHA_TEST_UNSET_K2_GIVEN" => Ok("sub".to_owned()),
        _ => Err(std::env::VarError::NotPresent),
    };
    let params = Parameters::from_toml_file_with(&root, environment).expect("load");
    assert_eq!(params.value("topic"), Some(&ParamValue::Text("/sub/scan".into())));
    assert_eq!(params.files(), [root.clone(), sub, empty]);
    assert_eq!(refused(&root).reason, "environment variable `HYPHA_TEST_UNSET_K2_GIVEN` is unset");
    assert!(Parameters::new().files().is_empty());
}

#[test]
fn a_relative_value_of_an_included_file_keeps_its_directory() {
    let fixture = TempDir::new("composition_origin_of_include");
    fixture.write("sub/a.toml", "file = 'data.txt'\n[[sensors]]\nfile = 's.bin'\n");
    let root = fixture.write("root.toml", "include = ['sub/a.toml']\nroot_file = 'r.txt'\n");
    let params = load(&root);
    let sub = fixture.path().join("sub");
    assert_eq!(params.origin_of("file"), Some(sub.as_path()));
    assert_eq!(params.file_of("root_file"), Some(root.as_path()));
    assert_eq!(params.origin_of("sensors"), Some(sub.as_path()));
    assert_eq!(params.origin_of("sensors[0].file"), Some(sub.as_path()));
    assert_eq!(params.origin_of("root_file"), Some(fixture.path()));
    assert_eq!(params.origin_of("missing"), None);
    // The value is what the file says; only the reader resolves it.
    assert_eq!(params.value("file"), Some(&ParamValue::Text("data.txt".into())));
}

/// A file counts each time an include reads it, so a small tree cannot read without end.
#[test]
fn a_composition_reads_at_most_256_included_files() {
    let fixture = TempDir::new("composition_files");
    fixture.write("shared.toml", "[shared]\n");
    let including = |times: usize| {
        let includes = vec!["'shared.toml'"; times].join(", ");
        fixture.write("root.toml", &format!("include = [{includes}]\n"))
    };
    assert!(load(&including(256)).names().is_empty());
    let error = refused(&including(257));
    assert_eq!(error.key, "include");
    assert!(error.reason.contains("more than 256 files"), "reason: {}", error.reason);
}

/// The `path` of the log sink `name`, as the file wrote it after loading.
fn sink_path<'p>(params: &'p Parameters, name: &str) -> Option<&'p str> {
    params.log_table()?.get("sink")?.get(name)?.get("path")?.as_str()
}

#[test]
fn a_relative_sink_path_is_made_absolute_against_the_directory_of_its_file() {
    let fixture = TempDir::new("composition_sink_paths");
    let source = "[log.sink]\nnote = 5\n[log.sink.file]\npath = 'out/run.log'\n\
                  [log.sink.absolute]\npath = '/var/log/run.log'\n[log.sink.blank]\npath = ''\n\
                  [log.sink.no_path]\nlevel = 'info'\n[log.sink.number]\npath = 7\n";
    let root = fixture.write("sub/root.toml", source);
    let params = load(&root);
    let expected = fixture.path().join("sub").join("out/run.log");
    assert_eq!(sink_path(&params, "file"), expected.to_str());
    assert_eq!(sink_path(&params, "absolute"), Some("/var/log/run.log"));
    assert_eq!(sink_path(&params, "blank"), Some(""));
    assert_eq!(sink_path(&params, "no_path"), None);
    let sinks = params.log_table().and_then(|log| log.get("sink")).expect("the sink table");
    assert_eq!(sinks.get("note").and_then(toml::Value::as_integer), Some(5));
    assert_eq!(sinks.get("number").and_then(|sink| sink.get("path")?.as_integer()), Some(7));
}

/// A directory name that is not text cannot be made into a text path: the sink path stays as
/// written. The macOS file system refuses such a name, so only Linux runs this.
#[cfg(target_os = "linux")]
#[test]
fn a_sink_path_stays_as_written_when_its_directory_is_not_text() {
    use std::os::unix::ffi::OsStrExt;

    let fixture = TempDir::new("composition_sink_bytes");
    let directory = fixture.path().join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    std::fs::create_dir_all(&directory).expect("create the directory with a non-text name");
    let root = directory.join("root.toml");
    std::fs::write(&root, "[log.sink.file]\npath = 'out/run.log'\n").expect("write the file");
    let params = load(&root);
    assert_eq!(sink_path(&params, "file"), Some("out/run.log"));
}

/// An environment value that is not text is refused, naming the variable.
#[cfg(unix)]
#[test]
fn a_reference_to_a_variable_that_is_not_text_is_refused() {
    use std::os::unix::ffi::OsStrExt;

    let fixture = TempDir::new("composition_env_bytes");
    hypha_testkit::set_env("HYPHA_TEST_BYTES_K2", std::ffi::OsStr::from_bytes(b"caf\xe9"));
    let root = fixture.write("root.toml", "name = '${HYPHA_TEST_BYTES_K2}'\n");
    let error = refused(&root);
    hypha_testkit::remove_env("HYPHA_TEST_BYTES_K2");
    assert_eq!(error.key, "name");
    assert_eq!(error.reason, "environment variable `HYPHA_TEST_BYTES_K2` is not readable text");
}
