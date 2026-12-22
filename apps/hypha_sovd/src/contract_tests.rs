//! The answers against the schemas of the medkit clients: `spec/openapi.yaml` of
//! `ros2_medkit_clients` at commit `0245d2c0936b93eb32e8381b0836af2f9059efb7`, copied here as
//! tables, so that the test reads no network. A field the tables do not name is allowed: the
//! web UI reads some that the specification leaves out.

use super::*;
use crate::data::data_reply;
use crate::parameters::NodeParameters;
use crate::parameters::tests::Process;
use crate::system::Topic;
use hypha_sdk::parameters::Parameters;
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
enum Is {
    Text,
    Flag,
    Count,
    Object(&'static Schema),
    List(&'static Schema),
}
use Is::{Count, Flag, List, Object, Text};

#[derive(Debug)]
struct Schema {
    name: &'static str,
    required: &'static [&'static str],
    fields: &'static [(&'static str, Is)],
}

const ROS2: Schema = Schema {
    name: "XMedkitRos2",
    required: &[],
    fields: &[("topic", Text), ("type", Text), ("direction", Text), ("node", Text)],
};
const X_DATA: Schema = Schema {
    name: "XMedkitDataItem",
    required: &[],
    fields: &[("ros2", Object(&ROS2)), ("publisher_count", Count), ("subscriber_count", Count)],
};
const DATA_ITEM: Schema = Schema {
    name: "DataItem",
    required: &["id", "name", "category"],
    fields: &[("id", Text), ("name", Text), ("category", Text), ("x-medkit", Object(&X_DATA))],
};
const X_APP: Schema = Schema {
    name: "XMedkitApp",
    required: &[],
    fields: &[("is_online", Flag), ("component_id", Text), ("ros2", Object(&ROS2))],
};
const CAPABILITY: Schema = Schema {
    name: "EntityCapability",
    required: &["name", "href"],
    fields: &[("name", Text), ("href", Text)],
};
const APP: Schema = Schema {
    name: "AppDetail",
    required: &[
        "id",
        "name",
        "type",
        "status",
        "data",
        "data-categories",
        "data-groups",
        "operations",
        "configurations",
        "fault-triggers",
        "faults",
        "logs",
        "bulk-data",
        "cyclic-subscriptions",
        "triggers",
    ],
    fields: DETAIL,
};
const COMPONENT: Schema = Schema {
    name: "ComponentDetail",
    required: &[
        "id",
        "name",
        "type",
        "status",
        "data",
        "data-categories",
        "data-groups",
        "operations",
        "configurations",
        "faults",
        "subcomponents",
        "hosts",
        "logs",
        "bulk-data",
        "cyclic-subscriptions",
        "triggers",
    ],
    fields: DETAIL,
};
/// The fields of both details; each but the last two is a text, most a path.
const DETAIL: &[(&str, Is)] = &[
    ("id", Text),
    ("name", Text),
    ("type", Text),
    ("status", Text),
    ("description", Text),
    ("is-located-on", Text),
    ("data", Text),
    ("data-categories", Text),
    ("data-groups", Text),
    ("operations", Text),
    ("configurations", Text),
    ("fault-triggers", Text),
    ("faults", Text),
    ("subcomponents", Text),
    ("hosts", Text),
    ("logs", Text),
    ("bulk-data", Text),
    ("cyclic-subscriptions", Text),
    ("triggers", Text),
    ("capabilities", List(&CAPABILITY)),
    ("x-medkit", Object(&X_APP)),
];
/// The specification leaves the form of a parameter open: this is `Parameter` of
/// `src/lib/types.ts` of the web UI at `c3ec5c65`. A value is of any type.
const PARAMETER: Schema = Schema {
    name: "Parameter",
    required: &["name", "value", "type"],
    fields: &[("name", Text), ("type", Text), ("description", Text), ("read_only", Flag)],
};
const X_CONFIGURATION_LIST: Schema = Schema {
    name: "ConfigListXMedkit",
    required: &["parameters"],
    fields: &[("entity_id", Text), ("parameters", List(&PARAMETER))],
};
const CONFIGURATION: Schema = Schema {
    name: "ConfigurationMetaData",
    required: &["id", "name", "type"],
    fields: &[("id", Text), ("name", Text), ("type", Text)],
};
const CONFIGURATION_LIST: Schema = Schema {
    name: "ConfigurationList",
    required: &["items", "x-medkit"],
    fields: &[("items", List(&CONFIGURATION)), ("x-medkit", Object(&X_CONFIGURATION_LIST))],
};
const X_CONFIGURATION_VALUE: Schema = Schema {
    name: "ConfigValueXMedkit",
    required: &["parameter"],
    fields: &[("entity_id", Text), ("parameter", Object(&PARAMETER))],
};
const CONFIGURATION_VALUE: Schema = Schema {
    name: "ConfigurationReadValue",
    required: &["id", "data"],
    fields: &[("id", Text), ("x-medkit", Object(&X_CONFIGURATION_VALUE))],
};
const LOG_CONTEXT: Schema = Schema {
    name: "LogContext",
    required: &["node"],
    fields: &[("node", Text), ("function", Text)],
};
/// The web UI reads the node of every entry, which the specification lets an answer leave out.
const LOG_ENTRY: Schema = Schema {
    name: "LogEntry",
    required: &["id", "timestamp", "severity", "message", "context"],
    fields: &[
        ("id", Text),
        ("timestamp", Text),
        ("severity", Text),
        ("message", Text),
        ("context", Object(&LOG_CONTEXT)),
    ],
};
const LOG_ENTRY_LIST: Schema =
    Schema { name: "LogEntryList", required: &["items"], fields: &[("items", List(&LOG_ENTRY))] };
