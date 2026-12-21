//! Immutable parameter configuration tests.
#![cfg(test)]

mod common;

use hypha_core::parameters::{ParamValue, Parameters, parse_switch, switch_from_env};

const VALID: &str = r#"
enabled = true
speed_limit = 45.5
count = 10
node_name = "wheel_driver"

[drive]
mode = "safe"
"#;

#[test]
fn scalar_parameters_are_flattened_and_typed() {
    let params = common::from_text(VALID, "test.toml").unwrap();
    assert_eq!(params.value("enabled"), Some(&ParamValue::Bool(true)));
    assert_eq!(params.value("speed_limit"), Some(&ParamValue::Float(45.5)));
    assert_eq!(params.value("count"), Some(&ParamValue::Int(10)));
    assert_eq!(params.value("node_name"), Some(&ParamValue::Text("wheel_driver".into())));
    assert_eq!(params.value("drive.mode"), Some(&ParamValue::Text("safe".into())));
}

#[test]
fn malformed_toml_and_non_scalars_are_rejected() {
    assert!(common::from_text("count = ", "syntax.toml").is_err());
    assert!(common::from_text("count=[1, {a = 1}]\n", "array.toml").is_err());
}

#[test]
fn a_number_that_is_not_finite_is_refused_naming_its_key() {
    let refused = [
        ("gain = nan\n", "gain"),
        ("[limits]\nmax = inf\n", "limits.max"),
        ("weights = [1.0, -inf]\n", "weights[1]"),
        ("[[sensors]]\nrate = nan\n", "sensors[0].rate"),
    ];
    for (source, key) in refused {
        let error = common::from_text(source, "finite.toml").unwrap_err();
        assert_eq!((error.key.as_str(), error.reason.as_str()), (key, "the number must be finite"));
    }
}

#[test]
fn environment_references_are_substituted_in_string_values() {
    let params =
        common::from_text("home = '${PATH}/hypha'\nunchanged = '$PATH'\n", "environment.toml")
            .unwrap();
    let path = std::env::var("PATH").unwrap();
    let expected = format!("{path}/hypha");
    assert_eq!(params.value("home"), Some(&ParamValue::Text(expected)));
    assert_eq!(params.value("unchanged"), Some(&ParamValue::Text("$PATH".into())));
}

#[test]
fn an_unset_variable_is_refused_naming_file_key_and_variable() {
    let source = "[ports.inputs.x]\ntopic = '${HYPHA_TEST_VARIABLE_THAT_MUST_NOT_EXIST}'\n";
    let missing = common::from_text(source, "missing.toml").unwrap_err();
    assert!(missing.path.ends_with("missing.toml"), "{}", missing.path);
    assert_eq!(missing.key, "ports.inputs.x.topic");
    assert_eq!(
        missing.reason,
        "environment variable `HYPHA_TEST_VARIABLE_THAT_MUST_NOT_EXIST` is unset"
    );
    let text = missing.to_string();
    assert!(text.starts_with("could not load TOML configuration `"), "{text}");
    assert!(text.ends_with("missing.toml` at `ports.inputs.x.topic`: environment variable `HYPHA_TEST_VARIABLE_THAT_MUST_NOT_EXIST` is unset"), "{text}");
}

#[test]
fn an_empty_variable_is_refused_naming_file_key_and_variable() {
    hypha_testkit::set_env("HYPHA_TEST_EMPTY_VARIABLE_K2", "");
    let source = "[[sensors]]\ntopic = '/imu${HYPHA_TEST_EMPTY_VARIABLE_K2}'\n";
    let empty = common::from_text(source, "empty.toml").unwrap_err();
    hypha_testkit::remove_env("HYPHA_TEST_EMPTY_VARIABLE_K2");
    assert!(empty.path.ends_with("empty.toml"), "{}", empty.path);
    assert_eq!(empty.key, "sensors[0].topic");
    assert_eq!(empty.reason, "environment variable `HYPHA_TEST_EMPTY_VARIABLE_K2` is empty");
}

