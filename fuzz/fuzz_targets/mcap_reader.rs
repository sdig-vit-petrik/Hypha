//! The test-only MCAP reader on arbitrary file bytes, through its Rust API and through
//! its `extern "C"` functions.
//!
//! The reader opens a path, so each input goes to a file of the process first. A file
//! that opens has every topic selected and is read to its end, rewound and read again:
//! the two reads must agree, the messages must come in log-time order, every message must
//! name a channel of the file, and a channel's message count must be the count read. The
//! C functions read the same file and must agree with the Rust reader.
#![no_main]

use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;

use hypha_testing_mcap::{
    HyphaMcapBytes, HyphaMcapChannel, HyphaMcapMessage, HyphaMcapReader, HyphaMcapStatus, Reader,
    hypha_mcap_channel, hypha_mcap_channel_count, hypha_mcap_close, hypha_mcap_next,
    hypha_mcap_open, hypha_mcap_rewind, hypha_mcap_select,
};
use libfuzzer_sys::fuzz_target;

fn input_path() -> PathBuf {
    std::env::temp_dir().join(format!("hypha_fuzz_mcap_{}.mcap", std::process::id()))
}

/// A message as `(channel index, log time, payload)`.
type Message = (usize, u64, Vec<u8>);

const EMPTY: HyphaMcapBytes = HyphaMcapBytes { data: ptr::null(), len: 0 };

/// Every message of the selected topics, in read order.
fn read_all(reader: &mut Reader) -> Vec<Message> {
    let mut all = Vec::new();
    while let Some(message) = reader.next_message() {
        all.push((message.channel_index, message.log_time_ns, message.payload.to_vec()));
    }
    all
}

fn bytes_of(bytes: HyphaMcapBytes) -> Vec<u8> {
    if bytes.len == 0 {
        return Vec::new();
    }
    // SAFETY: a non-empty `HyphaMcapBytes` points to `len` bytes valid while the reader is
    // open, and the caller copies them before closing it.
    unsafe { std::slice::from_raw_parts(bytes.data, bytes.len) }.to_vec()
}

/// The same file through the C functions: every topic selected, every message read.
fn read_c(path: &PathBuf) -> Option<Vec<Message>> {
    let bytes = path.as_os_str().as_bytes();
    let mut reader: *mut HyphaMcapReader = ptr::null_mut();
    // SAFETY: `bytes` is readable for its length, `reader` is a writable local, and the
    // error buffer and its length are null, which the function allows.
    let status = unsafe {
        hypha_mcap_open(
            bytes.as_ptr(),
            bytes.len(),
            &raw mut reader,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
        )
    };
    if status != HyphaMcapStatus::Ok {
        assert!(reader.is_null(), "a refused open leaves no reader");
        return None;
    }
    // SAFETY: `reader` is the open reader of the call above, used by this thread only.
    let count = unsafe { hypha_mcap_channel_count(reader) };
    for index in 0..count {
        let mut channel = HyphaMcapChannel {
            topic: EMPTY,
            type_name: EMPTY,
            schema_encoding: EMPTY,
            message_encoding: EMPTY,
            md5: EMPTY,
            message_count: 0,
        };
        // SAFETY: `reader` is open and `channel` is a writable local.
        let status = unsafe { hypha_mcap_channel(reader, index, &raw mut channel) };
        assert_eq!(status, HyphaMcapStatus::Ok);
        let topic = bytes_of(channel.topic);
        // SAFETY: `reader` is open; `topic` is readable for its length.
        let status = unsafe { hypha_mcap_select(reader, topic.as_ptr(), topic.len()) };
        assert_eq!(status, HyphaMcapStatus::Ok);
    }
    let mut messages = Vec::new();
    loop {
        let mut message = HyphaMcapMessage {
            channel_index: 0,
            log_time_ns: 0,
            publish_time_ns: 0,
            payload: EMPTY,
        };
        // SAFETY: `reader` is open and `message` is a writable local.
        match unsafe { hypha_mcap_next(reader, &raw mut message) } {
            HyphaMcapStatus::Ok => messages.push((
                message.channel_index,
                message.log_time_ns,
                bytes_of(message.payload),
            )),
            HyphaMcapStatus::End => break,
            HyphaMcapStatus::Error => panic!("next on selected topics fails"),
        }
    }
    // SAFETY: `reader` is open.
    assert_eq!(unsafe { hypha_mcap_rewind(reader) }, HyphaMcapStatus::Ok);
    let mut again =
        HyphaMcapMessage { channel_index: 0, log_time_ns: 0, publish_time_ns: 0, payload: EMPTY };
    // SAFETY: `reader` is open and `again` is a writable local.
    let status = unsafe { hypha_mcap_next(reader, &raw mut again) };
    assert_eq!(status == HyphaMcapStatus::Ok, !messages.is_empty(), "rewind restarts the read");
    // SAFETY: `reader` is open and not used afterwards.
    unsafe { hypha_mcap_close(reader) };
    Some(messages)
}

fuzz_target!(|data: &[u8]| {
    let path = input_path();
    if std::fs::write(&path, data).is_err() {
        return;
    }
    let Ok(mut reader) = Reader::open(&path) else {
        assert!(read_c(&path).is_none(), "the C open accepts a file the Rust open refuses");
        return;
    };
    let topics: Vec<String> =
        reader.channels().iter().map(|channel| channel.topic.clone()).collect();
    for topic in &topics {
        reader.select(topic).expect("a topic of the file selects");
    }
    let first = read_all(&mut reader);
    assert!(first.windows(2).all(|pair| pair[0].1 <= pair[1].1), "out of log-time order");
    for (index, channel) in reader.channels().iter().enumerate() {
        let read = first.iter().filter(|message| message.0 == index).count();
        assert_eq!(u64::try_from(read).ok(), Some(channel.message_count), "message count");
    }
    assert_eq!(
        first.iter().filter(|m| m.0 >= topics.len()).count(),
        0,
        "a channel past the file's"
    );
    reader.rewind();
    assert_eq!(first, read_all(&mut reader), "a second read after rewind differs");
    assert_eq!(read_c(&path).as_ref(), Some(&first), "the C reader differs from the Rust one");
    let _ = std::fs::remove_file(&path);
});
