//! MD5, and the ROS 1 identity of a definition text.

use hypha_msgdef::md5::{md5_from_definition, md5_hex};

#[test]
fn md5_gives_the_published_digests() {
    // The test suite of RFC 1321.
    let published: [(&[u8], &str); 7] = [
        (b"", "d41d8cd98f00b204e9800998ecf8427e"),
        (b"a", "0cc175b9c0f1b6a831c399e269772661"),
        (b"abc", "900150983cd24fb0d6963f7d28e17f72"),
        (b"message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
        (b"abcdefghijklmnopqrstuvwxyz", "c3fcd3d76192e4007dfb496cca67e13b"),
        (
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
            "d174ab98d277d9f5a5611c2c9f419d9f",
        ),
        (&b"1234567890".repeat(8), "57edf4a22be3c955ac49da2e2107b67a"),
    ];
    for (bytes, digest) in published {
        assert_eq!(md5_hex(bytes), digest, "{}", bytes.escape_ascii());
    }
    // Around the padding boundaries: Python's hashlib over the repeated alphabet.
    let alphabet = b"abcdefghijklmnopqrstuvwxyz".repeat(3);
    let boundaries = [
        (55, "0d7ae056b2f015cd7dc67494efd658f1"),
        (56, "31fcfb5165169eb55898e7e4cf34d19a"),
        (63, "1b30c0670c15e7da3c2ba7bce77ebe99"),
        (64, "a2eaf6295c32adc403865fd96a2f182b"),
        (65, "eba2cce0ca8df47e62414a736b3105a2"),
    ];
    for (length, digest) in boundaries {
        assert_eq!(md5_hex(&alphabet[..length]), digest, "{length} bytes");
    }
}

const TRANSFORMS: &str = "\
geometry_msgs/TransformStamped[] transforms
================================================================================
MSG: geometry_msgs/TransformStamped
Header header
string child_frame_id
Transform transform
================================================================================
MSG: std_msgs/Header
uint32 seq
time stamp
string frame_id
================================================================================
MSG: geometry_msgs/Transform
Vector3 translation
Quaternion rotation
================================================================================
MSG: geometry_msgs/Vector3
float64 x
float64 y
float64 z
================================================================================
MSG: geometry_msgs/Quaternion
float64 x
float64 y
float64 z
float64 w
";

/// The expected values are ROS 1's; those of string constants come from `rosbags` 0.11.9
/// (`Typestore.generate_msgdef`), which matches genmsg.
#[test]
fn a_definition_text_has_the_ros_identity() {
    const TF: &str = "94810edda583a504dfda3829e70d7eec";
    const HEADER: &str = "2176decaecbce78abc3b96ef049fabed";
    let full_name = TRANSFORMS.replace("\nHeader header", "\nstd_msgs/Header header");
    let cases = [
        ("tf2_msgs/TFMessage", TRANSFORMS, TF),
        ("tf2_msgs/TFMessage", &full_name, TF),
        ("std_msgs/Empty", "", "d41d8cd98f00b204e9800998ecf8427e"),
        (
            "std_msgs/Header",
            "# a header\nuint32 seq  # an id\n\ntime stamp\n   \nstring frame_id # frame\n",
            HEADER,
        ),
        ("std_msgs/Header", "uint32 seq\r\ntime stamp\r\nstring frame_id\r\n", HEADER),
        ("a/Case", "string FOO=bar # not a comment\nint32 x", "091deebdeb5a6a484cd71e15082f7a87"),
        ("a/Case", "string FOO=  padded  \nint32 x", "2f18eb9c821239e1a3c08fa74d5d2f03"),
        ("a/Case", "int32 BAR=5 # comment\nint32 x", "5840be4337b302b0e27f924df0b6951f"),
        ("a/Case", "int32 x\nint32 BAR=5", "5840be4337b302b0e27f924df0b6951f"),
    ];
    for (type_name, text, md5) in cases {
        assert_eq!(md5_from_definition(type_name, text).as_deref(), Some(md5), "{text}");
    }
}

#[test]
fn a_text_that_does_not_describe_its_type_has_no_identity() {
    let refused = [
        ("geometry_msgs/PoseStamped", "geometry_msgs/Point position"),
        ("pkg/A", "A itself"),
        ("pkg/Bad", "int32[ data"),
        ("no_package", "int32 data"),
    ];
    for (type_name, text) in refused {
        assert_eq!(md5_from_definition(type_name, text), None, "{text}");
    }
}
