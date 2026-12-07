//! Translation plans (#632, #633): byte order and bit packing both ways, the `Fcs32`
//! check of each coverage and byte order, and the ROS 1 side over fixed and variable
//! messages, with truncated and oversized input refused.

#![expect(clippy::expect_used, reason = "a failed setup is a test failure")]

mod common;

use hypha_fieldbus::plan::Plan;
use hypha_fieldbus::schema::RosSchema;
use hypha_fieldbus::{Health, TranslateError};
use hypha_wire::crc32::crc32_parts;
use proptest::prelude::*;

/// The `door_status` route of the UDP example: big-endian, a bit field, a scale and a CRC
/// over the bytes before it.
fn door_status() -> Plan {
    let manifest = common::example("udp");
    common::plan(manifest.routes.first().expect("the example's first route"))
}

/// The ROS 1 bytes of a `train_msgs/DoorStatus` with an empty header.
fn door_status_message(door_id: u16, open: bool, speed_kmh: f32, life_sign: u32) -> Vec<u8> {
    let mut bytes = vec![0_u8; 16];
    bytes.extend(door_id.to_le_bytes());
    bytes.push(u8::from(open));
    bytes.extend(speed_kmh.to_le_bytes());
    bytes.extend(life_sign.to_le_bytes());
    bytes
}

/// The dataset of the UDP example's `door_status`, its CRC computed here.
fn door_status_dataset(door_id: u16, open: bool, speed_raw: u8, life_sign: u32) -> Vec<u8> {
    let mut dataset = door_id.to_be_bytes().to_vec();
    dataset.push(u8::from(open));
    dataset.push(speed_raw);
    dataset.extend(life_sign.to_be_bytes());
    let crc = crc32_parts(&[&dataset]);
    dataset.extend(crc.to_le_bytes());
    dataset
}

#[test]
fn a_dataset_translates_to_the_message_and_back() {
    let mut plan = door_status();
    assert_eq!(plan.message_len(), 27);
    let dataset = door_status_dataset(0x0102, true, 120, 7);
    let mut message = [0_u8; 64];
    assert_eq!(plan.execute_rx(&dataset, &mut message), Ok(27));
    assert_eq!(message.get(..27), Some(door_status_message(0x0102, true, 60.0, 7).as_slice()));
    let mut back = [0xEE_u8; 12];
    let sent = plan.execute_tx(message.get(..27).expect("27 bytes"), &mut back, 0);
    assert_eq!(sent, Ok(12));
    assert_eq!(back.as_slice(), dataset.as_slice());
}

#[test]
fn a_dataset_of_the_wrong_size_or_crc_is_refused() {
    let plan = door_status();
    let dataset = door_status_dataset(1, false, 0, 1);
    let mut message = [0_u8; 27];
    let short = dataset.get(..11).expect("11 bytes");
    assert_eq!(
        plan.execute_rx(short, &mut message),
        Err(TranslateError::SizeMismatch { expected: 12, actual: 11 })
    );
    let mut long = dataset.clone();
    long.push(0);
    assert_eq!(
        plan.execute_rx(&long, &mut message),
        Err(TranslateError::SizeMismatch { expected: 12, actual: 13 })
    );
    let mut corrupt = dataset.clone();
    if let Some(byte) = corrupt.get_mut(5) {
        *byte ^= 1;
    }
    assert_eq!(plan.execute_rx(&corrupt, &mut message), Err(TranslateError::Integrity));
    let mut small = [0_u8; 26];
    assert_eq!(
        plan.execute_rx(&dataset, &mut small),
        Err(TranslateError::OutputTooSmall { needed: 27 })
    );
}

