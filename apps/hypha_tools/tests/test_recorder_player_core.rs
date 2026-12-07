//! Tests for pure MCAP recording and replay core functionality across all compression modes.

#![expect(clippy::unwrap_used, reason = "a failing test stops with its message")]
#![expect(clippy::indexing_slicing, reason = "a failing test stops with its message")]

use hypha_sdk::QosPolicy;
use hypha_tools::player::Player;
use hypha_tools::recorder::{
    McapCompression, RUNTIME_DEFINITION_METADATA_KEY, RecordSample, Recorder,
};
use hypha_tools::utc_time::UtcRange;
use std::fs;
use std::path::PathBuf;

fn temp_mcap_path(name: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!("test_mcap_{name}_{}.{ext}", std::process::id()))
}

#[test]
fn roundtrips_channels_schemas_md5_and_bytes() {
    let path = temp_mcap_path("roundtrip", "mcap");
    let odom_def = "float64 data\n".to_string();
    let odom_md5 = "fdb28210bfa9d7c91146260178d9a584".to_string();
    let odom_bytes_a = vec![0, 0, 0, 0, 0, 0, 0x45, 0x40];
    let odom_bytes_b = vec![0, 0, 0, 0, 0, 0, 0x40, 0x40];

    let gripper_def = "uint8 STATE_LEFT=0\nuint8 STATE_RIGHT=1\nuint8 state\n".to_string();
    let gripper_md5 = "d9d213e8c146065ec958333c617eb1a6".to_string();
    let gripper_bytes = vec![1u8];

    {
        let mut rec = Recorder::new(&path);
        assert!(rec.is_open(), "error: {}", rec.open_error());

        let sample_a = RecordSample {
            topic: "/odom_speed",
            data_type: "std_msgs/Float64",
            md5: &odom_md5,
            definition: &odom_def,
            bytes: &odom_bytes_a,
            log_time_nanos: 1_000_000,
            publish_time_nanos: 1_000_000,
            policy: None,
        };
        assert!(rec.record(&sample_a));

        let sample_b = RecordSample {
            topic: "/odom_speed",
            data_type: "std_msgs/Float64",
            md5: &odom_md5,
            definition: &odom_def,
            bytes: &odom_bytes_b,
            log_time_nanos: 1_500_000,
            publish_time_nanos: 1_500_000,
            policy: None,
        };
        assert!(rec.record(&sample_b));

        let sample_sw = RecordSample {
            topic: "/gripper_report",
            data_type: "custom_msgs/GripperReport",
            md5: &gripper_md5,
            definition: &gripper_def,
            bytes: &gripper_bytes,
            log_time_nanos: 1_200_000,
            publish_time_nanos: 1_200_000,
            policy: None,
        };
        assert!(rec.record(&sample_sw));

        let counts = rec.counters();
        assert_eq!(counts.len(), 2);
        assert_eq!((counts[0].topic.as_str(), counts[0].messages), ("/odom_speed", 2));
        assert_eq!((counts[1].topic.as_str(), counts[1].messages), ("/gripper_report", 1));
        assert_eq!(counts[0].label, "std_msgs/Float64 (fdb28210)");

        assert_eq!(rec.finish(), Ok(()));
    }

    {
        let player = Player::new(&path);
        assert!(player.is_open(), "error: {}", player.open_error());
        assert_eq!(player.channels().len(), 2);

        let mut items = Vec::new();
        let delivered = player
            .for_each_item(&[], UtcRange::default(), |item| {
                items.push((item.stream.topic.clone(), item.bytes.to_vec(), item.delay_nanos));
                true
            })
            .unwrap();

        assert_eq!(delivered, 3);
        assert_eq!(items.len(), 3);

        // Delivered in log_time order: 1_000_000, 1_200_000, 1_500_000
        assert_eq!(items[0].0, "/odom_speed");
        assert_eq!(items[0].1, odom_bytes_a);
        assert_eq!(items[0].2, 0);

        assert_eq!(items[1].0, "/gripper_report");
        assert_eq!(items[1].1, gripper_bytes);
        assert_eq!(items[1].2, 200_000);

        assert_eq!(items[2].0, "/odom_speed");
        assert_eq!(items[2].1, odom_bytes_b);
        assert_eq!(items[2].2, 300_000);
    }

    let _ = fs::remove_file(path);
}

