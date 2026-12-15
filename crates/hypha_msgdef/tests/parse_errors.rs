//! The text of each parse refusal.

use hypha_msgdef::parse::ParseError;

/// Every refusal names its line and what was wrong; a table, so that no message depends on
/// what the property tests happen to generate.
#[test]
fn each_parse_error_says_its_line_and_what_is_wrong() {
    let text = || String::from("x");
    let cases = [
        (ParseError::MissingName { line: 1, text: text() }, "type with no field or constant name"),
        (ParseError::InvalidType { line: 1, text: text() }, "empty or malformed type: \"x\""),
        (ParseError::InvalidArraySize { line: 1, text: text() }, "bad array size in \"x\""),
        (ParseError::EmptyName { line: 1 }, "empty field or constant name"),
        (ParseError::InvalidName { line: 1, text: text() }, "name `x` is not a letter"),
        (
            ParseError::TrailingText { line: 1, name: String::from("f"), text: text() },
            "unexpected `x` after field `f`",
        ),
        (
            ParseError::InvalidTypeName { line: 1, text: text() },
            "an empty package or an empty name",
        ),
        (ParseError::NonBuiltinConstant { line: 1, text: text() }, "constant type is not built in"),
        (
            ParseError::InvalidConstantValue {
                line: 1,
                text: text(),
                constant_type: String::from("int8"),
            },
            "constant value \"x\" is not a int8 literal",
        ),
        (
            ParseError::ConstantOutOfRange {
                line: 1,
                text: String::from("300"),
                constant_type: String::from("uint8"),
                min: String::from("0"),
                max: String::from("255"),
            },
            "constant value 300 is out of range for uint8 (0 to 255)",
        ),
        (ParseError::ArrayConstant { line: 1, text: text() }, "a constant cannot be an array"),
        (ParseError::PaddingConstant { line: 1 }, "a `##@Padding` annotation must declare a field"),
        (
            ParseError::CrcAnnotation { line: 1, reason: String::from("why") },
            "invalid `##@CRC` annotation: why",
        ),
        (
            ParseError::QuotedStringConstant { line: 1, name: String::from("S"), text: text() },
            "string constant `S` is written in quotes (x)",
        ),
    ];
    for (error, said) in cases {
        let message = error.to_string();
        assert!(message.starts_with("line 1: ") && message.contains(said), "{message}");
    }
}
