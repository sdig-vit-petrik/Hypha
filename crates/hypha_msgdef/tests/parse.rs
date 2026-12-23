//! Reading one message, one service and one definition text; what each refusal says. The
//! same over generated definitions: `msgdef_properties.rs`; the annotations:
//! `annotations.rs`; the values of constants: `constant.rs`.

use hypha_msgdef::definition::parse_definition;
use hypha_msgdef::parse::{parse_message, parse_service};
use hypha_msgdef::spec::{Constant, Field, FieldType, MessageSpec, Multiplicity, TypeName};

fn own_type() -> TypeName {
    TypeName::new("my_pkg", "MyMsg")
}

fn field(field_type: FieldType, multiplicity: Multiplicity, name: &str) -> Field {
    Field { field_type, multiplicity, name: String::from(name) }
}

fn constant(constant_type: FieldType, name: &str, value: &str) -> Constant {
    Constant { constant_type, name: String::from(name), value: String::from(value) }
}

#[test]
fn a_message_is_its_constants_and_its_fields_in_written_order() {
    let text = "# a whole comment line\n\
                int32 MAX_2 =  7  # a magic number\n\
                uint32 seq # a running counter, not = a constant\r\n\
                \x20  \n\
                string NOTE= a=b # kept \n\
                float64[3] point2d_a__b_\n\
                uint32 MASK=0x01000000\n\
                \n\
                geometry_msgs/Point[] class\n\
                Header header\n\
                \tOdometry Odom\n";
    let message = |package, name| FieldType::Message(TypeName::new(package, name));
    let expected = MessageSpec {
        type_name: own_type(),
        constants: vec![
            constant(FieldType::Int32, "MAX_2", "7"),
            constant(FieldType::Text, "NOTE", "a=b # kept"),
            constant(FieldType::UInt32, "MASK", "0x01000000"),
        ],
        fields: vec![
            field(FieldType::UInt32, Multiplicity::Unit, "seq"),
            field(FieldType::Float64, Multiplicity::Fixed(3), "point2d_a__b_"),
            field(message("geometry_msgs", "Point"), Multiplicity::Variable, "class"),
            field(message("std_msgs", "Header"), Multiplicity::Unit, "header"),
            field(message("my_pkg", "Odometry"), Multiplicity::Unit, "Odom"),
        ],
        padding: Vec::new(),
        crc: None,
    };
    assert_eq!(parse_message(own_type(), text), Ok(expected));
}

#[test]
fn every_builtin_name_is_its_type_and_renders_as_its_first_name() {
    let cases = [
        ("bool", FieldType::Bool),
        ("byte", FieldType::Byte),
        ("char", FieldType::Char),
        ("int8", FieldType::Int8),
        ("uint8", FieldType::UInt8),
        ("int16", FieldType::Int16),
        ("uint16", FieldType::UInt16),
        ("int32", FieldType::Int32),
        ("uint32", FieldType::UInt32),
        ("int64", FieldType::Int64),
        ("uint64", FieldType::UInt64),
        ("float32", FieldType::Float32),
        ("float64", FieldType::Float64),
        ("string", FieldType::Text),
        ("time", FieldType::Time),
        ("duration", FieldType::Duration),
    ];
    for (name, builtin) in &cases {
        for (suffix, multiplicity) in [
            ("", Multiplicity::Unit),
            ("[3]", Multiplicity::Fixed(3)),
            ("[]", Multiplicity::Variable),
        ] {
            let written = format!("{name}{suffix}");
            let spec = parse_message(own_type(), &format!("{written} value")).expect("parses");
            assert_eq!(spec.fields, [field(builtin.clone(), multiplicity, "value")]);
            assert_eq!(spec.fields[0].render_type(), written);
        }
    }
    // ROS 2's names of the two (#416).
    let text = "builtin_interfaces/Time stamp\nbuiltin_interfaces/Duration span";
    let spec = parse_message(own_type(), text).expect("parses");
    let types: Vec<String> = spec.fields.iter().map(Field::render_type).collect();
    assert_eq!(types, ["time", "duration"]);
}