#[test]
fn roundtrips_zstd_and_uncompressed() {
    let test_compressions =
        [(McapCompression::Zstd, "zstd.mcap"), (McapCompression::None, "none.mcap")];

    for (comp, ext) in test_compressions {
        let path = temp_mcap_path("comp_test", ext);
        {
            let mut rec = Recorder::with_compression(&path, comp);
            assert!(rec.is_open(), "failed open {comp:?}: {}", rec.open_error());

            let sample = RecordSample {
                topic: "/imu/data",
                data_type: "sensor_msgs/Imu",
                md5: "1234567890abcdef1234567890abcdef",
                definition: "Header header\n",
                bytes: &[1, 2, 3, 4, 5],
                log_time_nanos: 500_000,
                publish_time_nanos: 500_000,
                policy: None,
            };
            assert!(rec.record(&sample));
            assert_eq!(rec.finish(), Ok(()));
        }

        {
            let player = Player::new(&path);
            assert!(player.is_open(), "failed player open {comp:?}: {}", player.open_error());
            let mut count = 0;
            player
                .for_each_item(&[], UtcRange::default(), |item| {
                    assert_eq!(item.stream.topic, "/imu/data");
                    assert_eq!(item.bytes, &[1, 2, 3, 4, 5]);
                    count += 1;
                    true
                })
                .unwrap();
            assert_eq!(count, 1, "expected 1 item for {comp:?}");
        }

        let _ = fs::remove_file(path);
    }
}

#[test]
fn topics_filter_excludes_unlisted_channels() {
    let path = temp_mcap_path("filter", "mcap");
    {
        let mut rec = Recorder::new(&path);
        assert!(rec.is_open());

        let kept = RecordSample {
            topic: "/kept",
            data_type: "std_msgs/Bool",
            md5: "8b94c1b53db61fb6aed406028ad6332a",
            definition: "bool data\n",
            bytes: &[1],
            log_time_nanos: 10_000,
            publish_time_nanos: 10_000,
            policy: None,
        };
        assert!(rec.record(&kept));

        let dropped = RecordSample {
            topic: "/dropped",
            data_type: "std_msgs/Bool",
            md5: "8b94c1b53db61fb6aed406028ad6332a",
            definition: "bool data\n",
            bytes: &[0],
            log_time_nanos: 10_100,
            publish_time_nanos: 10_100,
            policy: None,
        };
        assert!(rec.record(&dropped));

        let kept_again = RecordSample {
            topic: "/kept",
            data_type: "std_msgs/Bool",
            md5: "8b94c1b53db61fb6aed406028ad6332a",
            definition: "bool data\n",
            bytes: &[1],
            log_time_nanos: 10_900,
            publish_time_nanos: 10_900,
            policy: None,
        };
        assert!(rec.record(&kept_again));
        assert_eq!(rec.finish(), Ok(()));
    }

    {
        let player = Player::new(&path);
        assert!(player.is_open());

        let mut items = Vec::new();
        let delivered = player
            .for_each_item(&["/kept".to_string()], UtcRange::default(), |item| {
                items.push((item.stream.topic.clone(), item.bytes.to_vec(), item.delay_nanos));
                true
            })
            .unwrap();

        assert_eq!(delivered, 2);
        assert_eq!(items[0].0, "/kept");
        assert_eq!(items[0].2, 0);
        assert_eq!(items[1].0, "/kept");
        assert_eq!(items[1].2, 900);
    }

    let _ = fs::remove_file(path);
}

/// The player lists the channels in the order the recording made them, whatever the
/// hash seed of the process: the summary holds them in a hash map.
#[test]
fn channels_are_listed_in_recording_order() {
    let path = temp_mcap_path("channel_order", "mcap");
    let definition = "float64 data\n".to_string();
    let md5 = "fdb28210bfa9d7c91146260178d9a584".to_string();
    let topics: Vec<String> = (0..12).map(|index| format!("/topic_{index:02}")).collect();
    {
        let mut rec = Recorder::new(&path);
        assert!(rec.is_open(), "error: {}", rec.open_error());
        for (index, topic) in topics.iter().enumerate() {
            let time = 1_000_000 * (index as u64 + 1);
            assert!(rec.record(&RecordSample {
                topic,
                data_type: "std_msgs/Float64",
                md5: &md5,
                definition: &definition,
                bytes: &[0; 8],
                log_time_nanos: time,
                publish_time_nanos: time,
                policy: None,
            }));
        }
        assert_eq!(rec.finish(), Ok(()));
    }

    let player = Player::new(&path);
    assert!(player.is_open(), "error: {}", player.open_error());
    let listed: Vec<&str> =
        player.channels().iter().map(|channel| channel.topic.as_str()).collect();
    assert_eq!(listed, topics);

    let _ = fs::remove_file(path);
}

