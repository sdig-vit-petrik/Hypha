//! Native TOML arrays: a list of tables or of scalars, read by name and index.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a failing test stops with its message"
)]

use std::path::PathBuf;

mod common;

use hypha_core::parameters::{ListElement, ParamValue, ParameterLoadError, Parameters};

const TOPIC_VARIABLE: &str = "HYPHA_TEST_LIST_TOPIC";
const NESTED_REASON: &str = "a list cannot hold a list; put it in a field of a table element";
const MIXED_REASON: &str = "a list cannot mix scalars and tables";
const CONFLICT_REASON: &str = "conflicts with scalar";

/// A directory under the system temp directory. It is removed when the test ends.
struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("hypha_lists_{}_{label}", std::process::id()));
        // A fixture left by an earlier run may be absent; that is the normal case.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create fixture directory");
        Self { dir }
    }

    fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.dir.join(relative);
        std::fs::write(&path, text).expect("write fixture file");
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Cleanup must not panic while a failing test is already unwinding.
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn load(source: &str) -> Parameters {
    common::from_text(source, "lists.toml").expect("load lists")
}

fn refused(source: &str) -> ParameterLoadError {
    common::from_text(source, "lists.toml").expect_err("the list must be refused")
}

fn table_element<'a>(params: &'a Parameters, name: &str, index: usize) -> &'a Parameters {
    params.list_element(name, index).and_then(ListElement::table).expect("a table element")
}

fn text(value: &str) -> ParamValue {
    ParamValue::Text(value.to_string())
}

#[test]
fn an_array_of_tables_keeps_toml_order_and_exposes_each_table() {
    let params = load(
        "[[sensors]]\ntopic = \"/imu\"\nrate = 100\n\n[[sensors]]\ntopic = \"/gps\"\nrate = 10\n",
    );
    assert_eq!(params.list_len("sensors"), Some(2));
    assert!(params.list_element("sensors", 2).is_none());
    let first = table_element(&params, "sensors", 0);
    assert_eq!(first.value("topic"), Some(&ParamValue::Text("/imu".into())));
    assert_eq!(first.value("rate"), Some(&ParamValue::Int(100)));
    assert_eq!(first.names(), ["rate", "topic"]);
    assert!(params.list_element("sensors", 0).and_then(ListElement::scalar).is_none());
    assert_eq!(
        table_element(&params, "sensors", 1).value("topic"),
        Some(&ParamValue::Text("/gps".into()))
    );
}

#[test]
fn an_array_of_scalars_gives_scalar_elements() {
    let params = load(
        "sensors = [\"imu\", \"gps\"]\ncounts = [1, 2]\nrates = [0.5, 1.5]\nflags = [true, false]\n",
    );
    let scalar = |name: &str, index: usize| {
        params.list_element(name, index).and_then(ListElement::scalar).cloned()
    };
    assert_eq!(scalar("sensors", 1), Some(text("gps")));
    assert_eq!(scalar("counts", 0), Some(ParamValue::Int(1)));
    assert_eq!(scalar("rates", 1), Some(ParamValue::Float(1.5)));
    assert_eq!(scalar("flags", 1), Some(ParamValue::Bool(false)));
    assert!(params.list_element("counts", 0).and_then(ListElement::table).is_none());
}

#[test]
fn an_empty_array_is_a_list_of_length_zero() {
    let params = load("sensors = []\n");
    assert_eq!(params.list_len("sensors"), Some(0));
    assert!(params.list_element("sensors", 0).is_none());
    assert_eq!(params.list_names(), ["sensors"]);
}

#[test]
fn a_list_under_a_table_takes_the_dotted_name() {
    let params = load("[ports]\nsensors = [\"imu\"]\n");
    assert_eq!(params.list_len("ports.sensors"), Some(1));
    assert_eq!(params.list_len("sensors"), None);
    assert_eq!(params.list_names(), ["ports.sensors"]);
}

