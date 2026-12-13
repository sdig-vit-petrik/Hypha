//! `hypha topic pool`: the shared memory a publisher's port maps and reserves for the
//! subscribers of a topic and a message size, from the function the transport sizes its
//! chunks with (`qos::port_bytes`).

use clap::Args;
use hypha_sdk::{
    DEFAULT_LOANED_SAMPLES, DEFAULT_QUEUE, MAX_PUBLISHERS, MAX_QUEUE, MAX_QUEUE_BYTES,
    MAX_SUBSCRIBERS, PortBytes, effective_queue, port_bytes,
};
use std::process::ExitCode;

/// The endpoints of a topic and the size of a message. Every topic has one shape: up to
/// 64 publishers and 64 subscribers, each subscriber with its own queue of 1 to 256.
#[derive(Debug, Args)]
pub(crate) struct PoolArgs {
    /// The largest message of the publisher, serialized, in bytes: what the port's
    /// `maxPayloadDynamic` says.
    #[arg(long, value_name = "bytes")]
    payload: usize,
    /// Publishers of the topic (the pool is the pool of each), at most 64.
    #[arg(long, value_name = "n", default_value_t = 1)]
    publishers: usize,
    /// Subscribers of the topic, at most 64.
    #[arg(long, value_name = "n", default_value_t = 1)]
    subscribers: usize,
    /// The queue of each subscriber, 1 to 256.
    #[arg(long, value_name = "n", default_value_t = DEFAULT_QUEUE)]
    depth: usize,
    /// Loans the publisher holds, 1 to 64.
    #[arg(long, value_name = "n", default_value_t = DEFAULT_LOANED_SAMPLES)]
    loans: usize,
}

/// The `/dev/shm` of a growable publisher's port while a loan above `args.payload` grows its
/// slot class to the next power of two: both classes, until the old one drains. `None` past
/// what a frame carries.
fn growth_peak(args: &PoolArgs, port: &PortBytes) -> Option<(usize, u64)> {
    let next = args.payload.checked_add(1)?.checked_next_power_of_two()?;
    let grown = port_bytes(&vec![args.depth; args.subscribers], args.loans, next).ok()?;
    Some((next, port.shm.saturating_add(grown.slot_chunks)))
}

/// The text of the answer: the formula's terms, the queue a large message is held to, then
/// what the port of one publisher maps and reserves in steady state, while a growable one
/// grows its class, and the topic's `/dev/shm` when every publisher runs.
fn report(args: &PoolArgs, port: &PortBytes) -> String {
    let total = port.shm.saturating_mul(u64::try_from(args.publishers).unwrap_or(u64::MAX));
    let queue = effective_queue(args.depth, port.slot_bytes);
    let held = if queue < args.depth {
        format!(
            "each queue of {} is held to {queue} samples: a queue holds at most {MAX_QUEUE_BYTES} \
             bytes of samples\n",
            args.depth
        )
    } else {
        String::new()
    };
    let growth = growth_peak(args, port).map_or_else(String::new, |(next, bytes)| {
        format!(
            "/dev/shm of the port while a growable publisher grows its slots to {next} bytes: {}\n",
            size_text(bytes)
        )
    });
    let run = match args.publishers {
        1 => "its 1 publisher runs".to_owned(),
        count => format!("all {count} publishers run"),
    };
    format!(
        "topic: publishers {}, subscribers {}, depth {}; loans {}; messages of {} bytes; pages of {} bytes\n{held}\
         port of one publisher: {} slots of {} bytes (the message, headers and alignment {}), {} subscriber regions of {}\n\
         slot chunks: {}\n\
         the publisher maps: {}\n\
         each subscriber maps: {}, and the stream's control segment of {} once\n\
         /dev/shm of the port: {}\n{growth}\
         /dev/shm of the topic when {run}: {}, and the control segment\n",
        args.publishers,
        args.subscribers,
        args.depth,
        args.loans,
        args.payload,
        port.page,
        port.slots,
        port.slot_bytes,
        port.slot_bytes.saturating_sub(args.payload),
        port.regions,
        size_text(port.region_bytes),
        size_text(port.slot_chunks),
        size_text(port.publisher_maps),
        size_text(port.reader_maps),
        size_text(port.control),
        size_text(port.shm),
        size_text(total)
    )
}

