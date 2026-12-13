//! `hypha topic` -- rostopic-equivalent bus introspection: list, echo, hz, delay, bw and pub.

use crate::cli::{connect, parse_cli};
use clap::{Parser, Subcommand};
use hypha_sdk::SchemaIdentityCache;
use hypha_sdk::{BusNode, ResolvedSchema, StreamKey, TopicInfo};
use hypha_tools::delay::Delays;
use hypha_tools::echo_args::EchoArgs;
use hypha_tools::figures::{StampWindow, format_bandwidth};
use hypha_tools::following::IDLE_WAIT;
use hypha_tools::msg_plot::{plot_header, plot_row, plot_values};
use hypha_tools::msg_reflect::{MAX_ARRAY_PRINT_ELEMENTS, SchemaCache, decode_message_limited};
use hypha_tools::stream::{StreamFlags, stream_label, type_label};
use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod follow;
mod pool;
mod publish;

use follow::Followed;

/// Bus introspection: list, echo, hz, delay, and bw; pub; and the sizing of a topic's pool.
#[derive(Debug, Parser)]
#[command(
    name = "hypha topic",
    after_help = "`list` shows a topic from the moment a publisher or a subscriber has opened it, \
                  with no sample sent; `hz` and `bw` cannot measure a topic that is not \
                  currently publishing."
)]
struct Cli {
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Debug, Subcommand)]
enum Verb {
    /// Every topic on the bus, published or not: one line for each type of a topic.
    List {
        /// Also the number of publishers and subscribers of each.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Print each message, decoded; -p: one CSV row each.
    Echo {
        #[command(flatten)]
        echo: EchoArgs,
    },
    /// Publish rate of each stream of one topic.
    Hz {
        /// Topic to measure.
        topic: String,
        /// Messages in the averaging window.
        #[arg(long, value_name = "n", default_value_t = 100)]
        window: usize,
        #[command(flatten)]
        streams: StreamFlags,
    },
    /// Time from an input topic to an output topic, from the frames' send stamps alone.
    #[command(
        after_help = "For each output frame, the time since the newest input frame sent at or \
                      before it, from the host send stamps in the frame headers: no payload is \
                      decoded, so a large cloud costs what a small message costs. Both topics \
                      must be sent on this host. Every stream of each topic counts."
    )]
    Delay {
        /// Topic the node reads.
        input: String,
        /// Topic the node writes.
        output: String,
        /// Outputs in the window of the figures.
        #[arg(long, value_name = "n", default_value_t = 100)]
        window: usize,
    },
    /// Bandwidth and mean message size of each stream of one topic.
    Bw {
        /// Topic to measure.
        topic: String,
        #[command(flatten)]
        streams: StreamFlags,
    },
    /// Send one message given as TOML; at a rate with --rate; held latched with --latched.
    #[command(
        name = "pub",
        after_help = "The type and definition come from a stream of the topic on the bus (a \
                      publisher's or a subscriber's), else from --type with the message paths: \
                      those of --msg-path in order, then the SDK's share/hypha/msg. The message \
                      is TOML, one key per field; a field left out is \
                      zero, a header's stamp included. Exits 0 once sent, 1 on a failure."
    )]
    Pub {
        #[command(flatten)]
        args: publish::PubArgs,
    },
    /// What the pool of a topic's publisher reserves: no bus needed, nothing is measured.
    Pool {
        #[command(flatten)]
        pool: pool::PoolArgs,
    },
}

/// Lists the streams of the bus, one line each, from the transport's service listing: a
/// stream is listed from the moment a publisher or a declared subscriber creates it, with or
/// without a sample sent. Nothing waits; the type is read from the stream's schema record.
fn run_list(bus: &BusNode, verbose: bool) -> ExitCode {
    let mut listed = match bus.list_topics() {
        Ok(listed) => listed,
        Err(error) => {
            eprintln!("hypha topic list: {error}");
            return ExitCode::FAILURE;
        }
    };
    if listed.is_empty() {
        eprintln!("hypha topic list: no topics on the bus");
        return ExitCode::SUCCESS;
    }
    listed.sort_by(|a, b| (&a.name, a.schema_hash).cmp(&(&b.name, b.schema_hash)));
    for stream in &listed {
        let shared = listed.iter().filter(|other| other.name == stream.name).count() > 1;
        println!("{}", list_line(stream, &list_type(bus, stream, shared), verbose));
    }
    ExitCode::SUCCESS
}