#[test]
fn environment_references_fill_scalar_and_table_list_elements() {
    hypha_testkit::set_env(TOPIC_VARIABLE, "/from_env");
    let params = load(
        "names = [\"${HYPHA_TEST_LIST_TOPIC}\"]\n[[sensors]]\ntopic = \"${HYPHA_TEST_LIST_TOPIC}/imu\"\n",
    );
    assert_eq!(
        params.list_element("names", 0).and_then(ListElement::scalar),
        Some(&text("/from_env"))
    );
    let topic = table_element(&params, "sensors", 0).value("topic");
    assert_eq!(topic, Some(&text("/from_env/imu")));
}

#[test]
fn a_missing_environment_variable_names_the_element_field() {
    let err = refused("[[sensors]]\ntopic = \"${HYPHA_TEST_LIST_UNSET}\"\n");
    assert_eq!(err.key, "sensors[0].topic");
}

#[test]
fn a_duplicate_list_across_included_files_is_refused() {
    let fixture = Fixture::new("replace");
    fixture.write("a.toml", "[limits]\nmax = 1\n[[cells]]\nid = 1\n[[cells]]\nid = 2\n");
    fixture.write("b.toml", "[limits]\nmin = 0\n[[cells]]\nid = 3\n");
    let root = fixture.write("root.toml", "include = [\"a.toml\", \"b.toml\"]\n");
    let err = Parameters::from_toml_file(&root).expect_err("duplicate list must be refused");
    assert_eq!(err.key, "cells");
    assert!(err.reason.contains("conflict"), "{}", err.reason);
}

#[test]
fn a_root_list_replaces_an_include_list() {
    let fixture = Fixture::new("root_list");
    fixture.write("a.toml", "names = [\"x\", \"y\"]\n[[cells]]\nid = 1\n[[cells]]\nid = 2\n");
    let root =
        fixture.write("root.toml", "include = [\"a.toml\"]\nnames = [\"z\"]\n[[cells]]\nid = 3\n");
    let params = Parameters::from_toml_file(&root).expect("the root list replaces the include's");
    assert_eq!(params.list_len("cells"), Some(1));
    assert_eq!(params.list_len("names"), Some(1));
}

#[test]
fn an_included_file_with_a_mixed_list_is_refused() {
    let fixture = Fixture::new("malformed");
    fixture.write("bad.toml", "sensors = [1, { topic = \"x\" }]\n");
    let root = fixture.write("root.toml", "include = [\"bad.toml\"]\n");
    let err = Parameters::from_toml_file(&root).expect_err("a mixed list is refused");
    assert_eq!(err.key, "sensors");
    assert_eq!(err.reason, MIXED_REASON);
}

#[test]
fn a_list_that_mixes_scalars_and_tables_is_refused_either_way() {
    for source in ["sensors = [1, { topic = \"x\" }]\n", "sensors = [{ topic = \"x\" }, 1]\n"] {
        let err = refused(source);
        assert_eq!(err.key, "sensors");
        assert_eq!(err.reason, MIXED_REASON);
    }
}

#[test]
fn an_array_inside_a_scalar_element_is_refused() {
    let err = refused("sensors = [[1, 2]]\n");
    assert_eq!(err.key, "sensors[0]");
    assert_eq!(err.reason, NESTED_REASON);
}

#[test]
fn an_array_inside_a_table_element_is_read_by_the_name_of_its_element() {
    let params = load(
        "[[sensors]]\nname = \"a\"\ngains = [1.5, 2.5]\n[[sensors]]\nname = \"b\"\ngains = [3.0]\n",
    );
    assert!(params.has_list("sensors[0].gains"));
    assert_eq!(params.list_len("sensors[0].gains"), Some(2));
    assert_eq!(params.list_len("sensors[1].gains"), Some(1));
    assert_eq!(params.list_len("sensors[2].gains"), None);
    assert_eq!(params.list_len("sensors[0].absent"), None);
    let second = params.list_element("sensors[0].gains", 1).and_then(ListElement::scalar);
    assert_eq!(second, Some(&ParamValue::Float(2.5)));
    assert!(params.list_element("sensors[0].gains", 2).is_none());
}

