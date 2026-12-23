//! Native TOML arrays: a list of tables or of scalars, read by name and index.
#![cfg(test)]

mod common;

use hypha_core::parameters::{ListElement, ParamValue, Parameters};
use hypha_testkit::TempDir;

const TOPIC_VARIABLE: &str = "HYPHA_TEST_LIST_TOPIC";
const NESTED_REASON: &str = "a list cannot hold a list; put it in a field of a table element";
const MIXED_REASON: &str = "a list cannot mix scalars and tables";

fn load(source: &str) -> Parameters {
    common::from_text(source, "lists.toml").expect("load lists")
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
fn a_root_list_replaces_an_include_list() {
    let fixture = TempDir::new("root_list");
    fixture.write("a.toml", "names = [\"x\", \"y\"]\n[[cells]]\nid = 1\n[[cells]]\nid = 2\n");
    let root =
        fixture.write("root.toml", "include = [\"a.toml\"]\nnames = [\"z\"]\n[[cells]]\nid = 3\n");
    let params = Parameters::from_toml_file(&root).expect("the root list replaces the include's");
    assert_eq!(params.list_len("cells"), Some(1));
    assert_eq!(params.list_len("names"), Some(1));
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
fn a_name_whose_index_is_not_a_number_names_no_element() {
    let params = load("[[sensors]]\ntopic = \"/imu\"\n");
    assert!(params.has("sensors[0].topic"));
    for name in ["sensors[x].topic", "sensors[].topic", "sensors[-1].topic", "sensors[+0].topic"] {
        assert!(!params.has(name), "{name}");
        assert!(params.value(name).is_none(), "{name}");
    }
}

#[test]
fn a_list_the_loader_cannot_give_by_name_is_refused_at_its_full_key() {
    let same = "conflicts with another key";
    let date = "date-time values are not supported";
    let cases = [
        ("a = [1, { x = 1 }]", "a", MIXED_REASON),
        ("a = [{ x = 1 }, 1]", "a", MIXED_REASON),
        ("a = [[1, 2]]", "a[0]", NESTED_REASON),
        ("[[s]]\na = [[1]]", "s[0].a[0]", NESTED_REASON),
        ("[[s]]\na = [1, { x = 1 }]", "s[0].a", MIXED_REASON),
        ("when = 1979-05-27T07:32:00Z", "when", date),
        ("a = [1979-05-27]", "a[0]", date),
        ("[[s]]\nwhen = 07:32:00", "s[0].when", date),
        ("'p.a' = 1\n[p]\na = 2", "p.a", same),
        ("'p.a' = [1]\n[p]\na = [2]", "p.a", same),
        ("'p.a' = 1\n[p]\na = [2]", "p.a", "conflicts with scalar `p.a`"),
        ("'s.x' = 1\n[[s]]\nx = 2", "s", "conflicts with scalar `s.x`"),
        ("p = 1\n'p.a' = [1]", "p.a", "conflicts with scalar `p`"),
        ("[[s]]\n'p.a' = 1\np.a = [1]", "s[0].p.a", "conflicts with scalar `p.a`"),
        (
            "[[s]]\nx = '${HYPHA_TEST_LIST_UNSET}'",
            "s[0].x",
            "environment variable `HYPHA_TEST_LIST_UNSET` is unset",
        ),
    ];
    for (source, key, reason) in cases {
        let error = common::from_text(source, "lists.toml").expect_err(source);
        assert_eq!((error.key.as_str(), error.reason.as_str()), (key, reason), "{source}");
    }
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
fn a_clone_keeps_the_values_and_what_was_read_of_them() {
    let params = load("names = [\"a\", \"b\"]\n[[sensors]]\ntopic = \"/imu\"\n");
    assert!(params.list_element("names", 0).is_some());
    assert!(params.value("sensors[0].topic").is_some());
    let clone = params.clone();
    assert_eq!(clone, params);
    assert_eq!(clone.unread_keys(), ["names[1]"]);
}

#[test]
fn unread_list_and_table_element_keys_are_reported() {
    let source = r#"
unused_scalars = [1, 2]
read_scalars = [10, 20]
empty_list = []
empty_tables = [{}]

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
        [
            "empty_tables[0]",
            "read_scalars[1]",
            "sensors[0].typo",
            "sensors[1].topic",
            "unused_scalars"
        ]
    );
    assert_eq!(params.list_len("empty_tables"), Some(1));
    assert!(params.unread_keys_under("empty_tables").is_empty(), "its length was read");
    assert_eq!(params.unread_keys_under("sensors[0]"), vec!["sensors[0].typo"]);
    assert_eq!(params.unread_keys_under("sensors"), vec!["sensors[0].typo", "sensors[1].topic"]);
}
