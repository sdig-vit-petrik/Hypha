//! The value of a constant, by its type.

use hypha_msgdef::constant::ConstantValueError::{
    NotAConstantType, NotALiteral, OutOfRange, QuotedText,
};
use hypha_msgdef::constant::{ConstantValue, ConstantValueError, constant_value};
use hypha_msgdef::spec::{Constant, FieldType, TypeName};

fn value(constant_type: &FieldType, text: &str) -> Result<ConstantValue, ConstantValueError> {
    let (constant_type, value) = (constant_type.clone(), String::from(text));
    constant_value(&Constant { constant_type, name: String::from("X"), value })
}

#[test]
fn an_integer_type_holds_its_limits_and_nothing_past_them() {
    let signed = |min: i64, max: i64| (i128::from(min), i128::from(max));
    let types = [
        (FieldType::Byte, signed(-128, 127)),
        (FieldType::Char, (0, 255)),
        (FieldType::Int8, signed(-128, 127)),
        (FieldType::UInt8, (0, 255)),
        (FieldType::Int16, signed(i16::MIN.into(), i16::MAX.into())),
        (FieldType::UInt16, (0, u16::MAX.into())),
        (FieldType::Int32, signed(i32::MIN.into(), i32::MAX.into())),
        (FieldType::UInt32, (0, u32::MAX.into())),
        (FieldType::Int64, signed(i64::MIN, i64::MAX)),
        (FieldType::UInt64, (0, u64::MAX.into())),
    ];
    let far = "9".repeat(42);
    for (integer, (min, max)) in types {
        for held in [min, max] {
            let expected = match (min, i64::try_from(held), u64::try_from(held)) {
                (0, _, Ok(unsigned)) => ConstantValue::Unsigned(unsigned),
                (_, Ok(signed), _) => ConstantValue::Signed(signed),
                _ => panic!("{held} is no 64-bit integer"),
            };
            assert_eq!(value(&integer, &held.to_string()), Ok(expected), "{integer:?}");
        }
        let limits = OutOfRange { min: min.to_string(), max: max.to_string() };
        for past in [(min - 1).to_string(), (max + 1).to_string(), far.clone(), format!("-{far}")] {
            assert_eq!(value(&integer, &past), Err(limits.clone()), "{integer:?} {past}");
        }
    }
}

#[test]
fn a_constant_is_a_literal_of_its_type() {
    let integer = |text| value(&FieldType::Int32, text);
    for (text, held) in [("+5", 5), ("-0x80", -128), ("0Xff", 255), ("007", 7)] {
        assert_eq!(integer(text), Ok(ConstantValue::Signed(held)), "{text}");
    }
    for text in ["1_000", "1.0", "", "0x", "0xG1", "ten", "+-1", "-"] {
        assert_eq!(integer(text), Err(NotALiteral), "{text}");
    }

    let float = |text| value(&FieldType::Float64, text);
    let floats =
        [("-1", -1.0), ("1e3", 1000.0), ("1.5", 1.5), (".5", 0.5), ("2.", 2.0), ("-5E-1", -0.5)];
    for (text, held) in floats {
        assert_eq!(float(text), Ok(ConstantValue::Float(held)), "{text}");
    }
    for text in ["inf", "nan", "abc", "1x", "1e", "1e5x", "0x10", ".", "x.5", "1.x", ""] {
        assert_eq!(float(text), Err(NotALiteral), "{text}");
    }
    assert!(matches!(float("1e400"), Err(OutOfRange { .. })));
    let float32 = |text| value(&FieldType::Float32, text);
    let limits =
        OutOfRange { min: "-3.4028234663852886e38".into(), max: "3.4028234663852886e38".into() };
    assert_eq!(float32("1e39"), Err(limits));
    assert_eq!(float32("3.4028234663852886e38"), Ok(ConstantValue::Float(f32::MAX.into())));

    let boolean = |text| value(&FieldType::Bool, text);
    for (text, held) in [
        ("true", true),
        ("True", true),
        ("1", true),
        ("false", false),
        ("False", false),
        ("0", false),
    ] {
        assert_eq!(boolean(text), Ok(ConstantValue::Bool(held)), "{text}");
    }
    for text in ["TRUE", "yes", "2", ""] {
        assert_eq!(boolean(text), Err(NotALiteral), "{text}");
    }
}

/// ROS 2 writes a string constant in quotes; ROS 1 keeps them, so its value would never equal
/// the one a ROS 2 peer means (#396).
#[test]
fn a_string_in_quotes_is_refused_and_other_quotes_are_part_of_it() {
    for text in ["\"MGRS\"", "'b'", "\"\""] {
        assert_eq!(value(&FieldType::Text, text), Err(QuotedText), "{text}");
    }
    for text in ["", "\"", "MGRS", "\"half", "half'", "say \"hi\"", "\"a\" or 'b'"] {
        assert_eq!(value(&FieldType::Text, text), Ok(ConstantValue::Text(text.into())), "{text}");
    }
}

#[test]
fn a_time_a_duration_or_a_message_holds_no_constant() {
    let types = [FieldType::Time, FieldType::Duration, FieldType::Message(TypeName::new("p", "M"))];
    for constant_type in types {
        assert_eq!(value(&constant_type, "1"), Err(NotAConstantType), "{constant_type:?}");
    }
}
