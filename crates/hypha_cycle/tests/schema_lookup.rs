//! Schema lookup: what of the transport's answer is accepted, and what is kept. The bound of
//! the caches: the tests in `src/schema.rs`.
#![cfg(test)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::Duration;

use hypha_core::port::{PortError, SchemaSelector, TopicSpec};
use hypha_cycle::{ResolvedIdentity, SchemaFailure, SchemaState, SchemaTransport};
use hypha_wire::schema_record::write_schema_record;

const MD5: &str = "fdb28210bfa9d7c91146260178d9a584";
const TYPE: &str = "std_msgs/Float64";

type Answer = Result<Option<Vec<u8>>, PortError>;

/// Gives `answers` in order and keeps what it was asked.
struct FakeTransport {
    answers: RefCell<VecDeque<Answer>>,
    requests: RefCell<Vec<SchemaSelector>>,
}

impl FakeTransport {
    fn new(answers: impl IntoIterator<Item = Answer>) -> Self {
        let answers = RefCell::new(answers.into_iter().collect());
        Self { answers, requests: RefCell::default() }
    }
}

impl SchemaTransport for FakeTransport {
    fn lookup_schema(&self, _: &str, selector: SchemaSelector, _: Duration) -> Answer {
        self.requests.borrow_mut().push(selector);
        self.answers.borrow_mut().pop_front().unwrap_or(Ok(None))
    }
}

fn record(data_type: &str, definition: &str) -> Vec<u8> {
    let mut bytes = vec![0; 128];
    let written = write_schema_record(&mut bytes, data_type, MD5, definition).expect("fits");
    bytes.truncate(written);
    bytes
}

fn lookup(
    state: &SchemaState,
    transport: &FakeTransport,
    data_type: &str,
) -> Result<String, SchemaFailure> {
    let spec = TopicSpec::new("/values").with_type(data_type).with_md5(MD5);
    state.lookup(transport, &spec, Duration::ZERO)
}

#[test]
fn a_definition_is_kept_for_its_type_and_an_identity_for_its_hash() {
    let state = SchemaState::default();
    let float = || Ok(Some(record(TYPE, "float64 data")));
    let transport =
        FakeTransport::new([float(), Ok(Some(record("std_msgs/String", "string data"))), float()]);
    let hash = hypha_wire::schema_hash_from_md5(MD5).expect("a valid MD5");
    let identity = ResolvedIdentity {
        data_type: TYPE.into(),
        md5: MD5.into(),
        definition: "float64 data".into(),
    };
    assert_eq!(state.cached_definition("/values", TYPE, MD5), None);
    assert_eq!(state.cached_identity("/values", hash), None);
    for _ in 0..2 {
        assert_eq!(lookup(&state, &transport, TYPE), Ok("float64 data".into()));
        assert_eq!(lookup(&state, &transport, "std_msgs/String"), Ok("string data".into()));
        let resolved = state.resolve_hash(&transport, "/values", hash, Duration::ZERO);
        assert_eq!(resolved, Ok(Some(identity.clone())));
    }
    let md5 = || SchemaSelector::Md5(MD5.to_owned());
    assert_eq!(*transport.requests.borrow(), [md5(), md5(), SchemaSelector::Hash(hash)]);
    assert_eq!(state.cached_definition("/values", TYPE, MD5), Some("float64 data".into()));
    assert_eq!(state.cached_identity("/values", hash), Some(identity));
    assert_eq!(state.cached_definition("/other", TYPE, MD5), None);
}

/// A caller of [`SchemaState::lookup`] learns whether a bounded resource ran out, one of
/// [`SchemaState::resolve_hash`] the transport's own cause.
#[test]
fn an_answer_without_the_schema_is_refused_and_not_kept() {
    use SchemaFailure::{Backend, InvalidSchema, NotAvailable, ResourceLimit, Transport};

    let failed = |cause, failure| (Err(cause), failure, Err(Transport(cause)));
    let cases = [
        (Ok(None), NotAvailable, Ok(None)),
        (Ok(Some(vec![0, 1, 2])), InvalidSchema, Err(InvalidSchema)),
        failed(PortError::PoolExhausted, ResourceLimit),
        failed(PortError::LoanLimit, ResourceLimit),
        failed(PortError::BorrowLimit, ResourceLimit),
        failed(PortError::ResourceLimit, ResourceLimit),
        failed(PortError::Disconnected, Backend),
        failed(PortError::Timeout, Backend),
        failed(PortError::Backend(5), Backend),
    ];
    for (answer, failure, resolved) in cases {
        let answers =
            || FakeTransport::new([answer.clone(), Ok(Some(record(TYPE, "float64 data")))]);
        let (state, transport) = (SchemaState::default(), answers());
        assert_eq!(lookup(&state, &transport, TYPE), Err(failure), "{answer:?}");
        assert!(lookup(&state, &transport, TYPE).is_ok(), "{answer:?} was kept");

        let transport = answers();
        let resolve = || state.resolve_hash(&transport, "/values", 7, Duration::ZERO);
        assert_eq!(resolve(), resolved, "{answer:?}");
        assert!(matches!(resolve(), Ok(Some(_))), "{answer:?} was kept");
    }
    let other_type = FakeTransport::new([Ok(Some(record("std_msgs/String", "string data")))]);
    assert_eq!(lookup(&SchemaState::default(), &other_type, TYPE), Err(InvalidSchema));
}
