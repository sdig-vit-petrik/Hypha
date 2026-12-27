//! The standard services of ROS 1 (`msg/<package>/*.srv`), as Rust types: the message
//! identity of each half, and a request and a response of one through the codec. A half is a
//! plain message: an application sends it on a topic. `hypha_msgdef` pins the MD5 of each
//! service.

use hypha_core::message::{DecodeOwned, EncodeInto, MessageIdentity};
use hypha_msgs::nav_msgs::{GetMapRequest, GetMapResponse, MapMetaData, OccupancyGrid};
use hypha_msgs::sensor_msgs::{CameraInfo, SetCameraInfoRequest};
use hypha_msgs::std_msgs::Header;

#[test]
fn a_get_map_answer_and_a_set_camera_info_request_round_trip() {
    let request = GetMapRequest {};
    assert_eq!(request.encoded_len(), 0);

    let response = GetMapResponse {
        map: OccupancyGrid {
            header: Header { frame_id: "map".into(), ..Header::default() },
            info: MapMetaData { width: 2, height: 2, resolution: 0.05, ..MapMetaData::default() },
            data: vec![0, 100, -1, 0],
        },
    };
    let mut buffer = vec![0u8; response.encoded_len()];
    response.encode_into(&mut buffer).expect("the answer encodes");
    assert_eq!(GetMapResponse::decode_from(&buffer).expect("the answer decodes"), response);

    let camera =
        SetCameraInfoRequest { camera_info: CameraInfo { width: 640, ..CameraInfo::default() } };
    let mut buffer = vec![0u8; camera.encoded_len()];
    camera.encode_into(&mut buffer).expect("the request encodes");
    assert_eq!(SetCameraInfoRequest::decode_from(&buffer).expect("it decodes"), camera);
}

#[test]
fn each_half_of_a_service_is_a_message_with_the_md5_of_ros() {
    use hypha_msgs::std_srvs::{SetBoolRequest, SetBoolResponse, TriggerRequest};

    // ROS 1 hashes a half as a message of its own text: `bool data` is std_msgs/Bool's,
    // a half of no fields the MD5 of the empty text.
    let halves = [
        (SetBoolRequest::TYPE_NAME, SetBoolRequest::SCHEMA_HASH, "std_srvs/SetBoolRequest"),
        (SetBoolResponse::TYPE_NAME, SetBoolResponse::SCHEMA_HASH, "std_srvs/SetBoolResponse"),
        (TriggerRequest::TYPE_NAME, TriggerRequest::SCHEMA_HASH, "std_srvs/TriggerRequest"),
    ];
    let md5s = [
        <hypha_msgs::std_msgs::Bool as MessageIdentity>::SCHEMA_HASH,
        "937c9679a518e3a18d831e57125ea522",
        "d41d8cd98f00b204e9800998ecf8427e",
    ];
    for ((name, md5, expected_name), expected_md5) in halves.into_iter().zip(md5s) {
        assert_eq!(name, expected_name);
        assert_eq!(md5, expected_md5, "{name}");
    }
    assert_eq!(<SetBoolRequest as MessageIdentity>::TYPE_NAME, "std_srvs/SetBoolRequest");
}
