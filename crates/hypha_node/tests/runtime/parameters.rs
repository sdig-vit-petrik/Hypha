//! A node's parameters through the safe reads: a scalar, a list's length and an element or
//! one of its fields, as found, absent or of another shape; the keys ignored by the file and
//! by code; and the files a node refuses. The values and the composition of the files are
//! tested in `hypha_core` (`tests/parameters.rs`, `parameter_lists.rs`, `parameter_unused.rs`);
//! the C out-parameter and text rules stay in `hypha_ffi/tests/parameter_*.rs`.

use hypha_core::parameters::ParamValue::{self, Bool, Float, Int, Text};
use hypha_node::safe::{self, Error, ParamRead};

use crate::common::Bus;

const PARAMETERS: &str = "names = [\"imu\", \"gps\"]
counts = [1, -2]
rates = [0.5, 1.5]
flags = [true, false]
empty = []
port = 7
ratio = 0.5
whole_float = 5.0
big = -9000000000
quoted = \"5\"

[[sensors]]
topic = \"/imu\"
rate = 100
limits.max = 5

[[sensors]]
topic = \"/gps\"
rate = 10
";

/// A read as the test compares it: the value found, or `Absent` or `Malformed`.
fn read(found: ParamRead<&ParamValue>) -> ParamRead<ParamValue> {
    match found {
        ParamRead::Found(value) => ParamRead::Found(value.clone()),
        ParamRead::Absent => ParamRead::Absent,
        ParamRead::Malformed => ParamRead::Malformed,
    }
}

#[test]
fn a_read_finds_the_stored_value_or_says_absent_or_of_another_shape() {
    use ParamRead::{Absent, Found, Malformed};
    let bus = Bus::with_parameters("parameters", PARAMETERS);
    let config = safe::node_config(&bus.node);
    let text = |value: &str| Found(Text(value.to_owned()));
    // (list, index, field; an empty list name reads the scalar `field`)
    let values = [
        ("", 0, "port", Found(Int(7)), "a scalar"),
        ("", 0, "big", Found(Int(-9_000_000_000)), "a large integer"),
        ("", 0, "ratio", Found(Float(0.5)), "a float"),
        ("", 0, "whole_float", Found(Float(5.0)), "a whole float stays a float"),
        ("", 0, "quoted", text("5"), "text that looks like a number stays text"),
        ("", 0, "never_set", Absent, "a parameter nobody set"),
        ("", 0, "counts", Malformed, "a list read as a scalar"),
        ("counts", 1, "", Found(Int(-2)), "a scalar element"),
        ("rates", 1, "", Found(Float(1.5)), "a float element"),
        ("flags", 0, "", Found(Bool(true)), "a bool element"),
        ("names", 1, "", text("gps"), "a text element"),
        ("sensors", 0, "topic", text("/imu"), "a field of a table element"),
        ("sensors", 1, "rate", Found(Int(10)), "a field of the second element"),
        ("sensors", 0, "limits.max", Found(Int(5)), "a dotted field is one flat key"),
        ("sensors", 0, "", Malformed, "a table element read as a scalar"),
        ("counts", 2, "", Absent, "an index past the end"),
        ("never_set", 0, "", Absent, "a missing list"),
        ("sensors", 1, "limits.max", Absent, "a field this element does not set"),
        ("sensors", 0, "no_such_field", Absent, "an unknown field"),
        ("counts", 0, "field_on_scalar", Absent, "a scalar element has no fields"),
        ("sensors", 5, "topic", Absent, "an index past the end of a table list"),
    ];
    for (list, index, field, expected, case) in values {
        let found = if list.is_empty() {
            safe::config_value(config, field)
        } else {
            safe::config_list_value(config, list, index, field)
        };
        assert_eq!(read(found), expected, "{case}");
    }
    let lengths = [
        ("sensors", Found(2), "a list of tables"),
        ("names", Found(2), "a list of scalars"),
        ("empty", Found(0), "an empty list"),
        ("never_set", Absent, "a missing list"),
        ("port", Malformed, "a scalar is not a list"),
    ];
    for (list, expected, case) in lengths {
        assert_eq!(safe::config_list_len(config, list), expected, "{case}");
    }
}

