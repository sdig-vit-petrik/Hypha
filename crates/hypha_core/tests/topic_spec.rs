//! Tests for topic specification construction and validation.

use hypha_core::port::{MAX_TOPIC_NAME_BYTES, TopicSpec, is_valid_topic_name};

const VALID_MD5: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn builders_set_each_configurable_value() {
    let plain = TopicSpec::new("/sensor/data").keeping(0);
    assert_eq!((plain.latch, plain.buffer_size), (false, None), "a depth of zero sets none");

    let spec = TopicSpec::new("/sensor/data")
        .latched()
        .keeping(8)
        .with_type("std_msgs/String")
        .with_md5(VALID_MD5)
        .with_definition("string data");
    assert_eq!(spec.name, "/sensor/data");
    assert!(spec.latch);
    assert_eq!(spec.buffer_size, Some(8));
    assert_eq!(spec.data_type, "std_msgs/String");
    assert_eq!(spec.md5, VALID_MD5);
    assert_eq!(spec.definition, "string data");
}

#[test]
fn valid_public_topic_names_are_accepted() {
    for name in [
        "/cmd_vel",
        "/robot/left_arm/joint_states",
        "/sensor_1/scan_raw",
        "/hyphae/node",
        "/a#request",
        "/a@0123456789abcdef",
        "/hypha/intercept/bench/state",
    ] {
        assert!(TopicSpec::new(name).has_valid_public_name(), "{name:?} must be accepted");
    }
    let longest = format!("/{}", "a".repeat(MAX_TOPIC_NAME_BYTES));
    assert!(TopicSpec::new(&longest).has_valid_public_name());
    assert!(!TopicSpec::new(&format!("{longest}a")).has_valid_public_name());
}

/// A name in the parameters may also be a `~/` name, which its node resolves.
#[test]
fn a_topic_name_is_a_public_one_or_one_under_the_node() {
    for name in ["/cmd_vel", "~/speed"] {
        assert!(is_valid_topic_name(name), "{name:?} must be accepted");
    }
    for name in ["cmd_vel", "~", "~speed", "~/", "~/a b", "/hypha/node"] {
        assert!(!is_valid_topic_name(name), "{name:?} must be rejected");
    }
}

#[test]
fn invalid_public_topic_names_are_rejected() {
    let invalid_names = [
        "",
        "/",
        "cmd_vel",
        "/hypha",
        "/hypha/node",
        "/hypha/srv/x",
        "/hypha/srv/x@0123456789abcdef/request",
        "/hypha/hk/graph/v1",
        "/*",
        "/robot/*",
        "//",
        "/robot//cmd",
        "/cmd/",
        "/.",
        "/robot/./cmd",
        "/..",
        "/robot/../cmd",
        "/cmd vel",
        "/cmd\tvel",
        "/cmd\nvel",
        "/cmd\0vel",
    ];

    for name in invalid_names {
        assert!(!TopicSpec::new(name).has_valid_public_name(), "{name:?} must be rejected");
    }
}

/// A transport takes any other name: hypha's own topics are not public ones.
#[test]
fn a_topic_without_a_name_is_not_valid() {
    assert!(!TopicSpec::new("").is_valid());
    assert!(TopicSpec::new("any other").is_valid());
}

#[test]
fn schema_identity_requires_a_type_and_lowercase_hex_md5() {
    let spec = |data_type, md5| TopicSpec::new("/schema").with_type(data_type).with_md5(md5);
    assert!(spec("pkg/Message", VALID_MD5).has_valid_schema_identity());
    for (data_type, md5) in [
        ("", VALID_MD5),
        ("pkg/Message", ""),
        ("pkg/Message", "0123456789abcdef0123456789abcde"),
        ("pkg/Message", "0123456789abcdef0123456789abcdef0"),
        ("pkg/Message", "0123456789abcdef0123456789abcdeF"),
        ("pkg/Message", "0123456789abcdef0123456789abcdeg"),
    ] {
        assert!(!spec(data_type, md5).has_valid_schema_identity(), "{data_type:?} {md5:?}");
    }
}

#[test]
fn the_stream_of_an_endpoint_is_that_of_its_md5_or_the_one_of_no_schema() {
    let hash = |md5| TopicSpec::new("/schema").with_md5(md5).stream_schema_hash();
    assert_eq!(hash(""), Some(0));
    let first_eight_bytes = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
    assert_eq!(hash(VALID_MD5), Some(u64::from_le_bytes(first_eight_bytes)));
    assert_eq!(hash("0123"), None);
}