/// The type a listed stream is shown with: its message type, and the start of its MD5 when
/// another stream has its name; its schema hash when no definition is known, and a lookup that
/// fails is said once on standard error.
fn list_type(bus: &BusNode, stream: &TopicInfo, shared: bool) -> String {
    let schema =
        bus.resolve_schema_hash_now(&stream.name, stream.schema_hash).unwrap_or_else(|cause| {
            eprintln!("hypha topic list: schema lookup failed for '{}': {cause}", stream.name);
            None
        });
    match schema {
        Some(schema) if shared => type_label(&schema.data_type, &schema.md5),
        Some(schema) => schema.data_type,
        None => stream_label(None, stream.schema_hash),
    }
}

/// One line of the listing: `name  [type]`, and with `verbose` the endpoints the stream has
/// and the subscribers a publisher has not admitted yet, `2 subscribers (1 waiting)`.
fn list_line(stream: &TopicInfo, data_type: &str, verbose: bool) -> String {
    let line = format!("{}  [{data_type}]", stream.name);
    if !verbose {
        return line;
    }
    let waiting = if stream.waiting_subscribers > 0 {
        format!(" ({} waiting)", stream.waiting_subscribers)
    } else {
        String::new()
    };
    format!(
        "{line}  {}, {}{waiting}",
        count_of(stream.publishers, "publisher"),
        count_of(stream.subscribers, "subscriber")
    )
}