#[test]
fn unread_keys_are_named_with_their_file_and_their_likely_name_until_each_is_ignored() {
    let included = std::env::temp_dir()
        .join(format!("{}.toml", hypha_testkit::unique_name("ignore_included")));
    std::fs::write(&included, "[diagnostic_updater]\nperiod = 0.5\n").expect("the included file");
    let table =
        format!("include = ['{}']\n[model_params]\nprecison = 'fp32'\n", included.display());
    let path = std::env::temp_dir().join(format!("{}.toml", hypha_testkit::unique_name("ignore")));
    std::fs::write(&path, table).expect("the parameter file");
    let path = path.to_str().expect("a UTF-8 path");
    // Before the node, as an application reads its configuration while it is built.
    let config = safe::config_create(Some(path)).expect("a configuration");
    assert_eq!(safe::config_ignore(&config, "", "everything"), Err(Error::InvalidArgument));
    assert_eq!(safe::config_ignore(&config, "model_params", ""), Err(Error::InvalidArgument));
    assert_eq!(
        safe::config_unread_keys(&config, ""),
        "diagnostic_updater.period\nmodel_params.precison"
    );
    assert_eq!(safe::config_value(&config, "model_params.precision"), ParamRead::Absent);
    assert_eq!(
        safe::config_check_unread(&config),
        Err(format!(
            "unread parameter(s) in {path}: diagnostic_updater.period (set in {}), \
             model_params.precison (did you mean `model_params.precision`?); \
             delete or comment out a key the node does not need",
            included.display()
        ))
    );
    safe::config_ignore(&config, "model_params", "no TensorRT in this build").expect("an ignore");
    let name = hypha_testkit::unique_name("ignore");
    let node = safe::node_create(hypha_replay::source(), &name, Some(path), Some(&config))
        .expect("a node");
    // After the node, through the node's own configuration.
    let shared = safe::node_config(&node);
    safe::config_ignore(shared, "diagnostic_updater.period", "set in code").expect("an ignore");
    assert_eq!(safe::config_unread_keys(shared, ""), "");
    assert_eq!(safe::config_check_unread(shared), Ok(()));
    safe::node_destroy(&node);
    std::fs::remove_file(path).unwrap_or_default();
    std::fs::remove_file(included).unwrap_or_default();
}

#[test]
fn a_node_takes_its_name_from_an_included_file_and_refuses_a_file_it_cannot_load() {
    let included = format!("{}.toml", hypha_testkit::unique_name("node_name"));
    let directory = std::env::temp_dir();
    std::fs::write(directory.join(&included), "[node]\nname = \"composed_from_include\"\n")
        .expect("the included file");
    let bus = Bus::with_parameters("code_name", &format!("include = [\"{included}\"]\n"));
    assert_eq!(safe::node_name(&bus.node), "composed_from_include");
    std::fs::remove_file(directory.join(included)).unwrap_or_default();
    let refused = [
        ("broken = [\n", "a file that is not TOML"),
        ("rate = nan\n", "a number that is not finite"),
    ];
    for (table, case) in refused {
        let path = directory.join(format!("{}.toml", hypha_testkit::unique_name("refused")));
        std::fs::write(&path, table).expect("the parameter file");
        let created = safe::node_create(
            hypha_replay::source(),
            &hypha_testkit::unique_name("refused"),
            path.to_str(),
            None,
        );
        std::fs::remove_file(&path).unwrap_or_default();
        assert_eq!(created.map(drop).err(), Some(Error::InvalidArgument), "{case}");
    }
}

#[test]
fn a_file_name_key_resolves_against_its_file_and_a_key_that_holds_none_is_refused() {
    let directory = std::env::temp_dir();
    let path = directory.join(format!("{}.toml", hypha_testkit::unique_name("resolve")));
    std::fs::write(
        &path,
        "model = \"net.onnx\"\nport = 7\nblank = \"\"\n[[sensors]]\nfile = \"imu.bin\"\ngain = 2\n",
    )
    .expect("the parameter file");
    let config = safe::config_create(path.to_str()).expect("a configuration");
    std::fs::remove_file(&path).unwrap_or_default();
    let resolved = |name: &str| directory.join(name).to_str().map(str::to_owned);
    assert_eq!(safe::config_resolve_key(&config, "model").ok(), resolved("net.onnx"));
    assert_eq!(safe::config_resolve_key(&config, "sensors[0].file").ok(), resolved("imu.bin"));
    let refused = [
        ("port", "a number is no file name"),
        ("blank", "an empty file name names nothing"),
        ("never_set", "a key nobody set"),
        ("sensors[0].gain", "a number in a list element"),
        ("sensors[0]", "a table element holds no file name"),
        ("sensors[1].file", "an index past the end of the list"),
        ("sensors[x].file", "an index that is no number"),
        ("sensors[].file", "an empty index"),
        ("sensors[0]file", "a field without the dot"),
        ("sensors[0].", "a dot without a field"),
    ];
    for (key, case) in refused {
        assert_eq!(safe::config_resolve_key(&config, key), Err(Error::InvalidArgument), "{case}");
    }
}

#[test]
fn a_key_ignored_twice_or_never_set_is_accepted() {
    let path =
        std::env::temp_dir().join(format!("{}.toml", hypha_testkit::unique_name("ignore_twice")));
    std::fs::write(&path, "[model_params]\nprecision = 'fp32'\n").expect("the parameter file");
    let config = safe::config_create(path.to_str()).expect("a configuration");
    std::fs::remove_file(&path).unwrap_or_default();
    assert_eq!(safe::config_unread_keys(&config, ""), "model_params.precision");
    assert_eq!(safe::config_ignore(&config, "model_params", "first reason"), Ok(()));
    assert_eq!(safe::config_ignore(&config, "model_params", "second reason"), Ok(()));
    assert_eq!(safe::config_ignore(&config, "never_set", "a key no file sets"), Ok(()));
    assert_eq!(safe::config_unread_keys(&config, ""), "");
}
