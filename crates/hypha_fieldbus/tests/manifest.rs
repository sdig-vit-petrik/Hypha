//! The route manifest (#635): each example loads to its golden route list, any transport
//! kind and scalar endpoint parameters pass through untouched, and each kind of wrong
//! manifest is refused with the key named.
#![cfg(test)]

mod common;

use hypha_fieldbus::field::{BitRange, Endianness, FieldCodec, ScalarType};
use hypha_fieldbus::manifest::{
    Coverage, Direction, Endpoint, EndpointParam, Integrity, Route, RouteField, Supervision,
};
use hypha_fieldbus::parse_manifest;

fn field(
    msg: &str,
    offset: usize,
    scalar: ScalarType,
    bits: Option<(u32, u32)>,
    scale: f64,
) -> RouteField {
    let bits = bits.map(|(bit, bits)| BitRange { bit, bits });
    RouteField {
        msg: msg.to_owned(),
        codec: FieldCodec { offset, scalar, bits, scale },
        address: None,
    }
}

#[test]
fn the_trdp_example_loads_to_its_golden_routes() {
    let manifest = common::example("trdp");
    assert_eq!(manifest.rate_hz, 100);
    let status = Route {
        name: "door_status".into(),
        direction: Direction::In,
        shm_topic: "/train/door_status".into(),
        msg_type: "train_msgs/DoorStatus".into(),
        qos_depth: 4,
        endpoint: Endpoint {
            kind: "trdp".into(),
            params: vec![
                ("com_id".into(), EndpointParam::Integer(1001)),
                ("ip".into(), EndpointParam::String("239.1.1.1".into())),
                ("period_ms".into(), EndpointParam::Integer(100)),
            ],
        },
        endianness: Endianness::Big,
        dataset_size: 16,
        min_len: None,
        alive_field: None,
        supervision: Supervision::default(),
        fields: vec![
            field("door_id", 0, ScalarType::U16, None, 1.0),
            field("open", 2, ScalarType::Bool, Some((0, 1)), 1.0),
            field("speed_kmh", 3, ScalarType::U8, None, 0.5),
            field("life_sign", 4, ScalarType::U32, None, 1.0),
        ],
        integrity: Integrity::Fcs32 {
            crc_offset: 12,
            coverage: Coverage::BeforeCrc,
            byte_order: Endianness::Little,
        },
    };
    let command = Route {
        name: "door_command".into(),
        direction: Direction::Out,
        shm_topic: "/train/door_command".into(),
        msg_type: "train_msgs/DoorCommand".into(),
        qos_depth: 0,
        endpoint: Endpoint {
            kind: "trdp".into(),
            params: vec![
                ("com_id".into(), EndpointParam::Integer(1002)),
                ("ip".into(), EndpointParam::String("239.1.1.2".into())),
                ("period_ms".into(), EndpointParam::Integer(100)),
            ],
        },
        endianness: Endianness::Big,
        dataset_size: 8,
        min_len: None,
        alive_field: Some("life_sign".into()),
        supervision: Supervision { silence_ms: 50, stagnation_ms: 200 },
        fields: vec![
            field("door_id", 0, ScalarType::U16, None, 1.0),
            field("release", 2, ScalarType::Bool, None, 1.0),
            field("life_sign", 4, ScalarType::U32, None, 1.0),
        ],
        integrity: Integrity::None,
    };
    assert_eq!(manifest.routes, [status, command]);
}