/// `bytes` in bytes and in the larger unit that reads best.
fn size_text(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} bytes")
    } else {
        format!("{bytes} bytes ({})", hypha_tools::figures::format_bytes(bytes))
    }
}

/// The port of `args`, or a message that names the first count outside the topic shape.
fn pool_of(args: &PoolArgs) -> Result<PortBytes, String> {
    if !(1..=MAX_PUBLISHERS).contains(&args.publishers) {
        return Err(format!(
            "{} publishers are outside 1 to the {MAX_PUBLISHERS} a topic admits",
            args.publishers
        ));
    }
    if args.subscribers > MAX_SUBSCRIBERS {
        return Err(format!(
            "{} subscribers exceed the {MAX_SUBSCRIBERS} a topic admits",
            args.subscribers
        ));
    }
    if !(1..=MAX_QUEUE).contains(&args.depth) {
        return Err(format!("a depth of {} is outside 1 to {MAX_QUEUE}", args.depth));
    }
    port_bytes(&vec![args.depth; args.subscribers], args.loans, args.payload)
}

pub(crate) fn run(args: &PoolArgs) -> ExitCode {
    match pool_of(args) {
        Ok(pool) => {
            print!("{}", report(args, &pool));
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("hypha topic pool: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(publishers: usize, subscribers: usize, depth: usize, payload: usize) -> PoolArgs {
        PoolArgs { payload, publishers, subscribers, depth, loans: 2 }
    }

    /// The rows are the transport's own figures: what a port of a camera maps and reserves.
    #[test]
    fn the_report_prints_what_the_transport_maps_and_reserves() {
        let camera = args(1, 2, 2, 5_000_048);
        let port = pool_of(&camera).expect("a camera's port");
        assert_eq!(port, hypha_sdk::port_bytes(&[2, 2], 2, 5_000_048).expect("the transport's"));
        let text = report(&camera, &port);
        assert!(text.contains("11 slots of 5000104 bytes"), "{text}");
        for (row, bytes) in [
            ("slot chunks", port.slot_chunks),
            ("the publisher maps", port.publisher_maps),
            ("each subscriber maps", port.reader_maps),
            ("/dev/shm of the port", port.shm),
        ] {
            assert!(text.contains(&format!("{row}: {bytes} bytes")), "{row}: {text}");
        }
        assert!(!text.contains("is held to"), "{text}");
        assert!(text.contains("when its 1 publisher runs"), "{text}");
        let grown = hypha_sdk::port_bytes(&[2, 2], 2, 8 << 20).expect("the next class");
        let peak = port.shm + grown.slot_chunks;
        let row = format!("grows its slots to {} bytes: {peak} bytes", 8 << 20);
        assert!(text.contains(&row), "{text}");
    }

    /// A deep queue of large messages is held to 64 MiB, and the report says so.
    #[test]
    fn the_report_names_a_queue_held_to_64_mib() {
        let deep = args(1, 1, 256, 1 << 20);
        let port = pool_of(&deep).expect("a port");
        let text = report(&deep, &port);
        assert!(text.contains("each queue of 256 is held to 63 samples"), "{text}");
        assert!(text.contains("port of one publisher: 68 slots"), "{text}");
    }

    #[test]
    fn a_count_outside_the_topic_shape_is_an_error() {
        for (refused, message) in [
            (args(0, 2, 2, 100), "0 publishers are outside 1 to the 64"),
            (args(65, 2, 2, 100), "65 publishers are outside 1 to the 64"),
            (args(1, 65, 2, 100), "65 subscribers exceed the 64"),
            (args(1, 2, 0, 100), "a depth of 0 is outside 1 to 256"),
            (args(1, 2, 257, 100), "a depth of 257 is outside 1 to 256"),
            (PoolArgs { loans: 0, ..args(1, 2, 2, 100) }, "0 loans are outside 1 to 64"),
            (PoolArgs { loans: 65, ..args(1, 2, 2, 100) }, "65 loans are outside 1 to 64"),
            (args(1, 2, 2, usize::MAX), "is above the 4294967295 bytes a frame carries"),
        ] {
            let error = pool_of(&refused).expect_err("refused");
            assert!(error.contains(message), "{error}");
        }
    }
}
