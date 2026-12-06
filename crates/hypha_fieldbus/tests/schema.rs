//! A route's ROS schema resolved at run time (#631): the MD5 and the canonical
//! definition match the ROS 1 golden vectors, from `.msg` files and from a stream's
//! retained record alike.

#![expect(clippy::expect_used, reason = "a failed setup is a test failure")]

mod common;

use hypha_fieldbus::{ConfigError, RosSchema};

/// Nested types, fixed arrays and a variable array of nested messages
/// (`crates/hypha_msgdef/tests/fixtures/golden_md5.txt`).
const GOLDEN: [(&str, &str); 4] = [
    ("std_msgs/Header", "2176decaecbce78abc3b96ef049fabed"),
    ("geometry_msgs/PoseStamped", "d3812c3cbc69362b77dc0b19b345f8f5"),
    ("sensor_msgs/Imu", "6a62c6daae103f4ff57a132d6f95cec2"),
    ("nav_msgs/Path", "6227e2b7e9cce15051f669a5e197bbf7"),
];

#[test]
fn files_and_records_give_the_golden_identity() {
    for (data_type, md5) in GOLDEN {
        let loaded = common::schema(data_type).expect("the type's files load");
        assert_eq!(loaded.md5, md5, "{data_type}");
        assert_eq!(loaded.data_type, data_type);
        let record = RosSchema::from_record(data_type, md5, &loaded.definition)
            .expect("the canonical definition is a valid record");
        assert_eq!(record.definition, loaded.definition, "{data_type}");
    }
    let path = common::schema("nav_msgs/Path").expect("loads");
    assert!(path.definition.contains("MSG: geometry_msgs/PoseStamped"));
    assert!(path.definition.contains("MSG: std_msgs/Header"));
}

#[test]
fn a_record_of_another_identity_or_shape_is_refused() {
    let header = common::schema("std_msgs/Header").expect("loads");
    let other_md5 = "d3812c3cbc69362b77dc0b19b345f8f5";
    let refused = [
        ("std_msgs/Header", other_md5, header.definition.as_str(), "hashes to"),
        ("Header", other_md5, header.definition.as_str(), "is not `package/Name`"),
        ("../Header", other_md5, header.definition.as_str(), "is not `package/Name`"),
        ("std_msgs/Header", other_md5, "uint32 seq\nnot a field line here", "definition of"),
    ];
    for (data_type, md5, definition, reason) in refused {
        let error = RosSchema::from_record(data_type, md5, definition).expect_err("refused");
        assert!(matches!(error, ConfigError::Invalid(_)), "{error:?}");
        assert!(error.reason().contains(reason), "{error}");
    }
}

#[test]
fn a_type_without_a_file_or_with_a_broken_one_is_named() {
    let missing = common::schema("train_msgs/NoSuchType").expect_err("no file");
    assert!(matches!(missing, ConfigError::NotFound(_)), "{missing:?}");
    assert!(missing.reason().contains("train_msgs/NoSuchType"), "{missing}");
    let mut broken = |_: &hypha_msgdef::spec::TypeName| Ok(Some(String::from("uint32 seq x y")));
    let error = RosSchema::load("pkg/Broken", &mut broken).expect_err("does not parse");
    assert!(error.reason().contains("pkg/Broken.msg"), "{error}");
    let mut cyclic = |_: &hypha_msgdef::spec::TypeName| Ok(Some(String::from("pkg/Loop next")));
    let error = RosSchema::load("pkg/Loop", &mut cyclic).expect_err("a cycle");
    assert!(error.reason().contains("pkg/Loop"), "{error}");
    let mut unreadable = |_: &hypha_msgdef::spec::TypeName| {
        Err(ConfigError::Invalid(String::from("pkg/Locked.msg: permission denied")))
    };
    let error = RosSchema::load("pkg/Locked", &mut unreadable).expect_err("a read error");
    assert_eq!(error.reason(), "pkg/Locked.msg: permission denied");
}