#[test]
fn invalid_environment_references_are_rejected() {
    let unterminated = common::from_text("value = '${PATH'\n", "unterminated.toml").unwrap_err();
    assert_eq!(unterminated.reason, "unterminated environment reference");

    let invalid = common::from_text("value = '${BAD-NAME}'\n", "invalid.toml").unwrap_err();
    assert_eq!(invalid.reason, "invalid environment variable name");
}

#[test]
fn configuration_can_be_loaded_from_a_file() {
    let path =
        std::env::temp_dir().join(format!("hypha_core_parameters_{}.toml", std::process::id()));
    std::fs::write(&path, VALID).expect("write fixture");
    let params = Parameters::from_toml_file(&path).expect("load fixture");
    std::fs::remove_file(&path).expect("remove fixture");
    assert_eq!(params.value("count"), Some(&ParamValue::Int(10)));
    assert!(Parameters::from_toml_file(&path).is_err());
}

#[test]
fn a_value_keeps_the_type_the_file_gave_it() {
    let params =
        common::from_text("quoted = \"5\"\nnumber = 5\nflag = true\n", "typed.toml").unwrap();

    assert_eq!(params.value("quoted"), Some(&ParamValue::Text("5".into())));
    assert_eq!(params.value("number"), Some(&ParamValue::Int(5)));
    assert_eq!(params.value("flag"), Some(&ParamValue::Bool(true)));
}

const WITH_LOG: &str = r#"
speed = 1

[log]
level = "info"
sinks = ["console", "file"]

[log.file]
path = "node.log"
max_size = 1048576
"#;

#[test]
fn the_log_table_stays_out_of_the_flat_parameters() {
    let params = common::from_text(WITH_LOG, "log.toml").unwrap();
    assert!(!params.has("log.level"));
    assert!(params.value("log.level").is_none());
    assert!(params.value("log.file.path").is_none());
    assert_eq!(params.names(), vec!["speed"]);
    assert_eq!(params.iter().count(), 1);
}

#[test]
fn the_log_table_is_returned_unchanged() {
    let params = common::from_text(WITH_LOG, "log.toml").unwrap();
    let parsed: toml::Table = toml::from_str(WITH_LOG).unwrap();
    assert_eq!(params.log_table(), parsed.get("log").and_then(toml::Value::as_table));
}

#[test]
fn a_file_without_a_log_table_gives_none() {
    let params = common::from_text(VALID, "plain.toml").unwrap();
    assert!(params.log_table().is_none());
}

#[test]
fn a_log_value_that_is_not_a_table_is_refused() {
    let error = common::from_text("log = \"debug\"\n", "bad.toml").unwrap_err();
    assert_eq!(error.key, "log");
    assert!(error.path.ends_with("bad.toml"), "{}", error.path);
    assert!(error.reason.contains("table"), "{}", error.reason);
}

#[test]
fn reserved_names_are_node_name_only() {
    let source = r#"
use_sim_time = true
rate_hz = 50
extra = "typo"

[node]
name = "planner"
unexpected = 1

[controller]
kp = 1.0
ki = 0.2
"#;
    let params = common::from_text(source, "unread.toml").unwrap();
    assert_eq!(params.value("rate_hz"), Some(&ParamValue::Int(50)));
    assert!(params.value("controller.kp").is_some());

    assert_eq!(
        params.unread_keys(),
        vec!["controller.ki", "extra", "node.unexpected", "use_sim_time"]
    );
    assert_eq!(params.unread_keys_under("controller"), vec!["controller.ki"]);
    assert_eq!(params.unread_keys_under("node"), vec!["node.unexpected"]);
}

#[test]
fn is_read_reports_a_read_without_making_one() {
    let params = common::from_text("kp = 1.0\nki = 0.2\n", "is_read.toml").unwrap();
    assert!(params.value("kp").is_some());

    assert!(params.is_read("kp"));
    assert!(!params.is_read("ki"));
    assert!(!params.is_read("absent"));
    assert_eq!(params.unread_keys(), vec!["ki"]);
}