const LOG_CONFIGURATION: Schema = Schema {
    name: "LogConfiguration",
    required: &["max_entries", "severity_filter"],
    fields: &[("max_entries", Count), ("severity_filter", Text)],
};
const ERROR: Schema = Schema {
    name: "GenericError",
    required: &["error_code", "message"],
    fields: &[("error_code", Text), ("message", Text)],
};

/// Check `json` against `schema`: every required field is there, and each has its type.
fn check(json: &Json, schema: &Schema) {
    let Json::Obj(pairs) = json else { panic!("{} is not an object: {json}", schema.name) };
    for field in schema.required {
        assert!(
            pairs.iter().any(|(key, _)| key == field),
            "{} has no {field}: {json}",
            schema.name
        );
    }
    for (key, value) in pairs {
        let Some((_, is)) = schema.fields.iter().find(|(field, _)| key == field) else { continue };
        match (is, value) {
            (Text, Json::Str(_)) | (Flag, Json::Bool(_)) | (Count, Json::Int(_)) => {}
            (Object(inner), value) => check(value, inner),
            (List(inner), Json::Arr(values)) => values.iter().for_each(|v| check(v, inner)),
            _ => panic!("{}.{key} is no {is:?}: {value}", schema.name),
        }
    }
}

#[test]
fn the_answers_have_the_fields_the_medkit_clients_require() {
    let topic = Topic {
        name: "/fix".into(),
        schema_hash: 1,
        data_type: Some("a/B".into()),
        publishes: true,
        subscribes: false,
        publishers: 1,
        subscribers: 0,
    };
    let file = std::env::temp_dir().join(format!("sovd_contract_{}.toml", std::process::id()));
    std::fs::write(&file, "rate = 20\n[[sensors]]\naxes = ['x']\n").unwrap();
    let values = Parameters::from_toml_file(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    let app = App {
        online: true,
        pid: Some(7),
        topics: vec![topic],
        parameters: Ok(Arc::new(NodeParameters { values, changed: true })),
        ..App::remembered("gnss".into())
    };
    let (host, faults) = (Host { name: "car".into(), ..Host::default() }, Faults::default());
    let apps = [app, App::remembered("old".into())];
    let view = View { host: &host, apps: &apps, faults: &faults };
    let answer = |path: &str| match route("GET", &format!("{BASE}/{path}"), &view) {
        Action::Reply(_, Some(json)) => json,
        other => panic!("{path}: {other:?}"),
    };
    let list = |path: &str| match answer(path) {
        Json::Obj(pairs) => match pairs.into_iter().find(|(key, _)| key == "items") {
            Some((_, Json::Arr(items))) if !items.is_empty() => items,
            other => panic!("{path} lists nothing: {other:?}"),
        },
        other => panic!("{path}: {other}"),
    };
    for path in ["apps/gnss", "apps/old"] {
        check(&answer(path), &APP);
    }
    check(&answer("components/car"), &COMPONENT);
    for path in ["apps/gnss/data", "apps/old/data", "components/car/data"] {
        for item in list(path) {
            check(&item, &DATA_ITEM);
        }
    }
    for path in ["apps/gnss/data/pid", "components/car/data/nodes"] {
        check(&answer(path), &DATA_ITEM);
    }
    check(&data_reply("/fix", "a/B", Json::Null), &DATA_ITEM);
    assert_eq!(list("apps/gnss/configurations").len(), 2);
    for path in ["apps/gnss", "apps/old", "components/car"] {
        check(&answer(&format!("{path}/configurations")), &CONFIGURATION_LIST);
    }
    check(&answer("apps/gnss/configurations/sensors%5B0%5D.axes"), &CONFIGURATION_VALUE);
    check(&answer("apps/gnss/logs/configuration"), &LOG_CONFIGURATION);
    let process = Process::new("contract", "node.toml\0", b"");
    let files = logs::tests::files(&process, "[log.sink.a]\npath = 'a.log'\n").unwrap();
    std::fs::write(files.path(), logs::tests::line("WARN", "m", "text")).unwrap();
    let log = logs::list("gnss", &files, &Query::new(None, String::new()).unwrap()).unwrap();
    assert!(log.to_string().contains("text"), "{log}");
    check(&log, &LOG_ENTRY_LIST);
    for path in ["apps/nobody", "apps/gnss/logs", "apps/gnss/locks", "nothing"] {
        check(&answer(path), &ERROR);
    }
}
