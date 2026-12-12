//! `hypha topic pool`: the shared memory a publisher's pool takes for the subscribers of a
//! topic and a message size, from the one rule of the transport.

use clap::Args;
use hypha_sdk::{
    DEFAULT_LOANED_SAMPLES, DEFAULT_QUEUE, MAX_PUBLISHERS, MAX_QUEUE, MAX_QUEUE_BYTES,
    MAX_SUBSCRIBERS, PoolSize, effective_queue, pool_size,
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

/// The text of the answer: the formula's terms, the queue a large message is held to, then
/// the pool of one publisher and of the topic when every publisher runs.
fn report(args: &PoolArgs, pool: &PoolSize) -> String {
    let total = pool.bytes.saturating_mul(u64::try_from(args.publishers).unwrap_or(u64::MAX));
    let queue = effective_queue(args.depth, pool.sample_bytes);
    let held = if queue < args.depth {
        format!(
            "each queue of {} is held to {queue} samples: a queue holds at most {MAX_QUEUE_BYTES} \
             bytes of samples\n",
            args.depth
        )
    } else {
        String::new()
    };
    format!(
        "topic: publishers {}, subscribers {}, depth {}; loans {}; messages of {} bytes\n{held}\
         pool of one publisher: {} samples of {} bytes (the message, headers and alignment {}) = {}\n\
         the topic when all {} publishers run: {}\n",
        args.publishers,
        args.subscribers,
        args.depth,
        args.loans,
        args.payload,
        pool.samples,
        pool.sample_bytes,
        pool.sample_bytes.saturating_sub(args.payload),
        size_text(pool.bytes),
        args.publishers,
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

/// The pool of `args`, or a message that names the first count outside the topic shape.
fn pool_of(args: &PoolArgs) -> Result<PoolSize, String> {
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
    pool_size(&vec![args.depth; args.subscribers], args.loans, args.payload)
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

    #[test]
    fn the_report_names_the_pool_of_a_camera() {
        let camera = args(1, 2, 2, 5_000_048);
        let pool = pool_of(&camera).expect("a camera's pool");
        let text = report(&camera, &pool);
        assert!(text.contains("11 samples of 5000104 bytes"), "{text}");
        assert!(text.contains("55001144 bytes (52.45 MB)"), "{text}");
        assert!(!text.contains("is held to"), "{text}");
    }

    /// A deep queue of large messages is held to 64 MiB, and the report says so.
    #[test]
    fn the_report_names_a_queue_held_to_64_mib() {
        let deep = args(1, 1, 256, 1 << 20);
        let pool = pool_of(&deep).expect("a pool");
        let text = report(&deep, &pool);
        assert!(text.contains("each queue of 256 is held to 63 samples"), "{text}");
        assert!(text.contains("pool of one publisher: 68 samples"), "{text}");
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
