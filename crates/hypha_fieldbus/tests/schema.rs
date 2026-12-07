//! A route's ROS schema resolved at run time (#631): the MD5 and canonical definition of
//! a live stream's retained record match the ROS 1 golden vectors, and mismatched or
//! malformed records are refused.

#![expect(clippy::expect_used, reason = "a failed setup is a test failure")]

mod common;

use hypha_fieldbus::RosSchema;

/// Nested types, fixed arrays and a variable array of nested messages
/// (`crates/hypha_msgdef/tests/fixtures/golden_md5.txt`).
const GOLDEN: [(&str, &str); 4] = [
    ("std_msgs/Header", "2176decaecbce78abc3b96ef049fabed"),
    ("geometry_msgs/PoseStamped", "d3812c3cbc69362b77dc0b19b345f8f5"),
    ("sensor_msgs/Imu", "6a62c6daae103f4ff57a132d6f95cec2"),
    ("nav_msgs/Path", "6227e2b7e9cce15051f669a5e197bbf7"),
];

#[test]
fn records_give_the_golden_identity() {
    for (data_type, md5) in GOLDEN {
        let record = common::schema(data_type).expect("the record verifies");
        assert_eq!(record.md5, md5, "{data_type}");
        assert_eq!(record.data_type, data_type);
        let again = RosSchema::from_record(data_type, md5, &record.definition)
            .expect("the canonical definition is a valid record");
        assert_eq!(again.definition, record.definition, "{data_type}");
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
        ("pkg/Loop", other_md5, "pkg/Loop next", "Cycle"),
    ];
    for (data_type, md5, definition, reason) in refused {
        let error = RosSchema::from_record(data_type, md5, definition).expect_err("refused");
        assert!(error.reason().contains(reason), "{error}");
    }
}