#[test]
fn a_stream_policy_is_recorded_on_its_channel_and_read_back() {
    let path = temp_mcap_path("policy", "mcap");
    let definition = "float64 data\n";
    let md5 = "fdb28210bfa9d7c91146260178d9a584";
    let policy = QosPolicy::new("twist", 2, 4, 100);
    {
        let mut rec = Recorder::new(&path);
        assert!(rec.is_open(), "error: {}", rec.open_error());
        let sample = RecordSample {
            topic: "/twist",
            data_type: "std_msgs/Float64",
            md5,
            definition,
            bytes: &[0; 8],
            log_time_nanos: 1,
            publish_time_nanos: 1,
            policy: Some(&policy),
        };
        assert!(rec.record(&sample));
        assert_eq!(rec.finish(), Ok(()));
    }
    let player = Player::new(&path);
    assert!(player.is_open(), "error: {}", player.open_error());
    assert_eq!(player.channels()[0].policy, Some(policy));
    let _ = fs::remove_file(&path);
}

#[test]
#[expect(clippy::expect_used, reason = "a failed setup is a test failure")]
fn padding_is_side_metadata_and_is_restored_for_playback() {
    let path = temp_mcap_path("padding_metadata", "mcap");
    let data_type = "pad_msgs/Padded";
    let runtime_definition = "uint8 first\n##@Padding uint16 reserve\nuint32 second";
    let canonical_definition = "uint8 first\nuint32 second";
    let md5 = hypha_sdk::md5::md5_from_definition(data_type, canonical_definition)
        .expect("canonical definition has an MD5");

    {
        let mut recorder = Recorder::new(&path);
        assert!(recorder.is_open(), "error: {}", recorder.open_error());
        assert!(recorder.record(&RecordSample {
            topic: "/padded",
            data_type,
            md5: &md5,
            definition: runtime_definition,
            bytes: &[0x12, 0x78, 0x56, 0x34, 0x12],
            log_time_nanos: 1,
            publish_time_nanos: 1,
            policy: None,
        }));
        assert_eq!(recorder.finish(), Ok(()));
    }

    let bytes = fs::read(&path).expect("reads MCAP");
    let summary =
        mcap::Summary::read(&bytes).expect("reads MCAP summary").expect("recording has a summary");
    let channel = summary.channels.values().next().expect("one recorded channel");
    let schema = channel.schema.as_ref().expect("channel has a schema");
    assert_eq!(String::from_utf8_lossy(&schema.data), canonical_definition);
    assert_eq!(
        channel.metadata.get(RUNTIME_DEFINITION_METADATA_KEY).map(String::as_str),
        Some(runtime_definition)
    );

    let player = Player::new(&path);
    assert!(player.is_open(), "error: {}", player.open_error());
    assert_eq!(player.channels()[0].definition, runtime_definition);

    let _ = fs::remove_file(path);
}

#[test]
#[expect(clippy::expect_used, reason = "a failed setup is a test failure")]
fn crc_is_side_metadata_and_is_restored_for_playback() {
    let path = temp_mcap_path("crc_metadata", "mcap");
    let data_type = "checksum_msgs/Checksummed";
    let runtime_definition = "uint8 first\n##@CRC fcs32\nuint32 checksum\nuint8 trailing";
    let canonical_definition = "uint8 first\nuint32 checksum\nuint8 trailing";
    let md5 = hypha_sdk::md5::md5_from_definition(data_type, canonical_definition)
        .expect("canonical definition has an MD5");

    {
        let mut recorder = Recorder::new(&path);
        assert!(recorder.is_open(), "error: {}", recorder.open_error());
        assert!(recorder.record(&RecordSample {
            topic: "/checksummed",
            data_type,
            md5: &md5,
            definition: runtime_definition,
            bytes: &[0x42, 0, 0, 0, 0, 0x7E],
            log_time_nanos: 1,
            publish_time_nanos: 1,
            policy: None,
        }));
        assert_eq!(recorder.finish(), Ok(()));
    }

    let bytes = fs::read(&path).expect("reads MCAP");
    let summary =
        mcap::Summary::read(&bytes).expect("reads MCAP summary").expect("recording has a summary");
    let channel = summary.channels.values().next().expect("one recorded channel");
    let schema = channel.schema.as_ref().expect("channel has a schema");
    assert_eq!(String::from_utf8_lossy(&schema.data), canonical_definition);
    assert_eq!(
        channel.metadata.get(RUNTIME_DEFINITION_METADATA_KEY).map(String::as_str),
        Some(runtime_definition)
    );

    let player = Player::new(&path);
    assert!(player.is_open(), "error: {}", player.open_error());
    assert_eq!(player.channels()[0].definition, runtime_definition);

    let _ = fs::remove_file(path);
}

