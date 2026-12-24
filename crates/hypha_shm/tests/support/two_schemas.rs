//! Two schemas of one type name, and what the tests of topic name overloading send and receive.

use hypha_core::port::TopicSpec;

pub(crate) const FIRST_MD5: &str = "d9d213e8c146065ec958333c617eb1a6";
pub(crate) const SECOND_MD5: &str = "581e4b1bda6a172aa19e1038a38e01eb";

pub(crate) fn first(topic: &str) -> TopicSpec {
    TopicSpec::new(topic)
        .with_type("overload_test/Kind")
        .with_md5(FIRST_MD5)
        .with_definition("uint32 value")
        .keeping(4)
}

pub(crate) fn second(topic: &str) -> TopicSpec {
    TopicSpec::new(topic)
        .with_type("overload_test/Kind")
        .with_md5(SECOND_MD5)
        .with_definition("int32 value\nstring label\n")
        .keeping(4)
}

pub(crate) fn send(publisher: &hypha_shm::Publisher, byte: u8) {
    let mut loan = publisher.loan(1).expect("loan");
    if let Some(first) = loan.as_mut_bytes().get_mut(0) {
        *first = byte;
    }
    loan.send_frame(super::sealed_send::metadata(), 0).expect("send");
}

pub(crate) fn received(subscriber: &hypha_shm::Subscriber) -> Vec<u8> {
    let mut bytes = Vec::new();
    while let Some(sample) = subscriber.try_receive().expect("receive") {
        bytes.extend_from_slice(sample.payload());
    }
    bytes
}