#[test]
fn a_minimum_length_takes_the_first_dataset_bytes() {
    let route = common::route(
        r#"[[routes]]
name = "r"
direction = "in"
shm_topic = "/t"
msg_type = "train_msgs/DoorCommand"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 1 }
dataset_size = 4
min_len = 6
[[routes.fields]]
msg = "door_id"
offset = 0
type = "u16"
[[routes.fields]]
msg = "release"
offset = 3
type = "bool""#,
    );
    let plan = common::plan(&route);
    let mut message = [0_u8; 7];
    assert_eq!(plan.execute_rx(&[0, 9, 0, 1, 0xAA, 0xBB, 0xCC], &mut message), Ok(7));
    assert_eq!(message, [9, 0, 1, 0, 0, 0, 0]);
    let refused = plan.execute_rx(&[0, 9, 0, 1, 0xAA], &mut message);
    assert_eq!(refused, Err(TranslateError::SizeMismatch { expected: 6, actual: 5 }));
}

/// A 12-byte route with a CRC at byte 4, between two fields.
fn crc_route(coverage: &str, byte_order: &str, endianness: &str) -> Plan {
    common::plan(&common::route(&format!(
        r#"[[routes]]
name = "r"
direction = "out"
shm_topic = "/t"
msg_type = "train_msgs/DoorCommand"
endpoint = {{ kind = "trdp", com_id = 1, ip = "10.0.0.1", period_ms = 10 }}
endianness = "{endianness}"
dataset_size = 12
[[routes.fields]]
msg = "door_id"
offset = 0
type = "u16"
[[routes.fields]]
msg = "release"
offset = 2
bit = 6
bits = 1
type = "u8"
[[routes.fields]]
msg = "life_sign"
offset = 8
type = "u32"
[routes.integrity]
kind = "fcs32"
crc_offset = 4
coverage = "{coverage}"
byte_order = "{byte_order}""#
    )))
}

#[test]
fn each_coverage_and_byte_order_places_and_checks_its_crc() {
    let message = [0x34, 0x12, 1, 0x78, 0x56, 0x34, 0x12];
    for (endianness, head, tail) in [
        ("be", [0x12, 0x34, 0x40, 0], [0x12, 0x34, 0x56, 0x78]),
        ("le", [0x34, 0x12, 0x40, 0], [0x78, 0x56, 0x34, 0x12]),
    ] {
        for (coverage, covered) in [
            ("before_crc", head.to_vec()),
            ("after_crc", tail.to_vec()),
            ("all_except_crc", [head, tail].concat()),
        ] {
            for byte_order in ["le", "be"] {
                let mut plan = crc_route(coverage, byte_order, endianness);
                let mut dataset = [0_u8; 12];
                assert_eq!(plan.execute_tx(&message, &mut dataset, 0), Ok(12));
                let crc = crc32_parts(&[&covered]);
                let crc_bytes =
                    if byte_order == "le" { crc.to_le_bytes() } else { crc.to_be_bytes() };
                let expected = [head, crc_bytes, tail].concat();
                assert_eq!(
                    dataset.as_slice(),
                    expected.as_slice(),
                    "{endianness} {coverage} {byte_order}"
                );
                let mut decoded = [0_u8; 7];
                assert_eq!(plan.execute_rx(&dataset, &mut decoded), Ok(7));
                assert_eq!(decoded, message);
                let mut corrupt = dataset;
                if let Some(byte) = corrupt.get_mut(4) {
                    *byte ^= 0x80;
                }
                assert_eq!(plan.execute_rx(&corrupt, &mut decoded), Err(TranslateError::Integrity));
            }
        }
    }
}

