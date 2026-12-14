//! Damage to the transport's shared memory from another process (#887,
//! `docs/failure-analysis.md` O-5). A peer with write access to the domain's files can rewrite a
//! slot chunk, a region and the control segment of a stream. The peer here is this test binary
//! again, running [`rogue_child`]: it writes the files of a stream with plain file writes, as a
//! stray write of another process would, and ends. The test process holds the publisher and the
//! subscriber and checks what they do after it.
//!
//! - Frames: a payload byte, a header byte and the magic of queued frames are changed; the frame
//!   checks refuse each one and count it by its kind (FM-10, FM-11) and the others arrive.
//! - Control part: the rows of [`super::corruption`] that write a file, written by the peer; the
//!   expectations are the same as in-process.
//!
//! A write into a received message from the subscriber's own process needs `unsafe`, which the
//! crate forbids: it is `crates/hypha_ffi/tests/payload_write_isolation.rs`.

use std::os::unix::fs::FileExt as _;
use std::path::{Path, PathBuf};

use hypha_core::frame_validation::FrameValidator;
use hypha_testkit::unique_name;
use hypha_wire::frame::FrameHeader;

use super::corruption::{EMPTIED, Expect, INTACT, NO_CHUNK, Row, run_rows};
use super::kill::{Peer, read_line, say};
use super::{SCHEMA_HASH, send, spec};
use crate::layout::{RING_WORDS, WORD, chunk, entry};
use crate::ring::RING_HEADER_WORDS;
use crate::{Publisher, Subscriber, Transport};

/// The word at `index` of `file`.
fn word_at(file: &std::fs::File, index: usize) -> u64 {
    let mut bytes = [0_u8; WORD];
    file.read_exact_at(&mut bytes, offset(index)).expect("a word");
    u64::from_le_bytes(bytes)
}

/// Write `value` as word `index` of `file`.
fn put_word(file: &std::fs::File, index: usize, value: u64) {
    file.write_all_at(&value.to_le_bytes(), offset(index)).expect("a word");
}

fn offset(index: usize) -> u64 {
    u64::try_from(index.saturating_mul(WORD)).expect("an offset")
}

/// The byte of slot `slot` of slots of `size` bytes in a slot chunk.
fn offset_in(slot: usize, size: usize) -> u64 {
    let bytes = slot.saturating_mul(size).saturating_add(chunk::HEADER_BYTES);
    u64::try_from(bytes).expect("an offset")
}

fn writable(path: &Path) -> std::fs::File {
    std::fs::OpenOptions::new().read(true).write(true).open(path).expect("a file of the stream")
}

/// Flip a byte of the one queued frame `sequence` of `port`: `xor` it with 0xFF.
fn damage_frame(stream: &Path, port: u64, sequence: u64, kind: &str) {
    // Frame bytes: 0 the magic; 16 the first byte of the publisher id; 56 the first payload byte.
    let at = match kind {
        "magic" => 0,
        "header" => 16,
        "payload" => FrameHeader::ENCODED_LEN,
        other => panic!("the child knows no damage '{other}'"),
    };
    let mut found = 0_u32;
    for entry in std::fs::read_dir(stream).expect("the stream directory").flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&format!("p{port}.s")) {
            continue;
        }
        let file = writable(&entry.path());
        let (slots, size) = (
            usize::try_from(word_at(&file, chunk::SLOTS)),
            usize::try_from(word_at(&file, chunk::SLOT_SIZE)),
        );
        let (Ok(slots), Ok(size)) = (slots, size) else { continue };
        for slot in 0..slots {
            let start = offset_in(slot, size);
            let mut header = [0_u8; FrameHeader::ENCODED_LEN];
            file.read_exact_at(&mut header, start).expect("a frame header");
            if FrameHeader::read_from(&header).metadata.sequence != sequence {
                continue;
            }
            let place = start.saturating_add(u64::try_from(at).expect("an offset"));
            let mut byte = [0_u8; 1];
            file.read_exact_at(&mut byte, place).expect("a byte");
            file.write_all_at(&[byte[0] ^ 0xFF], place).expect("the damaged byte");
            found = found.saturating_add(1);
        }
    }
    assert_eq!(found, 1, "frame {sequence} is in one slot");
}

/// The child: the first line is `<stream directory> <port> <slot> <generation> <serial>`, then
/// the damages, each after a `;`. It says `done` after the last.
///
/// - `frame <sequence> magic|header|payload`: flip a byte of that queued frame.
/// - `region <word> add|xor|set <n>`: change a word of the subscriber's region.
/// - `region-entries <n>`: set every entry of the region's ring to `n`.
/// - `chunk <word> set <n>`: set a word of the header of the port's base slot chunk.
/// - `control <word> set <n>`: set a word of the header of the stream's control segment.
#[test]
#[ignore = "the child of the cross-process damage tests: it reads its script from stdin"]
fn rogue_child() {
    let Some(script) = read_line() else { return };
    let mut parts = script.split(';');
    let context: Vec<&str> = parts.next().expect("a script").split_whitespace().collect();
    let &[stream, port, slot, generation, serial] = context.as_slice() else {
        assert!(context.is_empty(), "the child knows no script '{script}'");
        return;
    };
    let stream = PathBuf::from(stream);
    let number = |text: &str| text.parse::<u64>().expect("a number");
    let (port, slot) = (number(port), usize::try_from(number(slot)).expect("a slot"));
    let region = writable(&crate::chunk::region_path(&stream, port, slot, number(generation)));
    for command in parts {
        let words: Vec<&str> = command.split_whitespace().collect();
        match words.as_slice() {
            ["frame", sequence, kind] => damage_frame(&stream, port, number(sequence), kind),
            ["region", index, how, value] => {
                let index = usize::try_from(number(index)).expect("a word");
                let value = number(value);
                let old = word_at(&region, index);
                let new = match *how {
                    "add" => old.wrapping_add(value),
                    "xor" => old ^ value,
                    _ => value,
                };
                put_word(&region, index, new);
            }
            ["region-entries", value] => {
                for index in RING_HEADER_WORDS..RING_WORDS {
                    put_word(&region, index, number(value));
                }
            }
            ["chunk", index, "set", value] => {
                let path = crate::chunk::slot_chunk_path(&stream, port, number(serial));
                put_word(
                    &writable(&path),
                    usize::try_from(number(index)).expect("a word"),
                    number(value),
                );
            }
            ["control", index, "set", value] => {
                let file = writable(&stream.join("ctl"));
                put_word(&file, usize::try_from(number(index)).expect("a word"), number(value));
            }
            other => panic!("the child knows no damage {other:?}"),
        }
    }
    say("done");
}

