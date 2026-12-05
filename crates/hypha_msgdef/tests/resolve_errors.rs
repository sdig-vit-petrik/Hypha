//! The texts of the resolution errors, and the identity of a service whose halves share types.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

use hypha_msgdef::parse::parse_service;
use hypha_msgdef::resolve::{ResolveError, SpecSet, message_identity, service_identity};
use hypha_msgdef::spec::{Field, FieldType, Multiplicity, TypeName};

fn name(package: &str, type_name: &str) -> TypeName {
    TypeName::new(package, type_name)
}

#[test]
fn each_resolution_error_names_its_type_and_its_limit() {
    let rows = [
        (
            ResolveError::MissingType { missing: name("p", "Gone"), referenced_by: name("p", "A") },
            "type `p/Gone` has no definition; it is referenced by `p/A`",
        ),
        (
            ResolveError::Cycle { at: name("p", "A") },
            "type `p/A` depends on itself through a cycle",
        ),
        (
            ResolveError::NestingTooDeep { limit: 8, at: name("p", "B") },
            "type `p/B` nests deeper than 8 levels",
        ),
        (
            ResolveError::TooLarge { limit: 100, at: name("p", "C") },
            "type `p/C` expands to more than 100 nested messages",
        ),
    ];
    for (error, text) in rows {
        assert_eq!(error.to_string(), text);
    }
}

/// A service whose request holds its response type as a field: the identity of the
/// response is worked out once, with the request's.
#[test]
fn a_response_type_nested_in_the_request_has_one_identity() {
    let service = parse_service(name("p", "Srv"), "p/SrvResponse echoed\n---\nint32 sum\n")
        .expect("service parses");
    let mut specs = SpecSet::new();
    specs.insert(service.request.clone());
    specs.insert(service.response.clone());

    let identity = service_identity(&specs, &service).expect("identity resolves");
    let alone = message_identity(&specs, &service.response.type_name).expect("response resolves");
    assert_eq!(identity.response, alone);
    let request = message_identity(&specs, &service.request.type_name).expect("request resolves");
    assert_eq!(identity.request, request);
    assert_eq!(identity.service.len(), 32);
}

/// A half that names a type no spec defines is refused, naming the half.
#[test]
fn a_service_half_that_names_an_undefined_type_is_refused() {
    let mut service =
        parse_service(name("p", "Srv"), "int32 a\n---\nint32 sum\n").expect("service parses");
    let mut specs = SpecSet::new();
    specs.insert(service.request.clone());
    specs.insert(service.response.clone());
    // The set holds the half as parsed; the one handed over names a type of its own.
    service.request.fields.push(Field {
        field_type: FieldType::Message(name("p", "Ghost")),
        multiplicity: Multiplicity::Unit,
        name: String::from("ghost"),
    });

    assert_eq!(
        service_identity(&specs, &service),
        Err(ResolveError::MissingType {
            missing: name("p", "Ghost"),
            referenced_by: name("p", "SrvRequest"),
        })
    );
}
