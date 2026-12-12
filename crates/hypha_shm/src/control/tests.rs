use std::os::unix::fs::FileExt as _;
use std::path::PathBuf;

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, QosRequest, qos};

use super::{BACKEND_CORRUPTED, Control, WORD, control, stream_directory, write_segment};
use crate::registry::{Access, Registry};
use crate::test_log::{install, logged};

fn domain(label: &str) -> PathBuf {
    let directory =
        std::env::temp_dir().join(format!("hypha_shm_control_{label}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(directory.join("streams")).expect("create");
    directory
}

fn stream(topic: &str) -> Stream {
    Stream { topic: topic.to_owned(), schema_hash: 7 }
}

/// A control segment of `stream` that is valid, in its stream directory.
fn written(directory: &std::path::Path, stream: &Stream, creator: &str) -> PathBuf {
    let policy = qos::creation_policy(&stream.topic, &QosRequest::Undeclared);
    let stream_dir = stream_directory(directory, &stream.service_name());
    write_segment(&stream_dir, &stream.service_name(), stream, &policy, creator)
        .expect("write the segment");
    stream_dir
}

/// A damage to a control segment: its name, how it is made, and the line it earns.
type Damage<'a> = (&'a str, &'a dyn Fn(&std::path::Path), &'a str);

fn patch_word(ctl: &std::path::Path, index: usize, value: u64) {
    let file = std::fs::OpenOptions::new().write(true).open(ctl).expect("open");
    let at = index.checked_mul(WORD).and_then(|at| u64::try_from(at).ok()).expect("offset");
    file.write_all_at(&value.to_le_bytes(), at).expect("patch");
}

/// Replace the text of the segment (name, stamp, creator, one a line) by `text`.
fn patch_text(ctl: &std::path::Path, text: &[u8]) {
    let file = std::fs::OpenOptions::new().write(true).open(ctl).expect("open");
    let at = u64::try_from(control::HEADER_WORDS * WORD).expect("offset");
    file.write_all_at(text, at).expect("patch");
    patch_word(ctl, control::TEXT_LEN, u64::try_from(text.len()).expect("length"));
}

/// A control segment this build did not write is refused with the backend code 22 and
/// a line that names the file and what is wrong with it.
#[test]
fn a_control_segment_that_is_not_of_this_build_is_refused_and_named() {
    install();
    let stamp = qos::stamp_text(&qos::creation_policy("/odom", &QosRequest::Undeclared));
    let text_bytes = control::TEXT_WORDS * WORD;
    let cases: [Damage<'_>; 12] = [
        ("magic", &|ctl| patch_word(ctl, control::MAGIC, 0), "has no control magic"),
        (
            "empty",
            &|ctl| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(ctl)
                    .expect("open")
                    .set_len(0)
                    .expect("truncate to 0");
            },
            "is too short",
        ),
        (
            "short",
            &|ctl| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(ctl)
                    .expect("open")
                    .set_len(8)
                    .expect("truncate");
            },
            "is too short",
        ),
        (
            "tables",
            &|ctl| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(ctl)
                    .expect("open")
                    .set_len(
                        u64::try_from((control::HEADER_WORDS + control::TEXT_WORDS) * WORD)
                            .expect("length"),
                    )
                    .expect("truncate");
            },
            "is shorter than its tables",
        ),
        ("depth", &|ctl| patch_word(ctl, control::MAX_DEPTH, 0), "is shorter than its tables"),
        (
            "stamped depth",
            &|ctl| patch_word(ctl, control::MAX_DEPTH, 1 << 30),
            "has a header that disagrees with its stamp",
        ),
        (
            "stamped subscribers",
            &|ctl| patch_word(ctl, control::SUBSCRIBERS, 1),
            "has a header that disagrees with its stamp",
        ),
        (
            "stamped publishers",
            &|ctl| patch_word(ctl, control::MAX_PUBLISHERS, 1),
            "has a header that disagrees with its stamp",
        ),
        (
            "text_len",
            &|ctl| {
                patch_word(ctl, control::TEXT_LEN, u64::try_from(text_bytes + 1).expect("n"));
            },
            "has no readable text",
        ),
        ("utf8", &|ctl| patch_text(ctl, &[0xff, 0xfe, b'\n']), "has no readable text"),
        ("stamp", &|ctl| patch_text(ctl, b"/odom@7\nonly two lines"), "has no stamp"),
        (
            "policy",
            &|ctl| patch_text(ctl, b"/odom@7\nnot a stamp\ncreator"),
            "names no policy of this build",
        ),
    ];
    for (label, corrupt, what) in cases {
        let directory = domain(&format!("corrupt_{label}"));
        let stream = stream("/odom");
        let stream_dir = written(&directory, &stream, "t");
        let ctl = stream_dir.join("ctl");
        corrupt(&ctl);
        let opened = Control::open(&stream_dir);
        assert_eq!(opened.err(), Some(PortError::Backend(BACKEND_CORRUPTED)), "{label}");
        let line = format!("{}: {what}", ctl.display());
        assert!(logged(log::Level::Error, &line), "{label}: no line holds '{line}'");
        std::fs::remove_dir_all(directory).expect("remove");
    }
    assert!(stamp.len() < text_bytes, "the stamp fits the text area");
}