#[test]
fn a_scalar_of_a_table_element_is_read_by_the_name_of_its_element() {
    let params = load("[[sensors]]\ntopic = \"/imu\"\n[sensors.limits]\nmax = 5\n");
    assert!(params.has("sensors[0].topic"));
    assert!(!params.has("sensors[0].absent"));
    assert!(!params.has("sensors[1].topic"));
    assert_eq!(params.value("sensors[0].limits.max"), Some(&ParamValue::Int(5)));
    assert_eq!(params.value("sensors[0].topic"), Some(&text("/imu")));
    assert!(params.value("sensors[1].topic").is_none());
    assert!(params.unread_keys().is_empty(), "the reads marked the keys of the element");
}

#[test]
fn a_list_of_tables_inside_a_table_element_is_read_the_same_way() {
    let params = load(
        "[[goals]]\nname = \"pick\"\n[[goals.waypoints]]\nx = 1.0\n[[goals.waypoints]]\nx = 2.0\n",
    );
    assert_eq!(params.list_len("goals[0].waypoints"), Some(2));
    let second = table_element(&params, "goals[0].waypoints", 1);
    assert_eq!(second.value("x"), Some(&ParamValue::Float(2.0)));
}

#[test]
fn unread_keys_name_an_array_inside_a_table_element() {
    let params = load("[[sensors]]\nname = \"a\"\ngains = [1.5, 2.5]\nunused = [7]\n");
    assert_eq!(params.list_len("sensors[0].gains"), Some(2));
    assert!(params.list_element("sensors[0].gains", 0).is_some());
    assert_eq!(
        params.unread_keys(),
        vec!["sensors[0].gains[1]", "sensors[0].name", "sensors[0].unused"]
    );
}

#[test]
fn an_array_inside_an_array_inside_a_table_element_is_refused_with_the_full_key() {
    let err = refused("[[sensors]]\ninner = [[1]]\n");
    assert_eq!(err.key, "sensors[0].inner[0]");
    assert_eq!(err.reason, NESTED_REASON);
    let err = refused("[[sensors]]\ninner = [1, { x = 1 }]\n");
    assert_eq!(err.key, "sensors[0].inner");
    assert_eq!(err.reason, MIXED_REASON);
}

#[test]
fn key_hint_names_the_nearest_scopes_that_set_the_key_and_reads_nothing() {
    // `max_queue_size` after a `[table]` header belongs to that table (#448).
    let params = load(
        "[height_filter]\nmax_queue_size = 3\nrate = 1\n[a.b]\nrate = 2\n[c]\nrate = 3\n\
         weights = [1]\n[[sensors]]\nid = 1\n[sensors.limits]\nmax = 2\n",
    );
    let cases: [(&str, Option<&str>); 9] = [
        ("max_queue_size", Some("found in [height_filter]")),
        ("rate", Some("found in [c] and in [height_filter]")),
        ("filter.rate", Some("found in [c] and in [height_filter]")),
        ("a.b.rate", None),
        ("c.weights", None),
        ("weights", Some("found in [c]")),
        ("height_filter.max", None),
        ("sensors[0].max", Some("found in [limits]")),
        ("sensors[0].id", None),
    ];
    for (name, hint) in cases {
        assert_eq!(params.key_hint(name).as_deref(), hint, "{name}");
    }
    let top = load("rate = 1\n[c]\nother = 3\n");
    assert_eq!(top.key_hint("c.rate").as_deref(), Some("found at the top level"));
    assert_eq!(top.key_hint("c.never"), None);
    assert_eq!(top.unread_keys().len(), 2, "the hint reads no key");
}

#[test]
fn two_keys_that_flatten_to_the_same_dotted_name_are_refused() {
    let rows = [
        ("\"ports.rate\" = 1\n[ports]\nrate = 2\n", "ports.rate"),
        ("\"ports.sensors\" = [1]\n[ports]\nsensors = [2]\n", "ports.sensors"),
    ];
    for (source, key) in rows {
        let err = refused(source);
        assert_eq!(err.key, key, "{source}");
        assert_eq!(err.reason, "conflicts with another key", "{source}");
    }
}

