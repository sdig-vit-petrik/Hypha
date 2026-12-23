//! The dependencies of a message: their order in the definition text, what cannot be
//! resolved, the limits, and the identities of a service. The identity of every message of
//! the repository: `golden_md5.rs`.
#![cfg(test)]

mod common;

use common::{SEPARATOR, ladder};
use hypha_msgdef::definition::parse_definition;
use hypha_msgdef::parse::{parse_message, parse_service};
use hypha_msgdef::resolve::{
    ResolveError, SpecSet, check_expansion, definition_text, message_identity, service_identity,
};
use hypha_msgdef::spec::{
    Field, FieldType, MAX_NESTING_DEPTH, Multiplicity, ServiceSpec, TypeName,
};

fn name(full: &str) -> TypeName {
    let (package, type_name) = full.split_once('/').expect("a `package/Type` name");
    TypeName::new(package, type_name)
}

fn specs(types: &[(&str, &str)]) -> SpecSet {
    let mut specs = SpecSet::new();
    for (full, body) in types {
        specs.insert(parse_message(name(full), body).expect("the body parses"));
    }
    specs
}

#[test]
fn a_definition_text_is_the_root_and_then_each_type_it_reaches_once_nearest_first() {
    let specs = specs(&[
        ("p/Root", "A[] first\nint32 X=1\nB second\nfloat64[3] third\nuint32 Y=2"),
        ("p/A", "C nested"),
        ("p/B", "C nested\nA again"),
        ("p/C", "uint8[] data"),
        ("p/Unused", "int8 x"),
    ]);
    let expected = format!(
        "int32 X=1\nuint32 Y=2\np/A[] first\np/B second\nfloat64[3] third\n\
         {SEPARATOR}\nMSG: p/A\np/C nested\n\
         {SEPARATOR}\nMSG: p/B\np/C nested\np/A again\n\
         {SEPARATOR}\nMSG: p/C\nuint8[] data"
    );
    assert_eq!(definition_text(&specs, &name("p/Root")), Ok(expected));
}

#[test]
fn a_type_that_cannot_be_resolved_is_refused() {
    let ladder = |depth, fan| parse_definition(&name("p/L0"), &ladder(depth, fan, 1)).unwrap();
    let cases = [
        (specs(&[]), "type `p/L0` has no definition; it is referenced by `p/L0`"),
        (
            specs(&[("p/L0", "L1 a"), ("p/L1", "q/Gone b")]),
            "type `q/Gone` has no definition; it is referenced by `p/L1`",
        ),
        (specs(&[("p/L0", "L0 a")]), "type `p/L0` depends on itself through a cycle"),
        (
            specs(&[("p/L0", "L1 a"), ("p/L1", "L2 b"), ("p/L2", "L1 c")]),
            "type `p/L1` depends on itself through a cycle",
        ),
        (ladder(MAX_NESTING_DEPTH + 1, 1), "type `p/L64` nests deeper than 64 levels"),
        // A count that walked every path would visit 2^64 of them and never end.
        (ladder(MAX_NESTING_DEPTH, 2), "type `p/L0` expands to more than 65536 nested messages"),
    ];
    for (specs, said) in cases {
        let refused = check_expansion(&specs, &name("p/L0")).expect_err(said);
        assert_eq!(refused.to_string(), said);
        assert_eq!(message_identity(&specs, &name("p/L0")), Err(refused.clone()));
        assert_eq!(definition_text(&specs, &name("p/L0")), Err(refused));
    }
}

/// A chain of `levels` types whose root also names every 60th of them, the deepest first, so
/// that each of these is first reached on a short path.
fn chain_with_shortcuts(levels: usize) -> SpecSet {
    let shortcuts: Vec<String> =
        (0..levels).step_by(60).rev().map(|level| format!("L{level} f{level}")).collect();
    let chain = ladder(levels, 1, 1);
    let text = format!("{}\n{SEPARATOR}\nMSG: p/L0\n{chain}", shortcuts.join("\n"));
    parse_definition(&name("p/Root"), &text).expect("the chain parses")
}

#[test]
fn a_type_first_reached_on_a_short_path_has_its_long_path_checked() {
    let refused = check_expansion(&chain_with_shortcuts(200), &name("p/Root"));
    let limit = MAX_NESTING_DEPTH;
    assert!(matches!(refused, Err(ResolveError::NestingTooDeep { limit: at, .. }) if at == limit));
}

#[test]
#[cfg_attr(miri, ignore = "a scale test: the chain takes Miri more than ten minutes")]
fn a_chain_of_any_length_is_refused_without_recursion() {
    let refused = check_expansion(&chain_with_shortcuts(200_000), &name("p/Root"));
    assert!(matches!(refused, Err(ResolveError::NestingTooDeep { .. })), "{refused:?}");
}

fn service(text: &str) -> (ServiceSpec, SpecSet) {
    let service = parse_service(name("p/Srv"), text).expect("the service parses");
    let mut specs = SpecSet::new();
    specs.insert(service.request.clone());
    specs.insert(service.response.clone());
    (service, specs)
}

/// The three values are the ones ROS 1 gives `rospy_tutorials/AddTwoInts`.
#[test]
fn a_service_has_an_identity_and_so_has_each_half() {
    let (service, specs) = service("int64 a\nint64 b\n---\nint64 sum\n");
    let identity = service_identity(&specs, &service).expect("the identity resolves");
    assert_eq!(identity.service, "6a2e34150c00229791cc89ff309fff21");
    assert_eq!(identity.request, "36d09b846be0b371c5f190354dd3153e");
    assert_eq!(identity.response, "b88405221c77b1878a3cbbfff53428d7");
}

/// The identity of a response that the request holds is worked out once, with the request's.
#[test]
fn a_response_nested_in_the_request_has_one_identity() {
    let (service, specs) = service("SrvResponse echoed\n---\nint32 sum\n");
    let identity = service_identity(&specs, &service).expect("the identity resolves");
    let alone = |half: &TypeName| message_identity(&specs, half).expect("the half resolves");
    assert_eq!(identity.request, alone(&service.request.type_name));
    assert_eq!(identity.response, alone(&service.response.type_name));
}

#[test]
fn a_service_half_that_names_an_undefined_type_is_refused() {
    let (mut service, specs) = service("int32 a\n---\nint32 sum\n");
    // The set holds the half as parsed; the one handed over names a type of its own.
    service.request.fields.push(Field {
        field_type: FieldType::Message(name("p/Ghost")),
        multiplicity: Multiplicity::Unit,
        name: String::from("ghost"),
    });
    let refused =
        ResolveError::MissingType { missing: name("p/Ghost"), referenced_by: name("p/SrvRequest") };
    assert_eq!(service_identity(&specs, &service), Err(refused));
}