/// A segment that holds another stream's name is refused, not read as this stream.
#[test]
fn a_segment_of_another_stream_is_refused() {
    install();
    let directory = domain("foreign");
    let other = stream("/other");
    let policy = qos::creation_policy(&other.topic, &QosRequest::Undeclared);
    let wanted = stream("/odom");
    let stream_dir = stream_directory(&directory, &wanted.service_name());
    write_segment(&stream_dir, &other.service_name(), &other, &policy, "t").expect("write");
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    let refused = Control::open_or_create(&registry, &wanted, &QosRequest::Undeclared, false, "t");
    assert_eq!(refused.err(), Some(PortError::Backend(BACKEND_CORRUPTED)));
    let line =
        format!("holds the stream '{}', not '{}'", other.service_name(), wanted.service_name());
    assert!(logged(log::Level::Error, &line));
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A control segment that cannot be opened for another reason than being absent is a
/// backend failure of the registry (code 0), not an absent stream.
#[test]
fn a_control_segment_that_cannot_be_opened_is_a_backend_failure() {
    install();
    let directory = domain("unopenable");
    let stream_dir = stream_directory(&directory, &stream("/odom").service_name());
    std::fs::create_dir_all(stream_dir.join("ctl")).expect("a directory in place of ctl");
    assert_eq!(Control::open(&stream_dir).err(), Some(PortError::Backend(0)));
    let line = format!("cannot open a control segment: {}", "Is a directory");
    assert!(logged(log::Level::Error, &line));
    assert!(Control::open(&directory.join("none")).expect("absent").is_none());
    std::fs::remove_dir_all(directory).expect("remove");
}

/// The text of a stamp is bounded by its 1 KiB area: a creator name that does not fit
/// refuses the stream, and no segment is written.
#[test]
fn a_stamp_that_does_not_fit_its_text_area_writes_no_segment() {
    let directory = domain("long_text");
    let stream = stream("/odom");
    let policy = qos::creation_policy(&stream.topic, &QosRequest::Undeclared);
    let stream_dir = stream_directory(&directory, &stream.service_name());
    let creator = "n".repeat(control::TEXT_WORDS * WORD);
    let refused = write_segment(&stream_dir, &stream.service_name(), &stream, &policy, &creator);
    assert_eq!(refused, Err(PortError::Backend(0)));
    assert!(!stream_dir.join("ctl").exists());
    std::fs::remove_dir_all(directory).expect("remove");
}

/// An index past the table removes nothing and changes no epoch.
#[test]
fn removing_a_subscriber_past_the_table_changes_nothing() {
    let directory = domain("remove_past");
    let stream = stream("/odom");
    written(&directory, &stream, "t");
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    let control = Control::open_or_create(&registry, &stream, &QosRequest::Undeclared, false, "t")
        .expect("control");
    let (index, _) = control
        .add_subscriber(&registry, 1, 2, 1, qos::SubscriberSlots::Unsplit, "/odom")
        .expect("subscriber");
    let epoch = control.subscriber_epoch();
    control.remove_subscriber(&registry, control.subscriber_slots());
    assert_eq!(control.subscriber_epoch(), epoch);
    assert!(control.subscriber(index).is_some());
    control.remove_subscriber(&registry, index);
    assert_eq!(control.subscriber_epoch(), epoch + 1);
    assert!(!control.has_ports());
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A stale longer `ctl.new` left by a crash is replaced, not truncated-false overwritten
/// (#772), and a dead node's sole stream does not block a live node with a new policy (#773).
#[test]
fn stale_ctl_new_is_not_bloated_and_dead_stream_yields_to_new_policy() {
    let directory = domain("dead_qos_and_ctl_new");
    std::fs::create_dir_all(directory.join("nodes")).expect("nodes");
    std::fs::write(directory.join("nodes/90.node"), "old\n4242\nexe\n").expect("dead");
    let s = stream("/sensor");
    let sdir = stream_directory(&directory, &s.service_name());
    std::fs::create_dir_all(&sdir).expect("sdir");
    std::fs::write(sdir.join("ctl.new"), vec![0xFF_u8; 65_536]).expect("stale ctl.new");

    let pol_a = hypha_core::port::QosPolicy::new("pol_a", 1, 2, 4);
    let pol_b = hypha_core::port::QosPolicy::new("pol_b", 1, 2, 16);
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    let ctl = Control::open_or_create(&registry, &s, &QosRequest::Declared(pol_a), true, "old")
        .expect("create");
    assert!(std::fs::metadata(sdir.join("ctl")).expect("meta").len() < 65_536);
    ctl.place_publisher(&registry, 90, 10, 10, false).expect("dead pub");
    drop(ctl);

    let replaced =
        Control::open_or_create(&registry, &s, &QosRequest::Declared(pol_b.clone()), true, "n")
            .expect("dead stream replaced by new policy");
    assert_eq!(replaced.policy(), &pol_b);
    drop(registry);
    std::fs::remove_dir_all(directory).expect("remove");
}
