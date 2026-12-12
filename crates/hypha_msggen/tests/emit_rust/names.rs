//! How a ROS field name becomes a Rust identifier: raw identifiers for keywords, and a
//! trailing underscore for the four that cannot be raw.

use hypha_msgdef::spec::{FieldType, Multiplicity, TypeName};
use hypha_msggen::emit_rust::emit_message;

use super::{field, spec_with_fields};

#[test]
fn keyword_field_name() {
    let spec = spec_with_fields(
        TypeName::new("my_msgs", "KeywordMsg"),
        vec![field(FieldType::UInt8, Multiplicity::Unit, "type")],
    );

    let output = emit_message(&spec, "kw_hash");

    assert!(output.contains("pub r#type: u8,"));
    assert!(output.contains("let r#type = reader.read_u8()?;"));
    assert!(output.contains("writer.write_u8(self.r#type)?;"));
}

#[test]
fn a_field_named_like_a_keyword_that_a_raw_identifier_can_spell_is_raw() {
    let spec = spec_with_fields(
        TypeName::new("my_msgs", "InMsg"),
        vec![
            field(FieldType::UInt8, Multiplicity::Unit, "in"),
            field(FieldType::UInt8, Multiplicity::Variable, "async"),
            field(FieldType::UInt8, Multiplicity::Fixed(2), "yield"),
        ],
    );

    let output = emit_message(&spec, "in_hash");

    assert!(output.contains("/// The `in` field.\n    pub r#in: u8,"));
    assert!(output.contains("pub r#async: ::alloc::vec::Vec<u8>,"));
    assert!(output.contains("pub r#yield: [u8; 2],"));
    assert!(output.contains("let r#in = reader.read_u8()?;"));
    assert!(output.contains("writer.write_u8(self.r#in)?;"));
    assert!(output.contains("Ok(Self { r#in, r#async, r#yield })"));
}

#[test]
fn a_field_that_cannot_be_a_raw_identifier_gets_a_trailing_underscore() {
    let spec = spec_with_fields(
        TypeName::new("my_msgs", "SelfMsg"),
        vec![
            field(FieldType::UInt8, Multiplicity::Unit, "self"),
            field(FieldType::UInt8, Multiplicity::Unit, "Self"),
            field(FieldType::UInt8, Multiplicity::Unit, "super"),
            field(FieldType::UInt8, Multiplicity::Unit, "crate"),
        ],
    );

    let output = emit_message(&spec, "self_hash");

    // The doc comment keeps the ROS name; only the Rust identifier changes.
    assert!(output.contains("/// The `self` field.\n    pub self_: u8,"));
    assert!(output.contains("pub Self_: u8,"));
    assert!(output.contains("pub super_: u8,"));
    assert!(output.contains("pub crate_: u8,"));
    assert!(output.contains("let self_ = reader.read_u8()?;"));
    assert!(output.contains("writer.write_u8(self.self_)?;"));
    assert!(output.contains("Ok(Self { self_, Self_, super_, crate_ })"));
    assert!(
        !output.contains("r#self") && !output.contains("r#crate") && !output.contains("r#super")
    );
}

#[test]
fn every_strict_and_reserved_keyword_of_rust_2024_is_escaped() {
    let raw = [
        "as", "async", "await", "break", "const", "continue", "dyn", "else", "enum", "extern",
        "false", "fn", "for", "gen", "if", "impl", "in", "let", "loop", "match", "mod", "move",
        "mut", "pub", "ref", "return", "static", "struct", "trait", "true", "try", "type",
        "unsafe", "use", "where", "while", "abstract", "become", "box", "do", "final", "macro",
        "override", "priv", "typeof", "unsized", "virtual", "yield",
    ];
    let spec = spec_with_fields(
        TypeName::new("my_msgs", "Keywords"),
        raw.iter().map(|name| field(FieldType::UInt8, Multiplicity::Unit, name)).collect(),
    );

    let output = emit_message(&spec, "keywords_hash");

    for name in raw {
        assert!(output.contains(&format!("pub r#{name}: u8,")), "{name}");
    }
    // Words that look like keywords but are not strict or reserved stay plain.
    let plain = spec_with_fields(
        TypeName::new("my_msgs", "Plain"),
        vec![
            field(FieldType::UInt8, Multiplicity::Unit, "union"),
            field(FieldType::UInt8, Multiplicity::Unit, "auto"),
        ],
    );
    let output = emit_message(&plain, "plain_hash");
    assert!(output.contains("pub union: u8,") && output.contains("pub auto: u8,"));
}