#[test]
fn a_message_outside_the_syntax_is_refused_naming_its_line() {
    const DEFAULT: &str = "a default value is ROS 2 syntax, which is not supported";
    let cases = [
        ("uint32", "line 1: type with no field or constant name: \"uint32\""),
        ("uint32 seq\n[3] bad", "line 2: empty or malformed type: \"[3]\""),
        ("\nint32[abc] bad", "line 2: bad array size in \"int32[abc]\""),
        ("\nint32[3 bad", "line 2: bad array size in \"int32[3\""),
        ("\nstring # just a comment", "line 2: empty field or constant name"),
        ("\nint32 =5", "line 2: empty field or constant name"),
        ("\n/Foo bad", "line 2: type name has an empty package or an empty name: \"/Foo\""),
        ("\nfoo/ bad", "line 2: type name has an empty package or an empty name: \"foo/\""),
        ("float64 x 1.0", &format!("line 1: unexpected `1.0` after field `x`; {DEFAULT}")),
        ("int32 x y # why", &format!("line 1: unexpected `y` after field `x`; {DEFAULT}")),
        ("p/Point X=1", "line 1: constant type is not built in: \"p/Point\""),
        ("time X=1", "line 1: constant type is not built in: \"time\""),
        ("duration X=1", "line 1: constant type is not built in: \"duration\""),
        ("int32[] X=1", "line 1: a constant cannot be an array: \"int32[]\""),
        ("int32[2] X=1", "line 1: a constant cannot be an array: \"int32[2]\""),
        ("int32 X=ten", "line 1: constant value \"ten\" is not a int32 literal"),
        ("byte X=200", "line 1: constant value 200 is out of range for byte (-128 to 127)"),
        (
            "string MGRS = \"MGRS\"",
            "line 1: string constant `MGRS` is written in quotes (\"MGRS\"); ROS 1 keeps them in \
             the value, where ROS 2 drops them, which is not supported: write the value without \
             quotes",
        ),
    ];
    for (text, said) in cases {
        let refused = parse_message(own_type(), text).expect_err(text);
        assert_eq!(refused.to_string(), said);
    }
    for name in ["a-b", "2x", "_x", "x.y", "é"] {
        for text in [format!("int32 {name}"), format!("int32 {name}=1")] {
            let refused = parse_message(own_type(), &text).expect_err(&text);
            let said = format!(
                "line 1: field or constant name `{name}` is not a letter followed by letters, \
                 digits or `_`"
            );
            assert_eq!(refused.to_string(), said);
        }
    }
}

#[test]
fn a_service_is_split_at_its_one_separator() {
    let add = || TypeName::new("demo_msgs", "Add");
    let service = parse_service(add(), "int64 left\n---\nint64 sum\n").expect("parses");
    assert_eq!(service.request.type_name.full(), "demo_msgs/AddRequest");
    assert_eq!(service.response.type_name.full(), "demo_msgs/AddResponse");
    assert_eq!(service.request.fields, [field(FieldType::Int64, Multiplicity::Unit, "left")]);
    assert_eq!(service.response.fields, [field(FieldType::Int64, Multiplicity::Unit, "sum")]);

    // A refusal names the half and keeps the message error (#193).
    let cases = [
        ("int64 a\n", "service definition needs exactly one `---` separator, found 0"),
        ("---\n---\n", "service definition needs exactly one `---` separator, found 2"),
        ("int64 =1\n---\n", "invalid request: line 1: empty field or constant name"),
        ("---\nint64 =1\n", "invalid response: line 1: empty field or constant name"),
    ];
    for (text, said) in cases {
        assert_eq!(parse_service(add(), text).expect_err(text).to_string(), said);
    }
}

#[test]
fn a_definition_with_a_section_that_is_no_message_is_refused_naming_the_section() {
    let cases = [
        ("p/Inner", "int8 =1", "line 1: empty field or constant name"),
        ("Inner", "int8 x", "the name is not `package/Type`"),
        ("/Inner", "int8 x", "the name is not `package/Type`"),
        ("p/", "int8 x", "the name is not `package/Type`"),
    ];
    for (section, body, reason) in cases {
        let text = format!("uint32 seq\n{}\nMSG: {section}\n{body}\n", "=".repeat(80));
        let refused = parse_definition(&own_type(), &text).expect_err(section);
        let said = format!("section `{section}` is not a valid message: {reason}");
        assert_eq!(refused.to_string(), said);
    }
}

#[test]
fn every_message_in_the_tree_parses() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut pending = vec![root.join("crates"), root.join("examples"), root.join("apps")];
    let mut parsed = 0_usize;
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let skipped = name == "target" || name == "build" || name == "fixtures";
            if path.is_dir() && !skipped {
                pending.push(path);
                continue;
            }
            let is_message = path.extension().is_some_and(|extension| extension == "msg");
            if !is_message {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let result = parse_message(own_type(), &text);
            assert!(result.is_ok(), "{}: {result:?}", path.display());
            parsed = parsed.saturating_add(1);
        }
    }
    assert!(parsed > 50, "only {parsed} message files found");
}