#[test]
fn a_value_the_dataset_cannot_hold_is_refused_and_not_counted() {
    let route = common::route(
        r#"[[routes]]
name = "r"
direction = "out"
shm_topic = "/t"
msg_type = "train_msgs/DoorCommand"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 1 }
dataset_size = 2
alive_field = "door_id"
[[routes.fields]]
msg = "door_id"
offset = 0
bits = 4
type = "u8"
[[routes.fields]]
msg = "life_sign"
offset = 1
type = "u8""#,
    );
    let mut plan = common::plan(&route);
    let mut dataset = [0_u8; 2];
    let message = |door: u16, life: u32| {
        let mut bytes = door.to_le_bytes().to_vec();
        bytes.push(0);
        bytes.extend(life.to_le_bytes());
        bytes
    };
    assert_eq!(
        plan.execute_tx(&message(16, 0), &mut dataset, 0),
        Err(TranslateError::OutOfRange { field: 0 })
    );
    assert_eq!(
        plan.execute_tx(&message(1, 256), &mut dataset, 0),
        Err(TranslateError::OutOfRange { field: 1 })
    );
    assert_eq!(plan.health(0), Health::Waiting, "a refused message is no arrival");
    assert_eq!(plan.execute_tx(&message(15, 255), &mut dataset, 0), Ok(2));
    assert_eq!(dataset, [15, 255]);
    let short = message(1, 1);
    let truncated = short.get(..6).expect("6 bytes");
    assert_eq!(plan.execute_tx(truncated, &mut dataset, 0), Err(TranslateError::Truncated));
    let mut long = short.clone();
    long.push(0);
    assert_eq!(plan.execute_tx(&long, &mut dataset, 0), Err(TranslateError::TrailingBytes));
}

const MS: i64 = 1_000_000;

#[test]
fn the_supervision_of_an_outgoing_route_follows_the_time_passed_in() {
    let manifest = common::example("udp");
    let route = manifest.routes.get(1).expect("the command route");
    let schema = common::schema(&route.msg_type).expect("loads");
    let mut plan = Plan::compile(route, schema, 50, 200).expect("compiles");
    let command = |life: u32| [1, 0, 1, life.to_le_bytes()[0], 0, 0, 0];
    let mut dataset = [0_u8; 8];
    assert_eq!(plan.health(0), Health::Waiting);
    for step in 0..6 {
        assert_eq!(plan.execute_tx(&command(3), &mut dataset, step * 40 * MS), Ok(8));
    }
    assert_eq!(plan.health(200 * MS), Health::Fresh, "the limit itself still holds");
    assert_eq!(plan.health(201 * MS), Health::Stagnant);
    assert_eq!(plan.execute_tx(&command(4), &mut dataset, 210 * MS), Ok(8));
    assert_eq!(plan.health(210 * MS), Health::Fresh);
    assert_eq!(plan.health(261 * MS), Health::Silent);
}

/// `sensor_msgs/Imu`: a nested header with a string, fixed arrays and nested vectors. The
/// mapped fields sit at fixed offsets of the written message.
#[test]
fn nested_fixed_and_time_fields_map_through_a_fixed_message() {
    let route = common::route(
        r#"[[routes]]
name = "imu"
direction = "in"
shm_topic = "/imu"
msg_type = "sensor_msgs/Imu"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 1 }
endianness = "le"
dataset_size = 16
[[routes.fields]]
msg = "header.stamp.secs"
offset = 0
type = "u32"
[[routes.fields]]
msg = "orientation.w"
offset = 4
type = "f32"
[[routes.fields]]
msg = "angular_velocity_covariance[4]"
offset = 8
type = "i16"
[[routes.fields]]
msg = "linear_acceleration.z"
offset = 10
type = "i16"
scale = 0.01"#,
    );
    let mut plan = common::plan(&route);
    // header 16 + orientation 32 + covariance 72 + angular velocity 24 + covariance 72 +
    // linear acceleration 24 + covariance 72.
    assert_eq!(plan.message_len(), 312);
    let mut dataset = 1_700_000_000_u32.to_le_bytes().to_vec();
    dataset.extend(1.0_f32.to_le_bytes());
    dataset.extend((-3_i16).to_le_bytes());
    dataset.extend(981_i16.to_le_bytes());
    dataset.extend([0; 4]);
    let mut message = vec![0_u8; 312];
    assert_eq!(plan.execute_rx(&dataset, &mut message), Ok(312));
    let f64_at = |at: usize| {
        message
            .get(at..at + 8)
            .map(|bytes| f64::from_le_bytes(bytes.try_into().unwrap_or_default()))
    };
    assert_eq!(message.get(4..8), Some(&1_700_000_000_u32.to_le_bytes()[..]));
    assert_eq!(f64_at(16 + 24), Some(1.0), "orientation.w");
    assert_eq!(f64_at(48 + 72 + 24 + 32), Some(-3.0), "angular_velocity_covariance[4]");
    assert_eq!(
        f64_at(312 - 72 - 8).map(|z| (z - 9.81).abs() < 1e-9),
        Some(true),
        "linear_acceleration.z"
    );
    // Back again, with a frame id in the header: the string moves every later field.
    let mut framed = message.get(..12).expect("12 bytes").to_vec();
    framed.extend(4_u32.to_le_bytes());
    framed.extend(b"base");
    framed.extend(message.get(16..).expect("the rest"));
    let mut back = [0_u8; 16];
    assert_eq!(plan.execute_tx(&framed, &mut back, 0), Ok(16));
    assert_eq!(back.as_slice(), dataset.as_slice());
}

