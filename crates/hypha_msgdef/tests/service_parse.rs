//! ROS 1 service parsing tests.

use hypha_msgdef::parse::{ServiceParseError, parse_service};
use hypha_msgdef::spec::{FieldType, TypeName};

#[test]
#[expect(clippy::unwrap_used, reason = "a failing test stops with its message")]
fn service_splits_request_and_response() {
    let service = parse_service(
        TypeName::new("demo_msgs", "Add"),
        "int64 left\nint64 right\n---\nint64 sum\n",
    )
    .unwrap();
    assert_eq!(service.request.type_name.name, "AddRequest");
    assert_eq!(service.response.type_name.name, "AddResponse");
    assert_eq!(
        service.request.fields.first().map(|field| &field.field_type),
        Some(&FieldType::Int64)
    );
    assert_eq!(service.response.fields.first().map(|field| field.name.as_str()), Some("sum"));
}

#[test]
fn service_requires_exactly_one_separator() {
    let name = TypeName::new("demo_msgs", "Bad");
    assert_eq!(
        parse_service(name.clone(), "int64 value\n"),
        Err(ServiceParseError::InvalidSeparatorCount { count: 0 })
    );
    assert_eq!(
        parse_service(name, "---\n---\n"),
        Err(ServiceParseError::InvalidSeparatorCount { count: 2 })
    );
}

/// Each refusal of a service text names its half and keeps the message error (#193).
#[test]
#[expect(clippy::unwrap_used, reason = "a failing test stops with its message")]
fn a_refused_service_names_the_separator_or_the_half() {
    let separators = parse_service(TypeName::new("demo_msgs", "Add"), "int64 a\n").unwrap_err();
    assert_eq!(
        separators.to_string(),
        "service definition needs exactly one `---` separator, found 0"
    );
    for (text, half) in
        [("int64 a b c\n---\n", "invalid request: "), ("---\nint64 a b c\n", "invalid response: ")]
    {
        let error = parse_service(TypeName::new("demo_msgs", "Add"), text).unwrap_err();
        assert!(error.to_string().starts_with(half), "{error}");
    }
}
