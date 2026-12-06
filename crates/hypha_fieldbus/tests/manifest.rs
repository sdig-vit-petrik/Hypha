//! The route manifest (#635): each example loads to its golden route list, and each
//! kind of wrong manifest is refused with the key named.

#![expect(clippy::expect_used, reason = "a failed setup is a test failure")]

mod common;

use hypha_fieldbus::field::{BitRange, Endianness, FieldCodec, ScalarType};
use hypha_fieldbus::manifest::{
    Coverage, Direction, Endpoint, Integrity, OdAddress, Route, RouteField, Supervision,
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
    RouteField { msg: msg.to_owned(), codec: FieldCodec { offset, scalar, bits, scale }, od: None }
}

#[test]
fn the_trdp_example_loads_to_its_golden_routes() {
    let manifest = common::example("trdp");
    assert_eq!(manifest.rate_hz, 100);
    assert_eq!(manifest.supervision, Supervision { silence_ms: 50, stagnation_ms: 200 });
    assert_eq!(manifest.msg_paths, ["msg", "../../crates/hypha_msgs/msg"]);
    let status = Route {
        name: "door_status".into(),
        direction: Direction::In,
        shm_topic: "/train/door_status".into(),
        msg_type: "train_msgs/DoorStatus".into(),
        qos_depth: 4,
        endpoint: Endpoint::Trdp { com_id: 1001, ip: "239.1.1.1".into(), period_ms: 100 },
        endianness: Endianness::Big,
        dataset_size: 16,
        alive_field: None,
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
        qos_depth: 4,
        endpoint: Endpoint::Trdp { com_id: 1002, ip: "239.1.1.2".into(), period_ms: 100 },
        endianness: Endianness::Big,
        dataset_size: 8,
        alive_field: Some(2),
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
            Endpoint::Udp { ip: "127.0.0.1".into(), port: 5000, min_len: None },
            Endpoint::Udp { ip: "127.0.0.1".into(), port: 5001, min_len: None },
        ]
    );
    let canopen = common::example("canopen");
    let status = canopen.routes.first().expect("a route");
    assert_eq!(status.endpoint, Endpoint::CanOpen { node_id: 5 });
    assert_eq!(status.endianness, Endianness::Little);
    // A CANopen route's dataset packs its entries in file order.
    assert_eq!(status.dataset_size, 5);
    let layout: Vec<_> = status.fields.iter().map(|field| (field.codec.offset, field.od)).collect();
    assert_eq!(
        layout,
        [
            (0, Some(OdAddress { index: 0x2000, subindex: 1 })),
            (2, Some(OdAddress { index: 0x2000, subindex: 2 })),
            (3, Some(OdAddress { index: 0x6044, subindex: 0 })),
        ]
    );
}

/// A valid route, which each refusal case breaks by one replacement.
const BASE: &str = r#"
[cycle]
rate_hz = 100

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
    let cases: [(&str, &str, &str); 26] = [
        ("rate_hz = 100", "rate_hz = 0", "`rate_hz` must be an integer of at least 1"),
        ("rate_hz = 100", "rate_hz = 1000000001", "is above 1000000000"),
        ("rate_hz = 100", "rate_hz = 100\nextra = 1", "unknown key `extra`"),
        (
            "direction = \"out\"",
            "direction = \"bidirectional\"",
            "write one `in` and one `out` route",
        ),
        ("direction = \"out\"", "direction = \"up\"", "`direction` must be `in` or `out`"),
        ("shm_topic = \"/t\"\n", "", "`shm_topic` is required"),
        ("shm_topic = \"/t\"", "shm_topic = \"\"", "`shm_topic` must not be empty"),
        ("msg_type = \"train_msgs/DoorCommand\"\n", "", "`msg_type` is required"),
        ("dataset_size = 8\n", "", "`dataset_size` is required"),
        ("dataset_size = 8", "dataset_size = 70000", "is above 65507"),
        ("ip = \"127.0.0.1\"", "ip = \"::1\"", "is not an IPv4 address"),
        ("type = \"u16\"", "type = \"int16\"", "`type` = `int16` is not one of"),
        ("type = \"u16\"", "type = 16", "`type` must be a string"),
        ("offset = 4", "offset = 6", "ends past the 8-byte dataset"),
        ("offset = 4", "offset = 1", "share byte 1"),
        ("msg = \"life_sign\"", "msg = \"door_id\"", "maps `door_id` a second time"),
        ("type = \"u16\"", "type = \"u16\"\nbit = 3", "`bit` needs `bits`"),
        ("type = \"u16\"", "type = \"u16\"\nbit = 12\nbits = 8", "lie outside the u16 container"),
        ("type = \"u16\"", "type = \"bool\"\nbits = 2", "must have `bits = 1`"),
        ("type = \"u32\"", "type = \"f32\"\nbits = 4", "a float field"),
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
            "lies on the CRC",
        ),
        ("port = 5000", "port = 5000, min_len = 8", "`min_len` needs `direction = \"in\"`"),
    ];
    for (find, replace, reason) in cases {
        assert!(BASE.contains(find), "the base holds `{find}`");
        let text = BASE.replacen(find, replace, 1);
        let error = parse_manifest(&text).expect_err(replace);
        assert!(error.reason().contains(reason), "`{replace}`: {error}");
    }
    let min_len_short = BASE
        .replace("direction = \"out\"", "direction = \"in\"")
        .replace("alive_field = \"life_sign\"\n", "")
        .replace("port = 5000", "port = 5000, min_len = 4");
    let error = parse_manifest(&min_len_short).expect_err("min_len below dataset_size");
    assert!(error.reason().contains("`min_len` = 4 is below `dataset_size` = 8"), "{error}");
}

#[test]
fn a_canopen_route_takes_entries_and_refuses_offsets() {
    let valid = BASE
        .replace(
            "kind = \"udp\", ip = \"127.0.0.1\", port = 5000",
            "kind = \"canopen\", node_id = 5",
        )
        .replace("dataset_size = 8\n", "")
        .replace("offset = 0", "od = \"0x2000:01\"")
        .replace("offset = 4", "od = \"0x2000:02\"");
    let manifest = parse_manifest(&valid).expect("a CANopen route is valid");
    assert_eq!(manifest.routes.first().map(|route| route.dataset_size), Some(6));
    let cases = [
        ("alive_field", "dataset_size = 8\nalive_field", "drop `dataset_size`"),
        ("od = \"0x2000:01\"", "od = \"0x2000:01\"\noffset = 0", "names `od`, not `offset`"),
        ("0x2000:02", "8192:2", "is not `0xIIII:SS`"),
        ("0x2000:02", "0x2000:01", "reuses CANopen entry"),
        ("node_id = 5", "node_id = 128", "`node_id` must be 1 to 127"),
    ];
    for (find, replace, reason) in cases {
        let error = parse_manifest(&valid.replacen(find, replace, 1)).expect_err(replace);
        assert!(error.reason().contains(reason), "`{replace}`: {error}");
    }
}
