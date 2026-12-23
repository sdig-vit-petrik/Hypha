//! A parameter value prints as TOML writes it.

use hypha_core::parameters::ParamValue::{self, Bool, Float, Int, Text};

#[test]
fn a_value_prints_as_toml_writes_it() {
    let cases: [(ParamValue, &str); 11] = [
        (Int(1), "1"),
        (Float(1.0), "1.0"),
        (Float(-2.0), "-2.0"),
        (Float(45.5), "45.5"),
        (Float(1e300), "1e300"),
        (Float(1e-300), "1e-300"),
        (Float(f64::NAN), "nan"),
        (Float(f64::INFINITY), "inf"),
        (Float(f64::NEG_INFINITY), "-inf"),
        (Text("safe".to_string()), "\"safe\""),
        (Bool(true), "true"),
    ];
    for (value, text) in cases {
        assert_eq!(value.to_string(), text);
    }
}