#[test]
fn malformed_padding_definition_is_refused_with_its_reason() {
    let path = temp_mcap_path("bad_padding_metadata", "mcap");
    let mut recorder = Recorder::new(&path);
    assert!(recorder.is_open(), "error: {}", recorder.open_error());
    assert!(!recorder.record(&RecordSample {
        topic: "/padded",
        data_type: "pad_msgs/Padded",
        md5: "0123456789abcdef0123456789abcdef",
        definition: "##@Padding uint8\nuint32 value",
        bytes: &[0; 4],
        log_time_nanos: 1,
        publish_time_nanos: 1,
        policy: None,
    }));
    assert!(
        recorder.last_record_error().is_some_and(|error| error.contains("line 1")),
        "invalid schema reason should be available"
    );
    assert_eq!(recorder.finish(), Ok(()));
    let _ = fs::remove_file(path);
}

/// Replay reads each chunk into the one buffer it keeps, whatever the compression: the
/// payload of the first message of each chunk after the first starts at the same address, so a chunk
/// costs no new buffer and a message costs no copy.
#[test]
fn replay_reads_every_chunk_into_one_reused_buffer() {
    const MESSAGES: usize = 48;
    const PAYLOAD_BYTES: usize = 64 * 1024;
    let definition = "uint8[] data\n";
    let md5 = "fdb28210bfa9d7c91146260178d9a584";
    for (name, compression) in [
        ("none", McapCompression::None),
        ("lz4", McapCompression::Lz4),
        ("zstd", McapCompression::Zstd),
    ] {
        let path = temp_mcap_path(&format!("reuse_{name}"), "mcap");
        {
            let mut rec = Recorder::with_compression(&path, compression);
            assert!(rec.is_open(), "{name}: {}", rec.open_error());
            let mut payload = vec![0u8; PAYLOAD_BYTES];
            for index in 0..MESSAGES {
                payload[0] = u8::try_from(index).unwrap();
                let time = 1_000_000 * (index as u64 + 1);
                assert!(rec.record(&RecordSample {
                    topic: "/lidar",
                    data_type: "std_msgs/UInt8MultiArray",
                    md5,
                    definition,
                    bytes: &payload,
                    log_time_nanos: time,
                    publish_time_nanos: time,
                    policy: None,
                }));
            }
            assert_eq!(rec.finish(), Ok(()));
        }

        let player = Player::new(&path);
        assert!(player.is_open(), "{name}: {}", player.open_error());
        let mut chunk_starts: Vec<usize> = Vec::new();
        let mut previous = usize::MAX;
        let delivered = player
            .for_each_item(&[], UtcRange::default(), |item| {
                assert_eq!(item.bytes.len(), PAYLOAD_BYTES);
                let address = item.bytes.as_ptr() as usize;
                // Within a chunk the payloads rise through the buffer; a drop starts a chunk.
                if address <= previous {
                    chunk_starts.push(address);
                }
                previous = address;
                true
            })
            .unwrap();
        assert_eq!(delivered, MESSAGES, "{name}");
        assert!(chunk_starts.len() >= 3, "{name}: the bag must span several chunks");
        // The first chunk also holds the schema and channel records, so its payloads start
        // later in the buffer; the chunks after it start at one address.
        assert!(
            chunk_starts[1..].windows(2).all(|pair| pair[0] == pair[1]),
            "{name}: chunks were read into different buffers: {chunk_starts:x?}"
        );
        let _ = fs::remove_file(path);
    }
}