#[test]
fn the_udp_and_canopen_examples_load_to_their_golden_endpoints() {
    let udp = common::example("udp");
    let endpoints: Vec<_> = udp.routes.iter().map(|route| route.endpoint.clone()).collect();
    assert_eq!(
        endpoints,
        [
            Endpoint {
                kind: "udp".into(),
                params: vec![
                    ("ip".into(), EndpointParam::String("127.0.0.1".into())),
                    ("port".into(), EndpointParam::Integer(5000)),
                ],
            },
            Endpoint {
                kind: "udp".into(),
                params: vec![
                    ("ip".into(), EndpointParam::String("127.0.0.1".into())),
                    ("port".into(), EndpointParam::Integer(5001)),
                ],
            },
        ]
    );
    let canopen = common::example("canopen");
    let status = canopen.routes.first().expect("a route");
    assert_eq!(
        status.endpoint,
        Endpoint {
            kind: "canopen".into(),
            params: vec![("node_id".into(), EndpointParam::Integer(5))],
        }
    );
    assert_eq!(status.endianness, Endianness::Little);
    // A packed route's dataset packs its fields in file order.
    assert_eq!(status.dataset_size, 5);
    let layout: Vec<_> =
        status.fields.iter().map(|field| (field.codec.offset, field.address.as_deref())).collect();
    assert_eq!(layout, [(0, Some("0x2000:01")), (2, Some("0x2000:02")), (3, Some("0x6044:00"))]);
}

#[test]
fn a_custom_transport_kind_and_its_scalar_parameters_pass_through() {
    let text = r#"
[cycle]
rate_hz = 50

[[routes]]
name = "mvb_status"
direction = "in"
shm_topic = "/train/mvb"
msg_type = "train_msgs/DoorCommand"
endpoint = { kind = "mvb", port = 42, gain = 1.5, redundant = true, bus = "A" }
dataset_size = 4

[[routes.fields]]
msg = "door_id"
offset = 0
type = "u16"
address = "mvb:42:0"
"#;
    let manifest = parse_manifest(text).expect("custom endpoint kind loads");
    let route = manifest.routes.first().expect("one route");
    assert_eq!(route.endpoint.kind, "mvb");
    assert_eq!(
        route.endpoint.params,
        vec![
            ("bus".into(), EndpointParam::String("A".into())),
            ("gain".into(), EndpointParam::Float(1.5)),
            ("port".into(), EndpointParam::Integer(42)),
            ("redundant".into(), EndpointParam::Bool(true)),
        ]
    );
    assert_eq!(route.fields.first().and_then(|field| field.address.as_deref()), Some("mvb:42:0"));
}

/// A valid route, which each refusal case breaks by one replacement.
const BASE: &str = r#"
[cycle]
rate_hz = 100

[supervision]
silence_ms = 50
stagnation_ms = 200

[[routes]]
name = "r"
direction = "out"
shm_topic = "/t"
msg_type = "train_msgs/DoorCommand"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
dataset_size = 8
alive_field = "life_sign"

[[routes.fields]]
msg = "door_id"
offset = 0
type = "u16"

[[routes.fields]]
msg = "life_sign"
offset = 4
type = "u32"

[routes.integrity]
kind = "none"
"#;