/// `nav_msgs/Path`: a variable array of messages that hold strings. Only the header maps;
/// the poses are walked and skipped.
#[test]
fn a_variable_array_of_variable_messages_is_walked_and_checked() {
    let route = common::route(
        r#"[[routes]]
name = "path"
direction = "out"
shm_topic = "/path"
msg_type = "nav_msgs/Path"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 1 }
dataset_size = 4
[[routes.fields]]
msg = "header.seq"
offset = 0
type = "u32""#,
    );
    let mut plan = common::plan(&route);
    let pose = |frame: &[u8]| {
        let mut bytes = vec![0_u8; 12];
        bytes.extend(u32::try_from(frame.len()).unwrap_or(0).to_le_bytes());
        bytes.extend(frame);
        bytes.extend([0_u8; 56]);
        bytes
    };
    let mut message = 77_u32.to_le_bytes().to_vec();
    message.extend([0; 8]);
    message.extend(0_u32.to_le_bytes());
    message.extend(2_u32.to_le_bytes());
    message.extend(pose(b"map"));
    message.extend(pose(b"odom"));
    let mut dataset = [0_u8; 4];
    assert_eq!(plan.execute_tx(&message, &mut dataset, 0), Ok(4));
    assert_eq!(dataset, 77_u32.to_be_bytes());
    let cut = message.get(..message.len() - 1).expect("all but one byte");
    assert_eq!(plan.execute_tx(cut, &mut dataset, 0), Err(TranslateError::Truncated));
    let mut huge = message.get(..16).expect("the header").to_vec();
    huge.extend(u32::MAX.to_le_bytes());
    assert_eq!(plan.execute_tx(&huge, &mut dataset, 0), Err(TranslateError::Truncated));
    let mut written = vec![0_u8; plan.message_len()];
    assert_eq!(plan.execute_rx(&dataset, &mut written), Ok(20), "header and an empty array");
}

#[test]
fn a_path_the_message_cannot_map_is_refused_at_compile() {
    let manifest = common::example("udp");
    let status = manifest.routes.first().expect("a route");
    let cases = [
        ("open", "header.frame_id", "has no number field `header.frame_id`"),
        ("open", "header", "has no number field `header`"),
        ("open", "pulse", "has no number field `pulse`"),
    ];
    for (from, to, reason) in cases {
        let mut route = status.clone();
        if let Some(field) = route.fields.iter_mut().find(|field| field.msg == from) {
            field.msg = to.to_owned();
        }
        let schema = common::schema(&route.msg_type).expect("loads");
        let error = Plan::compile(&route, schema, 0, 0).expect_err(to);
        assert!(error.reason().contains(reason), "{error}");
    }
    let mut path_route = status.clone();
    path_route.msg_type = "nav_msgs/Path".into();
    if let Some(field) = path_route.fields.first_mut() {
        field.msg = "poses[0].header.seq".into();
    }
    let schema = common::schema("nav_msgs/Path").expect("loads");
    let error = Plan::compile(&path_route, schema, 0, 0).expect_err("a variable array");
    assert!(error.reason().contains("`poses` is a variable array"), "{error}");
    let other = common::schema("train_msgs/DoorCommand").expect("loads");
    let error = Plan::compile(status, other, 0, 0).expect_err("another type");
    assert!(error.reason().contains("the topic carries train_msgs/DoorCommand"), "{error}");
}

