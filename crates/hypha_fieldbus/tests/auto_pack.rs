//! Auto-packed translation plans: schema-driven field layouts, `##@Padding` wire gaps,
//! and inline `##@CRC fcs32` checksums.
#![cfg(test)]

mod common;

use hypha_fieldbus::field::Endianness;
use hypha_fieldbus::manifest::{Coverage, Integrity};
use hypha_fieldbus::plan::Plan;
use hypha_fieldbus::{Health, TranslateError};
use hypha_wire::crc32::crc32_parts;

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
silence_ms = 50
stagnation_ms = 100
"#,
    );
    let schema = common::schema("train_msgs/DoorCommand").expect("loads");
    let mut le_plan = Plan::compile(&le_route, schema.clone()).expect("compiles");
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
    assert_eq!(
        le_plan.health(101_000_000),
        Health { verdict: hypha_cycle::InputVerdict::Usable, stagnant: true, late: false }
    );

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
    let mut be_plan = Plan::compile(&be_route, schema).expect("compiles");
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
    let dyn_plan = Plan::compile(&dynamic_route, schema).expect("compiles without msg_type");
    assert_eq!(dyn_plan.dataset_size(), 7);
    assert_eq!(dyn_plan.schema().data_type, "train_msgs/DoorCommand");
}

#[test]
fn private_padding_shifts_auto_packed_dataset_fields_but_not_ros_wire_offsets() {
    let definition = "uint8 first\n##@Padding uint16 reserve\nuint32 second\n##@Padding uint8 last";
    let schema = common::inline_schema("pad_msgs/Padded", definition);
    // The gateway opens a stream with this text: it must hand the annotation on.
    assert_eq!(schema.definition, definition);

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
    let mut plan = Plan::compile(&route, schema).expect("compiles padded route");
    assert_eq!(plan.dataset_size(), 8);
    assert_eq!(plan.message_len(), 5);

    let ros_message = [0x12, 0x78, 0x56, 0x34, 0x12];
    let mut dataset = [0xFF; 8];
    assert_eq!(plan.execute_tx(&ros_message, &mut dataset, 0), Ok(8));
    assert_eq!(dataset, [0x12, 0, 0, 0x78, 0x56, 0x34, 0x12, 0]);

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
    let schema = common::inline_schema("crc_msgs/Checksummed", definition);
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
        let mut plan = Plan::compile(&route, schema.clone()).expect("compiles route");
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
        assert_eq!(plan.crc_mismatch(&dataset), None, "the CRC holds");

        // One flipped bit in a covered byte, in the padding and in the CRC itself.
        for corrupt_byte in [0, 1, 3] {
            let mut corrupt = dataset;
            corrupt[corrupt_byte] ^= 0x80;
            decoded.fill(0xFF);
            assert_eq!(plan.execute_rx(&corrupt, &mut decoded), Err(TranslateError::Integrity));
            assert_eq!(decoded, [0xFF; 6], "a refused dataset writes nothing");
            assert!(plan.crc_mismatch(&corrupt).is_some(), "byte {corrupt_byte}");
        }
        // The byte after the CRC field is outside its coverage.
        let mut uncovered = dataset;
        uncovered[7] ^= 0x80;
        assert_eq!(plan.execute_rx(&uncovered, &mut decoded), Ok(6));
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
    let mut plan = Plan::compile(&route, schema).expect("compiles both CRCs");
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
    // A route CRC that holds does not stand in for the message's own.
    dataset[0] ^= 0x01;
    let resealed = crc32_parts(&[dataset.get(..8).expect("8 bytes")]);
    dataset[8..].copy_from_slice(&resealed.to_le_bytes());
    assert_eq!(plan.execute_rx(&dataset, &mut decoded), Err(TranslateError::Integrity));

    // A route CRC in the padding before the message's own: neither could then hold.
    let definition = "##@Padding uint32 reserve\n##@CRC fcs32\nuint32 checksum\nuint8 trailing";
    let mut circular = route;
    circular.msg_type = "crc_msgs/Padded".into();
    circular.integrity = Integrity::Fcs32 {
        crc_offset: 0,
        coverage: Coverage::AfterCrc,
        byte_order: Endianness::Little,
    };
    let schema = common::inline_schema("crc_msgs/Padded", definition);
    let error = Plan::compile(&circular, schema).expect_err("the message CRC covers it");
    assert!(error.reason().contains("lies before the `##@CRC` field"), "{error}");
}

/// The checksum covers the bytes before its field: with none, it would hold for any dataset.
#[test]
fn a_message_crc_that_covers_no_byte_is_refused() {
    let route = common::route(
        r#"[[routes]]
name = "checksummed"
direction = "in"
shm_topic = "/checksummed"
msg_type = "crc_msgs/First"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
"#,
    );
    let definition = "##@CRC fcs32\nuint32 checksum\nuint8 value";
    let schema = common::inline_schema("crc_msgs/First", definition);
    let error = Plan::compile(&route, schema).expect_err("no byte lies before the checksum");
    assert!(error.reason().contains("covers no byte"), "{error}");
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
    let error = Plan::compile(&var_route, schema).expect_err("string field refused");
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
    let error = Plan::compile(&empty_route, schema).expect_err("empty message refused");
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
    let error = Plan::compile(&bad_alive, schema).expect_err("missing alive_field");
    assert!(error.reason().contains("`missing` is not a field"), "{error}");
}