fn count_of(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

fn run_echo(bus: &Arc<BusNode>, echo: &EchoArgs) -> ExitCode {
    let max_count = echo.max_count;
    let array_limit = if echo.full { usize::MAX } else { MAX_ARRAY_PRINT_ELEMENTS };
    let mut followed = match Followed::open(bus, &echo.topic, &echo.streams, "echo") {
        Ok(followed) => followed,
        Err(code) => return code,
    };

    let mut cache = SchemaCache::new("hypha_topic");
    let identities = SchemaIdentityCache::new();
    let mut count = 0usize;
    let mut header_printed = false;

    while bus.ok() && (max_count == 0 || count < max_count) {
        followed.refresh();
        if let Some(received) = followed.next() {
            let Some(sample) = received.to_raw_sample() else { continue };
            count = count.saturating_add(1);
            let stream = StreamKey { topic: sample.topic.clone(), schema_hash: sample.schema_hash };
            let resolved = resolve_identity(bus, &identities, &sample.topic, sample.schema_hash);
            let shared = followed.is_shared(&stream);
            // One table has one header: the rows of two streams cannot share it, and a header
            // before every row is no table. The streams are named, and the user picks one.
            if echo.plot && shared {
                eprintln!(
                    "hypha topic echo: -p prints one table, and '{}' has several streams: {}; \
                     pick one with --type or --md5",
                    echo.topic,
                    followed.streams().join(", ")
                );
                return ExitCode::FAILURE;
            }
            let label = shared.then(|| stream_label(resolved.as_deref(), sample.schema_hash));
            if !echo.plot {
                println!("---");
                print_label(label.as_deref());
            }
            let Some(identity) = resolved else {
                let note = format!("<schema not yet resolved, {} bytes>", sample.bytes.len());
                report_unprinted(echo.plot, &note);
                continue;
            };
            let data_type = identity.data_type.as_str();

            let schema_opt =
                cache.get(bus, &sample.topic, data_type, &identity.md5).and_then(Result::ok);
            let Some(schema) = schema_opt else {
                let note =
                    format!("<{data_type}: schema not yet resolved, {} bytes>", sample.bytes.len());
                report_unprinted(echo.plot, &note);
                continue;
            };

            if echo.plot {
                let columns = match plot_values(data_type, schema, &sample.bytes) {
                    Ok(columns) => columns,
                    Err(cause) => {
                        eprintln!(
                            "hypha topic echo: {data_type}: payload does not match its schema: {cause}"
                        );
                        continue;
                    }
                };
                if !header_printed {
                    println!("{}", plot_header(&columns));
                    header_printed = true;
                }
                println!("{}", plot_row(sample.framework_sent_nanos, &columns));
                continue;
            }

            let mut out = String::new();
            decode_message_limited(&mut out, data_type, schema, &sample.bytes, array_limit);
            print!("{out}");
        } else if let Err(code) = followed.wait(IDLE_WAIT) {
            return code;
        }
    }

    ExitCode::SUCCESS
}

/// How often `hz`, `delay` and `bw` print their figures.
const REPORT_PERIOD: Duration = Duration::from_secs(1);

/// How long a verb that reports once a second blocks: until its report is due, at most
/// [`IDLE_WAIT`].
fn wait_span(last_report: Instant) -> Duration {
    REPORT_PERIOD.saturating_sub(last_report.elapsed()).min(IDLE_WAIT)
}

/// The comment line that says which stream the lines after it are of, for a topic that has
/// several; a topic of one stream prints none, so its output is what it always was.
fn print_label(label: Option<&str>) {
    if let Some(label) = label {
        println!("# {label}");
    }
}

/// A message that cannot print goes to stderr in `-p` mode, so stdout stays a clean table.
fn report_unprinted(plot: bool, note: &str) {
    if plot {
        eprintln!("hypha topic echo: {note}");
    } else {
        println!("{note}");
    }
}

/// The window of `hz`: the last `window` gaps, so `window` + 1 messages, however far apart.
pub(crate) fn hz_window(window: usize) -> StampWindow {
    StampWindow::new(window.saturating_add(1), Duration::MAX)
}

/// The window of `bw`: the messages of the last five seconds.
fn bw_window() -> StampWindow {
    StampWindow::new(usize::MAX, Duration::from_secs(5))
}

/// The `hz` report of a window, like `rostopic hz`.
fn print_rate(window: &StampWindow) {
    let Some(figures) = window.figures() else { return };
    println!(
        "average rate: {:.3} Hz\n\tmin: {:.4}s max: {:.4}s std dev: {:.5}s window: {}",
        figures.rate_hz,
        figures.min_gap_sec,
        figures.max_gap_sec,
        figures.std_dev_sec,
        figures.messages,
    );
}

fn run_hz(bus: &Arc<BusNode>, topic: &str, window: usize, streams: &StreamFlags) -> ExitCode {
    let mut followed = match Followed::open(bus, topic, streams, "hz") {
        Ok(followed) => followed,
        Err(code) => return code,
    };

    let mut rates: BTreeMap<StreamKey, StampWindow> = BTreeMap::new();
    let mut last_report = Instant::now();

    while bus.ok() {
        followed.refresh();
        while let Some(received) = followed.next() {
            let Some(sample) = received.to_raw_sample() else { continue };
            let stream = StreamKey { topic: sample.topic, schema_hash: sample.schema_hash };
            rates
                .entry(stream)
                .or_insert_with(|| hz_window(window))
                .record(sample.transport_sent_nanos, sample.bytes.len());
        }

        if last_report.elapsed() >= REPORT_PERIOD {
            last_report = Instant::now();
            report_streams(&followed, &rates, has_figures, print_rate);
            if !rates.values().any(has_figures) {
                println!("no messages received yet on '{topic}'");
            }
        }
        if let Err(code) = followed.wait(wait_span(last_report)) {
            return code;
        }
    }
    ExitCode::SUCCESS
}

/// Prints the report of each stream that `has_data`, each under its title when the topic has
/// several streams.
fn report_streams<W>(
    followed: &Followed<'_>,
    windows: &BTreeMap<StreamKey, W>,
    has_data: impl Fn(&W) -> bool,
    print: impl Fn(&W),
) {
    for (stream, window) in windows.iter().filter(|(_, window)| has_data(window)) {
        if followed.is_shared(stream) {
            println!("{}:", followed.title(stream));
        }
        print(window);
    }
}

/// `delay`: each output frame against the newest input frame sent at or before it, by send
/// stamp, and the figures of the last `window` outputs once a second.
fn run_delay(bus: &Arc<BusNode>, input: &str, output: &str, window: usize) -> ExitCode {
    if input == output {
        eprintln!("hypha topic delay: '{input}' is both the input and the output");
        return ExitCode::FAILURE;
    }
    let open = |topic: &str| Followed::open(bus, topic, &StreamFlags::default(), "delay");
    let (mut inputs, mut outputs) = match (open(input), open(output)) {
        (Ok(inputs), Ok(outputs)) => (inputs, outputs),
        (Err(code), _) | (_, Err(code)) => return code,
    };
    let mut delays = Delays::new(window);
    let mut last_report = Instant::now();

    while bus.ok() {
        inputs.refresh();
        outputs.refresh();
        // The outputs are taken before the inputs, and measured after: every input sent
        // before an output that was taken is already on the bus when the inputs are taken.
        let mut sent_outputs = Vec::new();
        while let Some(received) = outputs.next() {
            sent_outputs.extend(received.identity().map(|id| id.transport_sent_nanos));
        }
        while let Some(received) = inputs.next() {
            if let Some(identity) = received.identity() {
                delays.on_input(identity.transport_sent_nanos);
            }
        }
        for sent in sent_outputs {
            delays.on_output(sent);
        }

        if last_report.elapsed() >= REPORT_PERIOD {
            last_report = Instant::now();
            match delays.report() {
                Some(report) => println!("{report}"),
                None => println!("no output on '{output}' after an input on '{input}' yet"),
            }
        }
        // A sample of either topic ends the wait: the attachments are the node's.
        if let Err(code) = outputs.arm().and_then(|()| inputs.wait(wait_span(last_report))) {
            return code;
        }
    }
    ExitCode::SUCCESS
}

/// What `bw` says before it has two messages of a stream, or before there is a stream.
const NOT_ENOUGH_DATA: &str = "not enough data yet";

/// Whether `window` holds the two messages a figure needs.
fn has_figures(window: &StampWindow) -> bool {
    window.figures().is_some()
}

/// The `bw` report of a window.
fn print_bandwidth(window: &StampWindow) {
    let Some(figures) = window.figures() else {
        println!("{NOT_ENOUGH_DATA}");
        return;
    };
    println!(
        "average: {}\n\tmean size: {:.0} bytes  window: {} messages, {:.1}s",
        format_bandwidth(figures.bytes_per_sec),
        figures.mean_size,
        figures.messages,
        figures.span_sec,
    );
}

fn run_bw(bus: &Arc<BusNode>, topic: &str, streams: &StreamFlags) -> ExitCode {
    let mut followed = match Followed::open(bus, topic, streams, "bw") {
        Ok(followed) => followed,
        Err(code) => return code,
    };

    let mut windows: BTreeMap<StreamKey, StampWindow> = BTreeMap::new();
    let mut last_report = Instant::now();

    while bus.ok() {
        followed.refresh();
        while let Some(received) = followed.next() {
            let Some(sample) = received.to_raw_sample() else { continue };
            let stream = StreamKey { topic: sample.topic, schema_hash: sample.schema_hash };
            windows
                .entry(stream)
                .or_insert_with(bw_window)
                .record(sample.transport_sent_nanos, sample.bytes.len());
        }

        if last_report.elapsed() >= REPORT_PERIOD {
            last_report = Instant::now();
            if windows.is_empty() {
                println!("{NOT_ENOUGH_DATA}");
            }
            report_streams(&followed, &windows, |_| true, print_bandwidth);
        }
        if let Err(code) = followed.wait(wait_span(last_report)) {
            return code;
        }
    }
    ExitCode::SUCCESS
}

/// Runs the tool; `args` is the whole command line, `args[0]` the name it shows.
pub(crate) fn main(args: Vec<String>) -> ExitCode {
    let cli: Cli = match parse_cli(&args) {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    if let Verb::Pool { pool } = &cli.verb {
        return pool::run(pool);
    }
    let bus = match connect("hypha topic: ", "_hyphacli_topic") {
        Ok(bus) => Arc::new(bus),
        Err(code) => return code,
    };

    match cli.verb {
        Verb::List { verbose } => run_list(&bus, verbose),
        Verb::Echo { echo } => run_echo(&bus, &echo),
        Verb::Hz { topic, window, streams } => run_hz(&bus, &topic, window, &streams),
        Verb::Delay { input, output, window } => run_delay(&bus, &input, &output, window),
        Verb::Bw { topic, streams } => run_bw(&bus, &topic, &streams),
        Verb::Pub { args } => publish::run(&bus, &args),
        Verb::Pool { .. } => ExitCode::SUCCESS,
    }
}

/// How long a tool waits for a retained schema record before it reports the
/// message as undescribed. The record follows the first data frame.
const SCHEMA_WAIT: Duration = Duration::from_millis(1500);

/// Resolves a frame's type identity, reporting a resolver failure once.
fn resolve_identity(
    bus: &BusNode,
    identities: &SchemaIdentityCache,
    topic: &str,
    schema_hash: u64,
) -> Option<Arc<ResolvedSchema>> {
    let deadline = Instant::now().checked_add(SCHEMA_WAIT).unwrap_or_else(Instant::now);
    match identities.resolve_until(bus, topic, schema_hash, deadline) {
        Ok(identity) => identity,
        Err(cause) => {
            eprintln!("hypha topic: schema lookup failed for '{topic}': {cause}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::list_line;

    /// The verbose listing names the subscribers a publisher has not admitted yet, and
    /// nothing when all are admitted.
    #[test]
    fn a_verbose_line_names_the_waiting_subscribers() {
        let mut stream = hypha_sdk::TopicInfo {
            name: "/odom".to_owned(),
            schema_hash: 1,
            published: true,
            publishers: 1,
            subscribed: true,
            subscribers: 2,
            publisher_nodes: vec!["a".to_owned()],
            subscriber_nodes: vec!["b".to_owned(), "c".to_owned()],
            waiting_subscribers: 1,
        };
        let line = list_line(&stream, "nav_msgs/Odometry", true);
        assert_eq!(line, "/odom  [nav_msgs/Odometry]  1 publisher, 2 subscribers (1 waiting)");
        stream.waiting_subscribers = 0;
        assert!(list_line(&stream, "t", true).ends_with("2 subscribers"));
        assert_eq!(list_line(&stream, "t", false), "/odom  [t]");
    }
}