#[test]
fn omitting_fields_auto_packs_fixed_schemas_for_le_be_nested_and_crc() {
    // Little-endian DoorCommand: 7-byte wire frame matches ROS 1 payload byte-for-byte.
    let le_route = common::route(
        r#"[[routes]]
name = "cmd_le"
direction = "out"
shm_topic = "/cmd"
msg_type = "train_msgs/DoorCommand"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
endianness = "le"
alive_field = "life_sign"
"#,
    );
    let schema = common::schema("train_msgs/DoorCommand").expect("loads");
    let mut le_plan = Plan::compile(&le_route, schema.clone(), 50, 100).expect("compiles");
    assert_eq!(le_plan.dataset_size(), 7);
    assert_eq!(le_plan.message_len(), 7);
    let ros_msg = [0x02_u8, 0x01, 1, 7, 0, 0, 0];
    let mut wire = [0_u8; 7];
    assert_eq!(le_plan.execute_tx(&ros_msg, &mut wire, 0), Ok(7));
    assert_eq!(wire, ros_msg);
    let mut back = [0_u8; 7];
    assert_eq!(le_plan.execute_rx(&wire, &mut back), Ok(7));
    assert_eq!(back, ros_msg);
    // alive_field supervision works on auto-packed routes too.
    assert_eq!(le_plan.execute_tx(&ros_msg, &mut wire, 101_000_000), Ok(7));
    assert_eq!(le_plan.health(101_000_000), Health::Stagnant);

    // Big-endian DoorCommand with trailing CRC at byte 7 in an 11-byte dataset.
    let be_route = common::route(
        r#"[[routes]]
name = "cmd_be"
direction = "in"
shm_topic = "/cmd"
msg_type = "train_msgs/DoorCommand"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
endianness = "be"
dataset_size = 11
[routes.integrity]
kind = "fcs32"
crc_offset = 7
coverage = "before_crc"
"#,
    );
    let mut be_plan = Plan::compile(&be_route, schema, 0, 0).expect("compiles");
    assert_eq!(be_plan.dataset_size(), 11);
    let mut be_wire = [0_u8; 11];
    assert_eq!(be_plan.execute_tx(&ros_msg, &mut be_wire, 0), Ok(11));
    assert_eq!(be_wire.get(..7), Some([0x01_u8, 0x02, 1, 0, 0, 0, 7].as_slice()));
    let mut be_back = [0_u8; 7];
    assert_eq!(be_plan.execute_rx(&be_wire, &mut be_back), Ok(7));
    assert_eq!(be_back, ros_msg);

    // Nested fixed-size message: geometry_msgs/Twist (6 * f64 = 48 bytes, coalesced on LE).
    let twist_route = common::route(
        r#"[[routes]]
name = "twist"
direction = "in"
shm_topic = "/cmd_vel"
msg_type = "geometry_msgs/Twist"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
endianness = "le"
"#,
    );
    let mut twist_plan = common::plan(&twist_route);
    assert_eq!(twist_plan.dataset_size(), 48);
    assert_eq!(twist_plan.message_len(), 48);
    let values = [1.5_f64, -2.0, 0.25, 0.0, 0.0, 3.25];
    let mut twist_bytes = Vec::with_capacity(48);
    for v in values {
        twist_bytes.extend(v.to_le_bytes());
    }
    let mut twist_out = [0_u8; 48];
    assert_eq!(twist_plan.execute_rx(&twist_bytes, &mut twist_out), Ok(48));
    assert_eq!(twist_out.as_slice(), twist_bytes.as_slice());
    let mut twist_wire = [0_u8; 48];
    assert_eq!(twist_plan.execute_tx(&twist_out, &mut twist_wire, 0), Ok(48));
    assert_eq!(twist_wire.as_slice(), twist_bytes.as_slice());

    // Omitting msg_type accepts whatever schema arrives from the live stream.
    let dynamic_route = common::route(
        r#"[[routes]]
name = "any"
direction = "in"
shm_topic = "/any"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
endianness = "be"
"#,
    );
    let schema = common::schema("train_msgs/DoorCommand").expect("loads");
    let dyn_plan = Plan::compile(&dynamic_route, schema, 0, 0).expect("compiles without msg_type");
    assert_eq!(dyn_plan.dataset_size(), 7);
    assert_eq!(dyn_plan.schema().data_type, "train_msgs/DoorCommand");
}

