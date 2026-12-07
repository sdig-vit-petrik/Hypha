//! Tests for C++ message source generation with `##@Padding` and `##@CRC` annotations.

use hypha_msgdef::resolve::SpecSet;
use hypha_msgdef::spec::{Crc, Field, FieldType, MessageSpec, Multiplicity, Padding, TypeName};
use hypha_msggen::emit_cpp::emit_message;

fn field(field_type: FieldType, multiplicity: Multiplicity, name: &str) -> Field {
    Field { field_type, multiplicity, name: String::from(name) }
}

#[expect(clippy::expect_used, reason = "a failing test stops with its message")]
fn emit(spec: &MessageSpec, md5: &str) -> String {
    let mut specs = SpecSet::new();
    specs.insert(spec.clone());
    emit_message(&specs, spec, md5).expect("emit_message failed")
}

#[test]
fn private_padding_is_published_as_definition_metadata_not_a_ros_field() {
    let padded = MessageSpec {
        type_name: TypeName::new("pad_msgs", "Padded"),
        constants: Vec::new(),
        fields: vec![
            field(FieldType::UInt8, Multiplicity::Unit, "first"),
            field(FieldType::UInt32, Multiplicity::Unit, "second"),
        ],
        padding: vec![Padding {
            field: field(FieldType::UInt16, Multiplicity::Unit, "reserve"),
            after_fields: 1,
        }],
        crc: None,
    };

    let header = emit(&padded, "0123456789abcdef0123456789abcdef");
    assert!(header.contains("\"##@Padding uint16 reserve\\n\""));
    assert!(!header.contains("reserve{}"));
    assert!(header.contains("uint8_t first{};"));
    assert!(header.contains("uint32_t second{};"));
}

#[test]
fn message_crc_is_published_in_the_runtime_definition() {
    let checksummed = MessageSpec {
        type_name: TypeName::new("checksum_msgs", "Checksummed"),
        constants: Vec::new(),
        fields: vec![
            field(FieldType::UInt8, Multiplicity::Unit, "first"),
            field(FieldType::UInt32, Multiplicity::Unit, "checksum"),
        ],
        padding: Vec::new(),
        crc: Some(Crc { function: String::from("fcs32"), field_index: 1 }),
    };

    let header = emit(&checksummed, "0123456789abcdef0123456789abcdef");
    assert!(header.contains("\"##@CRC fcs32\\n\""));
    assert!(header.contains("\"uint32 checksum\""));
}