#[test]
fn each_wrong_manifest_is_refused_with_its_reason() {
    assert!(parse_manifest(BASE).is_ok(), "the base case is valid");
    let cases: [(&str, &str, &str); 33] = [
        ("rate_hz = 100", "rate_hz = 0", "`rate_hz` must be an integer of at least 1"),
        ("silence_ms = 50", "silence_ms = 3600001", "`silence_ms` = 3600001: a supervision limit"),
        ("stagnation_ms = 200", "stagnation_ms = 3600001", "1 ms to one hour"),
        ("rate_hz = 100", "rate_hz = 1000000001", "is above 1000000000"),
        ("rate_hz = 100", "rate_hz = 100\nextra = 1", "unknown key `extra`"),
        ("[cycle]", "msg_paths = [\"msg\"]\n[cycle]", "unknown key `msg_paths`"),
        ("silence_ms = 50", "silence_ms = 0", "an `out` route needs `silence_ms` above 0"),
        ("stagnation_ms = 200\n", "", "`alive_field` needs `stagnation_ms` above 0"),
        (
            "alive_field = \"life_sign\"",
            "stagnation_ms = 5",
            "`stagnation_ms` needs an `alive_field`",
        ),
        (
            "dataset_size = 8",
            "dataset_size = 8\nsilence_ms = 3600001",
            "route `r`: `silence_ms` = 3600001: a supervision limit",
        ),
        (
            "direction = \"out\"",
            "direction = \"bidirectional\"",
            "write one `in` and one `out` route",
        ),
        ("direction = \"out\"", "direction = \"up\"", "`direction` must be `in` or `out`"),
        ("shm_topic = \"/t\"\n", "", "`shm_topic` is required"),
        ("shm_topic = \"/t\"", "shm_topic = \"\"", "`shm_topic` must not be empty"),
        (
            "msg_type = \"train_msgs/DoorCommand\"",
            "msg_type = \"\"",
            "`msg_type` must not be empty",
        ),
        ("kind = \"udp\"", "kind = \"\"", "`kind` must not be empty"),
        ("port = 5000", "port = [5000]", "must be a string, integer, float or boolean"),
        ("dataset_size = 8", "dataset_size = 70000", "is above 65507"),
        ("type = \"u16\"", "type = \"int16\"", "`type` = `int16` is not one of"),
        ("type = \"u16\"", "type = 16", "`type` must be a string"),
        ("offset = 4", "offset = 6", "ends past the 8-byte dataset"),
        ("offset = 4", "offset = 1", "share byte 1"),
        ("msg = \"life_sign\"", "msg = \"door_id\"", "maps `door_id` a second time"),
        ("type = \"u16\"", "type = \"u16\"\nbit = 3", "`bit` needs `bits`"),
        ("type = \"u16\"", "type = \"u16\"\nbit = 12\nbits = 8", "lie outside the u16 container"),
        ("type = \"u16\"", "type = \"bool\"\nbits = 2", "must have `bits = 1`"),
        ("type = \"u32\"", "type = \"f32\"\nbits = 4", "a float field"),
        ("offset = 0", "offset = 0\naddress = \"\"", "`address` must not be empty"),
        ("alive_field = \"life_sign\"", "alive_field = \"pulse\"", "`pulse` is not a field"),
        ("direction = \"out\"", "direction = \"in\"", "needs `direction = \"out\"`"),
        ("kind = \"none\"", "kind = \"sdtv2\"", "`sdtv2` is not supported yet"),
        (
            "kind = \"none\"",
            "kind = \"fcs32\"\ncrc_offset = 6\ncoverage = \"before_crc\"",
            "ends past the 8-byte dataset",
        ),
        (
            "kind = \"none\"",
            "kind = \"fcs32\"\ncrc_offset = 4\ncoverage = \"before_crc\"",
            "a field lies on the CRC at byte 4",
        ),
    ];
    for (find, replace, reason) in cases {
        assert!(BASE.contains(find), "the base holds `{find}`");
        let text = BASE.replacen(find, replace, 1);
        let error = parse_manifest(&text).expect_err(replace);
        assert!(error.reason().contains(reason), "`{replace}`: {error}");
    }
    let min_len_out = BASE.replace("dataset_size = 8", "dataset_size = 8\nmin_len = 8");
    let error = parse_manifest(&min_len_out).expect_err("min_len on out route");
    assert!(error.reason().contains("`min_len` needs `direction = \"in\"`"), "{error}");

    let min_len_short = BASE
        .replace("direction = \"out\"", "direction = \"in\"")
        .replace("alive_field = \"life_sign\"\n", "")
        .replace("dataset_size = 8", "dataset_size = 8\nmin_len = 4");
    let error = parse_manifest(&min_len_short).expect_err("min_len below dataset_size");
    assert!(error.reason().contains("`min_len` = 4 is below `dataset_size` = 8"), "{error}");

    let min_len_long = min_len_short.replace("min_len = 4", "min_len = 65508");
    let error = parse_manifest(&min_len_long).expect_err("min_len no datagram reaches");
    assert!(error.reason().contains("`min_len` = 65508 is above 65507"), "{error}");
}