#[test]
fn private_padding_shifts_auto_packed_dataset_fields_but_not_ros_wire_offsets() {
    let definition = "uint8 first\n##@Padding uint16 reserve\nuint32 second";
    let loaded = RosSchema::load("pad_msgs/Padded", &mut |_| Ok(Some(definition.to_string())))
        .expect("loads annotated definition");
    let schema = RosSchema::from_record("pad_msgs/Padded", &loaded.md5, definition)
        .expect("resolves live annotated definition");
    assert_eq!(schema.definition, "uint8 first\nuint32 second");

    let route = common::route(
        r#"[[routes]]
name = "padded"
direction = "in"
shm_topic = "/padded"
msg_type = "pad_msgs/Padded"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
endianness = "le"
"#,
    );
    let mut plan = Plan::compile(&route, schema, 0, 0).expect("compiles padded route");
    assert_eq!(plan.dataset_size(), 7);
    assert_eq!(plan.message_len(), 5);

    let ros_message = [0x12, 0x78, 0x56, 0x34, 0x12];
    let mut dataset = [0xFF; 7];
    assert_eq!(plan.execute_tx(&ros_message, &mut dataset, 0), Ok(7));
    assert_eq!(dataset, [0x12, 0, 0, 0x78, 0x56, 0x34, 0x12]);

    let mut decoded = [0xFF; 5];
    assert_eq!(plan.execute_rx(&dataset, &mut decoded), Ok(5));
    assert_eq!(decoded, ros_message);
}

#[test]
fn message_crc_covers_bytes_before_its_field_in_route_endianness() {
    let definition = concat!(
        "uint8 first\n",
        "##@Padding uint16 reserve\n",
        "##@CRC fcs32\n",
        "uint32 checksum\n",
        "uint8 trailing"
    );
    let loaded = RosSchema::load("crc_msgs/Checksummed", &mut |_| Ok(Some(definition.to_string())))
        .expect("loads annotated definition");
    let schema = RosSchema::from_record("crc_msgs/Checksummed", &loaded.md5, definition)
        .expect("resolves live annotated definition");
    let ros_message = [0x42, 0, 0, 0, 0, 0x7E];
    let crc = crc32_parts(&[&[0x42, 0, 0]]);
    assert_eq!(crc, 0x8C5F_80BC);

    for (endianness, crc_bytes) in [("be", crc.to_be_bytes()), ("le", crc.to_le_bytes())] {
        let route = common::route(&format!(
            r#"[[routes]]
name = "checksummed"
direction = "in"
shm_topic = "/checksummed"
msg_type = "crc_msgs/Checksummed"
endpoint = {{ kind = "udp", ip = "127.0.0.1", port = 5000 }}
endianness = "{endianness}"
"#
        ));
        let mut plan = Plan::compile(&route, schema.clone(), 0, 0).expect("compiles route");
        let mut dataset = [0xFF; 8];
        assert_eq!(plan.execute_tx(&ros_message, &mut dataset, 0), Ok(8));
        let mut expected_dataset = vec![0x42, 0, 0];
        expected_dataset.extend(crc_bytes);
        expected_dataset.push(0x7E);
        assert_eq!(dataset.as_slice(), expected_dataset.as_slice());

        let mut decoded = [0xFF; 6];
        assert_eq!(plan.execute_rx(&dataset, &mut decoded), Ok(6));
        let mut expected_ros_message = vec![0x42];
        expected_ros_message.extend(crc.to_le_bytes());
        expected_ros_message.push(0x7E);
        assert_eq!(decoded.as_slice(), expected_ros_message.as_slice());
    }

    let route = common::route(
        r#"[[routes]]
name = "checksummed"
direction = "in"
shm_topic = "/checksummed"
msg_type = "crc_msgs/Checksummed"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
endianness = "be"
dataset_size = 12
[routes.integrity]
kind = "fcs32"
crc_offset = 8
coverage = "before_crc"
byte_order = "le"
"#,
    );
    let mut plan = Plan::compile(&route, schema, 0, 0).expect("compiles both CRCs");
    let mut dataset = [0xFF; 12];
    assert_eq!(plan.execute_tx(&ros_message, &mut dataset, 0), Ok(12));
    let mut expected = vec![0x42, 0, 0];
    expected.extend(crc.to_be_bytes());
    expected.push(0x7E);
    let route_crc = crc32_parts(&[&expected]);
    expected.extend(route_crc.to_le_bytes());
    assert_eq!(dataset.as_slice(), expected.as_slice());

    let mut decoded = [0xFF; 6];
    assert_eq!(plan.execute_rx(&dataset, &mut decoded), Ok(6));
}