/// Run the damages `script` (see [`rogue_child`]) in another process against the stream of
/// `publisher` and `subscriber`, and wait until it has written them and ended.
fn damage_from_another_process(publisher: &Publisher, subscriber: &Subscriber, script: &str) {
    let (slot, generation) = subscriber
        .with_entry(|table, index| (index, table.subscriber(index).expect("its entry").generation))
        .expect("an entry");
    let stream = publisher.shared().control.directory().to_path_buf();
    let serial = publisher.chunks()[0].serial;
    let context =
        format!("{} {} {slot} {generation} {serial}", stream.display(), publisher.port_id());
    let mut peer = Peer::start_test(
        "fault_tests::corruption_process::rogue_child",
        &format!("{context};{script}"),
    );
    peer.wait_for("done");
    let status = peer.ended();
    assert!(status.success(), "the damaging process ended with {status}");
}

/// FM-10, FM-11: another process changes bytes of frames that sit queued in the shared memory.
/// The subscriber refuses each damaged frame at its frame checks, counts it by kind, and takes
/// the intact frames: the damage reaches no other frame.
#[test]
fn frames_damaged_from_another_process_are_refused_and_counted() {
    let run = unique_name("corrupt_frames");
    let topic = format!("/{run}");
    let transport = Transport::with_name(&run).expect("a transport");
    let publisher = transport.publish(&spec(&topic, 8)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 8)).expect("a subscriber");
    for sequence in 1..=6 {
        send(&publisher, 1, sequence).expect("a send");
    }

    // 2: a payload byte; 3: the magic; 4: a header byte the CRC covers; 5: a payload byte.
    damage_from_another_process(
        &publisher,
        &subscriber,
        "frame 2 payload;frame 3 magic;frame 4 header;frame 5 payload",
    );

    let checks = FrameValidator::new(Some(SCHEMA_HASH));
    let mut accepted = Vec::new();
    while let Some(sample) = subscriber.try_receive().expect("a receive") {
        let header = sample.header();
        if checks.validate(sample.topic_code(), &header, sample.payload()).is_ok() {
            accepted.push(header.metadata.sequence);
        }
    }
    let stats = checks.stats();
    assert_eq!(accepted, [1, 6], "the intact frames arrive");
    assert_eq!(stats.corrupt_payload, 3, "a payload byte and a header byte, each by its CRC");
    assert_eq!(stats.invalid_frame, 1, "the magic");
    assert_eq!((stats.schema_mismatch, stats.not_newer), (0, 0));
    // The publisher goes on: the subscriber's slots came back, and a new frame arrives.
    send(&publisher, 1, 7).expect("a send after the damage");
    let sample = subscriber.try_receive().expect("a receive").expect("the next frame");
    assert_eq!(sample.header().metadata.sequence, 7);
}

/// The rows of `corruption` that write a file, written by another process. Each leads to what
/// the in-process row leads to: samples lost or refused and counted, a warning, and never a
/// panic or a wait.
#[test]
fn control_words_written_from_another_process_cost_samples_never_the_survivor() {
    let rows: [Row; 7] = [
        (
            "ring head past its tail",
            |p, s| damage_from_another_process(p, s, "region 1 add 9"),
            Expect { accepted: &[3, 4, 5], warns: EMPTIED, ..INTACT },
        ),
        (
            "ring tail far ahead",
            |p, s| damage_from_another_process(p, s, "region 2 add 1099511627776"),
            Expect { accepted: &[3, 4, 5], warns: EMPTIED, ..INTACT },
        ),
        (
            "ring entries name no chunk",
            |p, s| damage_from_another_process(p, s, "region-entries 18446744073709551615"),
            Expect { accepted: &[3, 4, 5], warns: Some(NO_CHUNK), ..INTACT },
        ),
        // Both entries name the slot of 1: its second delivery is a repetition (FM-13).
        (
            "ring entries name one slot twice",
            |p, s| {
                let first = entry(p.chunks()[0].serial, 0);
                damage_from_another_process(p, s, &format!("region-entries {first}"));
            },
            Expect { accepted: &[1, 3, 4, 5], refused: 1, ..INTACT },
        ),
        (
            "ring generation",
            |p, s| damage_from_another_process(p, s, "region 0 xor 255"),
            Expect { accepted: &[], ..INTACT },
        ),
        (
            "slot chunk header",
            |p, s| damage_from_another_process(p, s, "chunk 4 set 18446744073709551615"),
            Expect { accepted: &[4], newcomer: Ok(&[]), warns: Some(NO_CHUNK), ..INTACT },
        ),
        (
            "control header",
            |p, s| damage_from_another_process(p, s, "control 2 set 18446744073709551615"),
            Expect { newcomer: Err(hypha_core::port::PortError::Backend(22)), ..INTACT },
        ),
    ];
    run_rows(rows);
}