#[test]
fn a_route_sets_its_own_limits_over_the_shared_ones() {
    let limits = |text: &str| -> Vec<(u32, u32)> {
        let manifest = parse_manifest(text).unwrap_or_else(|error| panic!("{error}\n{text}"));
        let supervision = manifest.routes.iter().map(|route| route.supervision);
        supervision.map(|limits| (limits.silence_ms, limits.stagnation_ms)).collect()
    };
    let shared = "silence_ms = 50\nstagnation_ms = 200\n";
    let own = |keys: &str| BASE.replace("dataset_size = 8", &format!("dataset_size = 8\n{keys}"));
    assert_eq!(limits(BASE), [(50, 200)]);
    assert_eq!(limits(&own("silence_ms = 20")), [(20, 200)]);
    assert_eq!(limits(&own("stagnation_ms = 500")), [(50, 500)]);
    let alone = own("silence_ms = 20\nstagnation_ms = 500");
    assert_eq!(limits(&alone.replacen(&format!("[supervision]\n{shared}"), "", 1)), [(20, 500)]);

    // An incoming route has no bus input: the shared limits pass it by, its own are refused.
    let incoming = |text: &str| {
        text.replace("direction = \"out\"", "direction = \"in\"")
            .replace("alive_field = \"life_sign\"\n", "")
    };
    assert_eq!(limits(&incoming(BASE)), [(0, 0)]);
    for key in ["silence_ms", "stagnation_ms"] {
        let error = parse_manifest(&incoming(&own(&format!("{key} = 20")))).expect_err(key);
        let reason = format!("`{key}` supervises a bus input: it needs `direction = \"out\"`");
        assert!(error.reason().contains(&reason), "{error}");
    }
}

#[test]
fn a_packed_route_packs_fields_and_refuses_offsets_and_crc() {
    let valid = BASE
        .replace(
            "kind = \"udp\", ip = \"127.0.0.1\", port = 5000",
            "kind = \"canopen\", node_id = 5",
        )
        .replace("dataset_size = 8\n", "endianness = \"le\"\n")
        .replace("offset = 0", "address = \"0x2000:01\"")
        .replace("offset = 4", "address = \"0x2000:02\"");
    let manifest = parse_manifest(&valid).expect("a packed route is valid");
    assert_eq!(manifest.routes.first().map(|route| route.dataset_size), Some(6));
    let cases = [
        ("address = \"0x2000:01\"", "address = \"0x2000:01\"\noffset = 0", "takes no `offset`"),
        ("address = \"0x2000:01\"", "address = \"0x2000:01\"\nbits = 4", "has no bit range"),
        (
            "kind = \"none\"",
            "kind = \"fcs32\"\ncrc_offset = 0\ncoverage = \"after_crc\"",
            "has no integrity check",
        ),
    ];
    for (find, replace, reason) in cases {
        let error = parse_manifest(&valid.replacen(find, replace, 1)).expect_err(replace);
        assert!(error.reason().contains(reason), "`{replace}`: {error}");
    }
}

#[test]
fn omitting_fields_creates_an_auto_packed_route() {
    let text = r#"
[cycle]
rate_hz = 100

[supervision]
silence_ms = 50
stagnation_ms = 200

[[routes]]
name = "cmd"
direction = "out"
shm_topic = "/cmd"
msg_type = "train_msgs/DoorCommand"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
endianness = "le"
alive_field = "life_sign"
"#;
    let manifest = parse_manifest(text).expect("auto-packed route parses");
    let route = manifest.routes.first().expect("one route");
    assert!(route.fields.is_empty());
    assert_eq!(route.dataset_size, 0);
    assert_eq!(route.alive_field.as_deref(), Some("life_sign"));

    let empty_fields = format!("{text}\nfields = []\n");
    let error = parse_manifest(&empty_fields).expect_err("explicit empty fields array");
    assert!(error.reason().contains("must hold at least one field"), "{error}");

    let alive_on_in = text.replace("direction = \"out\"", "direction = \"in\"");
    let error = parse_manifest(&alive_on_in).expect_err("alive_field on in route");
    assert!(error.reason().contains("needs `direction = \"out\"`"), "{error}");

    // Omitting both msg_type and [[routes.fields]] discovers the schema purely from the bus.
    let bus_only = text.replace("msg_type = \"train_msgs/DoorCommand\"\n", "");
    let manifest = parse_manifest(&bus_only).expect("route without msg_type parses");
    let route = manifest.routes.first().expect("one route");
    assert!(route.msg_type.is_empty());
    assert!(route.fields.is_empty());
}