#[test]
fn auto_packing_refuses_variable_length_empty_and_bad_alive_field() {
    // DoorStatus contains std_msgs/Header (which has `string frame_id`).
    let var_route = common::route(
        r#"[[routes]]
name = "status"
direction = "in"
shm_topic = "/status"
msg_type = "train_msgs/DoorStatus"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
"#,
    );
    let schema = common::schema("train_msgs/DoorStatus").expect("loads");
    let error = Plan::compile(&var_route, schema, 0, 0).expect_err("string field refused");
    assert!(error.reason().contains("`header.frame_id` is a string"), "{error}");

    // Empty message has no fields to pack.
    let empty_route = common::route(
        r#"[[routes]]
name = "empty"
direction = "in"
shm_topic = "/empty"
msg_type = "std_msgs/Empty"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
"#,
    );
    let schema = common::schema("std_msgs/Empty").expect("loads");
    let error = Plan::compile(&empty_route, schema, 0, 0).expect_err("empty message refused");
    assert!(error.reason().contains("has no fields to pack"), "{error}");

    // Non-existent alive_field on auto-packed route is refused at compile time.
    let bad_alive = common::route(
        r#"[[routes]]
name = "cmd"
direction = "out"
shm_topic = "/cmd"
msg_type = "train_msgs/DoorCommand"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
alive_field = "missing"
"#,
    );
    let schema = common::schema("train_msgs/DoorCommand").expect("loads");
    let error = Plan::compile(&bad_alive, schema, 0, 0).expect_err("missing alive_field");
    assert!(error.reason().contains("`missing` is not a field"), "{error}");
}

proptest! {
    #[test]
    fn every_valid_dataset_round_trips(door_id: u16, open: bool, speed_raw: u8, life_sign: u32) {
        let mut plan = door_status();
        let dataset = door_status_dataset(door_id, open, speed_raw, life_sign);
        let mut message = [0_u8; 27];
        prop_assert_eq!(plan.execute_rx(&dataset, &mut message), Ok(27));
        let mut back = [0_u8; 12];
        prop_assert_eq!(plan.execute_tx(&message, &mut back, 0), Ok(12));
        prop_assert_eq!(back.as_slice(), dataset.as_slice());
    }

    #[test]
    fn no_input_makes_a_plan_fail_other_than_by_error(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        let mut plan = door_status();
        let mut out = [0_u8; 64];
        let _refused_or_not = plan.execute_rx(&bytes, &mut out);
        let _refused_or_not = plan.execute_tx(&bytes, &mut out, 0);
    }
}