/// `ignore` keeps a key, a table or a list entry out of the unread keys (#119).
#[test]
fn an_ignored_name_covers_what_is_under_it_and_may_be_absent() {
    let source =
        "typo = 1\nposes = 2\n[pose]\nstale = 0.1\n[[sensors]]\ntopic = '/imu'\nrate = 10\n";
    let params = common::from_text(source, "ignore.toml").unwrap();
    assert!(params.ignore("pose"));
    assert!(params.ignore("sensors[0].rate"));
    assert!(params.ignore("not_in_the_file"));
    assert!(!params.ignore("pose"), "a name is ignored once");
    assert_eq!(params.unread_keys(), vec!["poses", "sensors[0].topic", "typo"]);
    assert_eq!(params.unread_keys_under("pose"), Vec::<String>::new());
}

/// An unread key stands for the name that a read asked for and did not find (#969).
#[test]
fn an_unread_key_is_matched_to_the_missing_name_it_most_likely_stands_for() {
    let source = "max_sped = 3.0\nrate_hz = 50\nretired = 1\nmax_range = 9\nweigths = [1]\n\
                  [[sensors]]\ntopik = '/imu'\n";
    let params = common::from_text(source, "meant.toml").unwrap();
    assert_eq!(params.meant_by("max_sped"), None, "nothing was asked for yet");
    for asked in ["max_speed", "max_spread", "cycle.rate_hz", "max_range", "sensors[0].topic"] {
        // `max_range` is set, so it is found and suggests nothing.
        assert_eq!(params.value(asked).is_some(), asked == "max_range", "{asked}");
    }
    assert!(params.list_len("weights").is_none(), "a missing list is noted too");
    let meant = [
        ("max_sped", Some("max_speed"), "the nearest spelling in its table"),
        ("rate_hz", Some("cycle.rate_hz"), "the same name in another table"),
        ("weigths", Some("weights"), "two edits in seven characters"),
        ("retired", None, "no missing name is near"),
        ("sensors[0].topik", Some("sensors[0].topic"), "a field of a list entry"),
        ("max_range", None, "it is not a name for itself"),
    ];
    for (unread, expected, case) in meant {
        assert_eq!(params.meant_by(unread).as_deref(), expected, "{case}");
    }
}

/// The debug form of a parameter set shows the keys it read and ignored (#193).
#[test]
fn the_debug_form_lists_the_read_and_the_ignored_keys() {
    let params = common::from_text(VALID, "test.toml").unwrap();
    assert!(params.value("count").is_some());
    assert!(params.ignore("drive"));
    let debug = format!("{params:?}");
    assert!(debug.contains("read_values: {\"count\"}"), "{debug}");
    assert!(debug.contains("ignored: {\"drive\"}"), "{debug}");
}

/// An on/off environment variable: unset is off, a switch word is its value, and any other
/// value stops the process with a message that names the variable.
#[test]
fn a_switch_variable_is_read_from_the_environment() {
    assert_eq!(switch_from_env("HYPHA_TEST_SWITCH_UNSET"), Ok(false));
    hypha_testkit::set_env("HYPHA_TEST_SWITCH_ON", "TRUE");
    assert_eq!(switch_from_env("HYPHA_TEST_SWITCH_ON"), Ok(true));
    hypha_testkit::set_env("HYPHA_TEST_SWITCH_BAD", "yes");
    assert_eq!(
        switch_from_env("HYPHA_TEST_SWITCH_BAD"),
        parse_switch("HYPHA_TEST_SWITCH_BAD", "yes")
    );
    assert!(
        switch_from_env("HYPHA_TEST_SWITCH_BAD").is_err_and(|message| message.contains("'yes'"))
    );
}

#[cfg(unix)]
#[test]
fn a_switch_variable_that_is_not_text_is_refused() {
    use std::os::unix::ffi::OsStrExt;

    hypha_testkit::set_env("HYPHA_TEST_SWITCH_BYTES", std::ffi::OsStr::from_bytes(b"1\xff"));
    assert_eq!(
        switch_from_env("HYPHA_TEST_SWITCH_BYTES"),
        Err("HYPHA_TEST_SWITCH_BYTES is not readable text".to_string())
    );
}
