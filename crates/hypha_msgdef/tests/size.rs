//! The fixed encoded size of a verified definition, and its refusals.

mod common;

use common::{SEPARATOR, ladder};
use hypha_msgdef::md5::md5_from_definition;
use hypha_msgdef::size::{EncodedSize, SizeError, verified_encoded_size};
use hypha_msgdef::spec::MAX_NESTING_DEPTH;

#[test]
fn a_size_is_fixed_when_every_field_has_a_fixed_width() {
    let all = "bool a\nbyte b\nchar c\nint8 d\nuint8 e\nint16 f\nuint16 g\nint32 h\nuint32 i\n\
               float32 j\nint64 k\nuint64 l\nfloat64 m\ntime n\nduration o\nint32 CONST=3";
    let point = format!("{SEPARATOR}\nMSG: p/Point\nfloat64 x\nfloat64 y\nfloat64 z");
    let header = format!("{SEPARATOR}\nMSG: std_msgs/Header\nuint32 seq\ntime stamp\nstring id");
    let cases = [
        (String::new(), EncodedSize::Fixed(0)),
        (String::from(all), EncodedSize::Fixed(5 + 2 * 2 + 3 * 4 + 5 * 8)),
        (
            format!("Point[3] corners\nfloat64[9] covariance\n{point}"),
            EncodedSize::Fixed(3 * 24 + 9 * 8),
        ),
        (String::from("string data"), EncodedSize::Variable),
        (String::from("float32[] values"), EncodedSize::Variable),
        (format!("Header header\nfloat64 x\n{header}"), EncodedSize::Variable),
    ];
    for (definition, size) in cases {
        let md5 = md5_from_definition("p/T", &definition).expect("the definition is complete");
        assert_eq!(verified_encoded_size("p/T", &md5, &definition), Ok(size), "{definition}");
    }
}

#[test]
fn a_definition_without_a_size_is_refused() {
    const MAX: usize = usize::MAX;
    let limit = MAX_NESTING_DEPTH;
    let identity = |definition: &str| md5_from_definition("p/L0", definition).unwrap_or_default();
    let other_type = SizeError::Md5Mismatch { computed: identity("int64 a") };
    let cases = [
        ("p/L0", String::from("q/Missing m"), SizeError::Unreadable),
        ("p/L0", String::from("L0 itself"), SizeError::Unreadable),
        ("p/L0", String::from("int32"), SizeError::Unreadable),
        ("NoPackage", String::from("int32 a"), SizeError::Unreadable),
        ("p/L0", ladder(limit + 1, 1, 1), SizeError::NestingTooDeep { limit }),
        ("p/L0", ladder(limit, 2, 1), SizeError::TooLarge),
        ("p/L0", format!("uint8[{MAX}] a\nuint8 b"), SizeError::TooLarge),
        ("p/L0", format!("uint16[{MAX}] a"), SizeError::TooLarge),
    ];
    for (type_name, definition, error) in cases {
        let md5 = identity(&definition);
        assert_eq!(verified_encoded_size(type_name, &md5, &definition), Err(error), "{definition}");
    }
    let refused = verified_encoded_size("p/L0", &identity("int32 a"), "int64 a");
    assert_eq!(refused, Err(other_type));
}