#[test]
fn a_date_time_is_refused_as_a_scalar_and_as_a_list_element() {
    let rows = [
        ("when = 1979-05-27T07:32:00Z\n", "when"),
        ("times = [1979-05-27]\n", "times[0]"),
        ("[[sensors]]\nwhen = 07:32:00\n", "sensors[0].when"),
    ];
    for (source, key) in rows {
        let err = refused(source);
        assert_eq!(err.key, key, "{source}");
        assert_eq!(err.reason, "date-time values are not supported", "{source}");
    }
}

#[test]
fn a_name_whose_index_is_not_a_number_names_no_element() {
    let params = load("[[sensors]]\ntopic = \"/imu\"\n");
    assert!(params.has("sensors[0].topic"));
    for name in ["sensors[x].topic", "sensors[].topic", "sensors[-1].topic", "sensors[+0].topic"] {
        assert!(!params.has(name), "{name}");
        assert!(params.value(name).is_none(), "{name}");
    }
}

#[test]
fn a_scalar_key_and_a_list_of_the_same_name_are_refused() {
    assert!(common::from_text("sensors = 1\n[[sensors]]\ntopic = \"x\"\n", "dup.toml").is_err());
}

#[test]
fn a_dotted_scalar_key_below_a_list_is_refused() {
    let err = refused("\"sensors.topic\" = \"x\"\n[[sensors]]\ntopic = \"y\"\n");
    assert_eq!(err.key, "sensors");
    assert!(err.reason.contains(CONFLICT_REASON), "{}", err.reason);
}

#[test]
fn a_list_below_a_scalar_key_is_refused() {
    let err = refused("ports = 1\n\"ports.sensors\" = [\"imu\"]\n");
    assert_eq!(err.key, "ports.sensors");
    assert!(err.reason.contains(CONFLICT_REASON), "{}", err.reason);
}

#[test]
fn a_list_and_a_scalar_of_the_same_dotted_name_are_refused() {
    let err = refused("\"ports.sensors\" = 1\n[ports]\nsensors = [\"imu\"]\n");
    assert_eq!(err.key, "ports.sensors");
    assert!(err.reason.contains(CONFLICT_REASON), "{}", err.reason);
}

#[test]
fn list_names_are_sorted_and_scalar_queries_do_not_see_lists() {
    let params =
        load("sensors = [\"imu\"]\nb = 1\n[ports]\nsensors = [\"gps\"]\n[[cells]]\nid = 1\n");
    assert_eq!(params.list_names(), ["cells", "ports.sensors", "sensors"]);
    assert_eq!(params.names(), ["b"]);
    assert!(!params.has("sensors"));
    assert!(params.value("sensors").is_none());
    let scalar_names: Vec<&str> = params.iter().map(|(name, _)| name).collect();
    assert_eq!(scalar_names, ["b"]);
}

#[test]
fn a_clone_keeps_its_lists() {
    let params = load("[[sensors]]\ntopic = \"/imu\"\n");
    assert_eq!(params.clone(), params);
}

#[test]
fn unread_list_and_table_element_keys_are_reported() {
    let source = r#"
unused_scalars = [1, 2]
read_scalars = [10, 20]
empty_list = []

[[sensors]]
id = "imu0"
topic = "/imu"
typo = "bad"

[[sensors]]
id = "gps0"
topic = "/gps"
"#;
    let params = load(source);
    assert_eq!(params.list_len("empty_list"), Some(0));
    assert!(params.list_element("read_scalars", 0).is_some());
    let first = params.list_element("sensors", 0).unwrap().table().unwrap();
    assert!(first.value("id").is_some());
    assert!(first.value("topic").is_some());
    let second = params.list_element("sensors", 1).unwrap().table().unwrap();
    assert!(second.value("id").is_some());

    assert_eq!(
        params.unread_keys(),
        vec!["read_scalars[1]", "sensors[0].typo", "sensors[1].topic", "unused_scalars"]
    );
    assert_eq!(params.unread_keys_under("sensors[0]"), vec!["sensors[0].typo"]);
    assert_eq!(params.unread_keys_under("sensors"), vec!["sensors[0].typo", "sensors[1].topic"]);
}
