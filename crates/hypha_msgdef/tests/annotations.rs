//! The `##@Padding` and `##@CRC` annotations: read into the spec, kept in the runtime
//! definition, and no part of what ROS 1 sees.

use hypha_msgdef::parse::parse_message;
use hypha_msgdef::resolve::{
    SpecSet, definition_text, definition_text_with_padding, message_identity,
};
use hypha_msgdef::spec::{Crc, Field, FieldType, Multiplicity, Padding, TypeName};

fn own_type() -> TypeName {
    TypeName::new("my_pkg", "MyMsg")
}

#[test]
fn an_annotated_message_is_to_ros_the_one_without_annotations() {
    let annotated = "uint8 first\n##@Padding uint16 reserve\nuint32 second\n##@CRC fcs_32\n\
                     uint32 checksum\nuint8 last\n##@Padding int8 trailing";
    let plain = "uint8 first\nuint32 second\nuint32 checksum\nuint8 last";

    let spec = parse_message(own_type(), annotated).expect("parses");
    let padding = |field_type, name: &str, after_fields| Padding {
        field: Field { field_type, multiplicity: Multiplicity::Unit, name: String::from(name) },
        after_fields,
    };
    let reserve = padding(FieldType::UInt16, "reserve", 1);
    assert_eq!(spec.padding, [reserve, padding(FieldType::Int8, "trailing", 4)]);
    assert_eq!(spec.crc, Some(Crc { function: String::from("fcs_32"), field_index: 2 }));
    let standard = parse_message(own_type(), plain).expect("parses");
    assert_eq!(spec.fields, standard.fields);

    let set = |spec| {
        let mut specs = SpecSet::new();
        specs.insert(spec);
        specs
    };
    let (specs, standard) = (set(spec), set(standard));
    let own_type = own_type();
    assert_eq!(definition_text_with_padding(&specs, &own_type).as_deref(), Ok(annotated));
    assert_eq!(definition_text(&specs, &own_type).as_deref(), Ok(plain));
    assert_eq!(message_identity(&specs, &own_type), message_identity(&standard, &own_type));
}

#[test]
fn an_annotation_that_names_no_field_is_refused() {
    const NAME: &str = "line 1: invalid `##@CRC` annotation: expected one checksum function name";
    let cases = [
        ("##@CRC\nuint32 sum", NAME),
        ("##@CRC two names\nuint32 sum", NAME),
        ("##@CRC fcs-32\nuint32 sum", NAME),
        (
            "##@CRC fcs32\nuint32 sum\n##@CRC fcs32\nuint32 second",
            "line 3: invalid `##@CRC` annotation: a message may annotate only one CRC field",
        ),
        (
            "##@CRC fcs32\n##@CRC fcs32\nuint32 sum",
            "line 2: invalid `##@CRC` annotation: a message may annotate only one CRC field",
        ),
        (
            "\n##@CRC fcs32\n",
            "line 2: invalid `##@CRC` annotation: the annotation is not followed by a ROS field",
        ),
        (
            "##@CRC fcs32\n##@Padding uint8 reserve",
            "line 1: invalid `##@CRC` annotation: the checksum annotation must precede a ROS field",
        ),
        ("##@Padding", "line 1: type with no field or constant name: \"##@Padding\""),
        ("##@Padding uint8 X=0", "line 1: a `##@Padding` annotation must declare a field"),
    ];
    for (text, said) in cases {
        let refused = parse_message(own_type(), text).expect_err(text);
        assert_eq!(refused.to_string(), said);
    }
    // A longer word is a comment like any other.
    let spec = parse_message(own_type(), "##@CRC32 x\n##@Paddings\nuint8 a").expect("parses");
    assert_eq!((spec.crc, spec.padding.len(), spec.fields.len()), (None, 0, 1));
}
