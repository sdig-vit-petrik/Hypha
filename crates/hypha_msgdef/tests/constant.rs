//! The types that hold a constant, and the refusal of the others.

use hypha_msgdef::constant::{ConstantValue, ConstantValueError, constant_value};
use hypha_msgdef::spec::{Constant, FieldType, TypeName};

fn constant(constant_type: FieldType, value: &str) -> Constant {
    Constant { constant_type, name: String::from("X"), value: String::from(value) }
}

#[test]
fn a_time_a_duration_or_a_message_holds_no_constant() {
    let types = [FieldType::Time, FieldType::Duration, FieldType::Message(TypeName::new("p", "M"))];
    for constant_type in types {
        let held = constant(constant_type.clone(), "1");
        assert_eq!(
            constant_value(&held),
            Err(ConstantValueError::NotAConstantType),
            "{}",
            constant_type.render()
        );
    }
}

#[test]
fn the_ten_integer_types_hold_a_constant_inside_their_range() {
    let rows = [
        (FieldType::Byte, "-128", ConstantValue::Signed(-128)),
        (FieldType::Int8, "127", ConstantValue::Signed(127)),
        (FieldType::Char, "255", ConstantValue::Unsigned(255)),
        (FieldType::UInt8, "0", ConstantValue::Unsigned(0)),
        (FieldType::Int16, "-32768", ConstantValue::Signed(-32768)),
        (FieldType::UInt16, "65535", ConstantValue::Unsigned(65535)),
        (FieldType::Int32, "-0x80000000", ConstantValue::Signed(i64::from(i32::MIN))),
        (FieldType::UInt32, "4294967295", ConstantValue::Unsigned(u64::from(u32::MAX))),
        (FieldType::Int64, "9223372036854775807", ConstantValue::Signed(i64::MAX)),
        (FieldType::UInt64, "18446744073709551615", ConstantValue::Unsigned(u64::MAX)),
    ];
    for (constant_type, text, expected) in rows {
        let name = constant_type.render();
        assert_eq!(constant_value(&constant(constant_type, text)), Ok(expected), "{name}");
    }
}
