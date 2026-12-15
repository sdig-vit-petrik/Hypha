//! Parsing and resolution tests for `##@Padding` and `##@CRC` message annotations.

use hypha_msgdef::parse::{ParseError, parse_message};
use hypha_msgdef::resolve::{
    SpecSet, definition_text, definition_text_with_padding, message_identity,
};
use hypha_msgdef::spec::{Crc, Field, FieldType, MessageSpec, Multiplicity, Padding, TypeName};

fn own_type() -> TypeName {
    TypeName::new("my_pkg", "MyMsg")
}

fn field(field_type: FieldType, multiplicity: Multiplicity, name: &str) -> Field {
    Field { field_type, multiplicity, name: String::from(name) }
}

#[test]
fn padding_annotations_remain_separate_and_keep_their_wire_positions() {
    let text = concat!(
        "uint8 first\n",
        "##@Padding uint16 reserve\n",
        "uint32 second\n",
        "##@Padding int8 trailing\n",
    );
    let expected = MessageSpec {
        type_name: own_type(),
        constants: Vec::new(),
        fields: vec![
            field(FieldType::UInt8, Multiplicity::Unit, "first"),
            field(FieldType::UInt32, Multiplicity::Unit, "second"),
        ],
        padding: vec![
            Padding {
                field: field(FieldType::UInt16, Multiplicity::Unit, "reserve"),
                after_fields: 1,
            },
            Padding {
                field: field(FieldType::Int8, Multiplicity::Unit, "trailing"),
                after_fields: 2,
            },
        ],
        crc: None,
    };

    assert_eq!(parse_message(own_type(), text), Ok(expected));
}

#[test]
fn crc_annotation_marks_the_following_ros_field() {
    let text = "uint8 data\n##@CRC fcs32\nuint32 checksum\nuint8 trailing\n";
    assert_eq!(
        parse_message(own_type(), text).map(|spec| (spec.crc, spec.fields.len())),
        Ok((Some(Crc { function: String::from("fcs32"), field_index: 1 }), 3))
    );
}

#[test]
fn malformed_repeated_and_unattached_crc_annotations_are_refused() {
    let cases = [
        (
            "##@CRC\nuint32 checksum",
            ParseError::CrcAnnotation {
                line: 1,
                reason: String::from("expected one checksum function name"),
            },
        ),
        (
            "##@CRC fcs32\nuint32 checksum\n##@CRC fcs32\nuint32 second",
            ParseError::CrcAnnotation {
                line: 3,
                reason: String::from("a message may annotate only one CRC field"),
            },
        ),
        (
            "##@CRC fcs32\n",
            ParseError::CrcAnnotation {
                line: 1,
                reason: String::from("the annotation is not followed by a ROS field"),
            },
        ),
    ];

    for (definition, expected) in cases {
        assert_eq!(parse_message(own_type(), definition), Err(expected));
    }
}

#[test]
fn padding_annotations_cannot_declare_constants() {
    assert_eq!(
        parse_message(own_type(), "##@Padding uint8 RESERVED=0\n"),
        Err(ParseError::PaddingConstant { line: 1 })
    );
}

/// A `##@Padding` with no declaration names no field, and a `##@CRC` must annotate the ROS
/// field after it, not a padding.
#[test]
fn a_padding_needs_a_declaration_and_cannot_carry_a_checksum() {
    assert_eq!(
        parse_message(own_type(), "##@Padding\n"),
        Err(ParseError::MissingName { line: 1, text: String::from("##@Padding") })
    );
    let refused = parse_message(own_type(), "##@CRC fcs32\n##@Padding uint8 reserve\n")
        .expect_err("a checksum before a padding");
    assert_eq!(
        refused.to_string(),
        "line 1: invalid `##@CRC` annotation: the checksum annotation must precede a ROS field"
    );
    let constant = ParseError::PaddingConstant { line: 2 };
    assert_eq!(constant.to_string(), "line 2: a `##@Padding` annotation must declare a field");
}

#[test]
fn padding_is_in_runtime_definitions_but_not_ros_identity_or_canonical_text() {
    let type_name = TypeName::new("test", "Padded");
    let mut specs = SpecSet::new();
    specs.insert(
        parse_message(type_name.clone(), "uint8 first\n##@Padding uint16 reserve\nuint32 second")
            .expect("parses padding metadata"),
    );

    let annotated = definition_text_with_padding(&specs, &type_name).expect("runtime definition");
    assert_eq!(annotated, "uint8 first\n##@Padding uint16 reserve\nuint32 second");
    assert_eq!(
        definition_text(&specs, &type_name).expect("canonical definition"),
        "uint8 first\nuint32 second"
    );
    assert_eq!(
        message_identity(&specs, &type_name).expect("identity"),
        message_identity(
            &{
                let mut standard = SpecSet::new();
                standard.insert(
                    parse_message(type_name.clone(), "uint8 first\nuint32 second")
                        .expect("parses standard definition"),
                );
                standard
            },
            &type_name
        )
        .expect("standard identity")
    );
}

#[test]
fn crc_is_in_runtime_definitions_but_not_ros_identity_or_canonical_text() {
    let type_name = TypeName::new("test", "Checksummed");
    let runtime_definition = "uint8 first\n##@CRC fcs32\nuint32 checksum\nuint8 trailing";
    let canonical_definition = "uint8 first\nuint32 checksum\nuint8 trailing";
    let mut specs = SpecSet::new();
    specs
        .insert(parse_message(type_name.clone(), runtime_definition).expect("parses CRC metadata"));

    assert_eq!(
        definition_text_with_padding(&specs, &type_name).expect("runtime definition"),
        runtime_definition
    );
    assert_eq!(
        definition_text(&specs, &type_name).expect("canonical definition"),
        canonical_definition
    );

    let mut standard = SpecSet::new();
    standard.insert(
        parse_message(type_name.clone(), canonical_definition).expect("parses standard definition"),
    );
    assert_eq!(
        message_identity(&specs, &type_name).expect("extended identity"),
        message_identity(&standard, &type_name).expect("standard identity")
    );
}
