//! `hypha topic pub`: send a message given as TOML, once, at a rate, or latched (#413).
//!
//! A one-shot sends on a latched publisher and holds it for `LINGER`, as `rostopic pub -1`
//! does: a payload that grows is placed in a segment the publisher owns, and a subscriber
//! that has not yet mapped it when the publisher exits loses the sample.
//!
//! The type and its definition come from the topic's streams on the bus (a publisher's or a
//! subscriber's), else from the message paths. The message is encoded from TOML
//! (`msg_toml`).

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use clap::Args;
use hypha_sdk::msgdef::spec::TypeName;
use hypha_sdk::{BusNode, GraphWatch, PublisherOptions, RawPublisher, WaitSet};
use hypha_tools::following::IDLE_WAIT;
use hypha_tools::msg_library::{MessageLibrary, installed_message_path};
use hypha_tools::msg_reflect::MessageSchema;
use hypha_tools::msg_toml::{encode_message, parse_request, template};

use crate::cli::stop_on_signals;

const TOOL: &str = "hypha topic pub";

/// How long a one-shot keeps its publisher after the send.
const LINGER: Duration = Duration::from_secs(3);

/// The options of `hypha topic pub`.
#[derive(Debug, Args)]
pub(crate) struct PubArgs {
    /// The topic to send on.
    topic: String,
    /// The message as TOML (`'data = 1.5'`); several arguments are several lines. Without
    /// one, the message's template is printed and nothing is sent.
    message: Vec<String>,
    /// The message type, `package/Name`: needed when no stream of the topic names one, or
    /// when its streams name several.
    #[arg(long = "type", value_name = "package/Name")]
    type_name: Option<String>,
    /// A directory of definitions, `<package>/<Name>.msg` or `<package>/msg/<Name>.msg`,
    /// for a type no stream of the topic names. Repeat for more; earlier ones win.
    #[arg(long = "msg-path", value_name = "dir")]
    msg_paths: Vec<PathBuf>,
    /// Send on a latched publisher and keep it until stopped (Ctrl-C), so a subscriber that
    /// joins later receives the message.
    #[arg(long)]
    latched: bool,
    /// Send again at this rate until stopped (Ctrl-C).
    #[arg(long, value_name = "hz")]
    rate: Option<f64>,
    /// Seconds to wait for a subscriber before the first send.
    #[arg(long, value_name = "s", default_value_t = 1.0)]
    wait: f64,
}

/// A type with its full definition and MD5.
struct Typed {
    type_name: String,
    md5: String,
    definition: String,
}

pub(crate) fn run(bus: &BusNode, args: &PubArgs) -> ExitCode {
    let period = match args.rate {
        Some(rate) if !(rate.is_finite() && rate > 0.0) => {
            return fail(&format!("--rate {rate} is not a positive number of hertz"));
        }
        rate => rate.map(|rate| Duration::from_secs_f64(1.0 / rate)),
    };
    let Some(wait) = Duration::try_from_secs_f64(args.wait).ok() else {
        return fail(&format!("--wait {} is not a number of seconds of 0 or more", args.wait));
    };
    let typed = match find_type(bus, args) {
        Ok(typed) => typed,
        Err(cause) => return fail(&cause),
    };
    let mut schema = match MessageSchema::from_definition(&typed.type_name, &typed.definition) {
        Ok(schema) => schema,
        Err(cause) => {
            return fail(&format!("the definition of {} does not parse: {cause}", typed.type_name));
        }
    };
    if args.message.is_empty() {
        print!("{}", template(&mut schema, &typed.type_name));
        return ExitCode::SUCCESS;
    }
    let payload = parse_request(&args.message.join("\n"))
        .and_then(|table| encode_message(&mut schema, &typed.type_name, &table));
    let payload = match payload {
        Ok(payload) => payload,
        Err(cause) => return fail(&format!("the message is not a {}: {cause}", typed.type_name)),
    };
    let stop = match stop_on_signals(&format!("{TOOL}: ")) {
        Ok(stop) => stop,
        Err(code) => return code,
    };
    let one_shot = period.is_none() && !args.latched;
    let options = PublisherOptions::default().with_latch(args.latched || one_shot);
    let publisher = bus.publish_raw_configured(
        &args.topic,
        &typed.type_name,
        &typed.md5,
        &typed.definition,
        options,
    );
    let mut publisher = match publisher {
        Ok(publisher) => publisher,
        Err(cause) => return fail(&cause),
    };
    // A latched message reaches a subscriber that joins later through the node's WaitSet,
    // which replays the latched topics when the graph changes: it runs while the tool waits.
    // Every wait of the tool is a run of it, so a stop ends the wait at once.
    let mut waitset = match WaitSet::new(bus) {
        Ok(waitset) => waitset,
        Err(cause) => return fail(&cause),
    };
    let mut idle = |span: Duration| waitset.run_for(span).err().map_or(Ok(()), Err);
    let stopped = || stop.load(Ordering::Relaxed);
    // Opened before the first look, so a subscriber that joins after it is not missed.
    let watch = match bus.graph_watch() {
        Ok(watch) => watch,
        Err(cause) => return fail(&cause),
    };
    match wait_for_subscriber(&publisher, &watch, wait, &stopped) {
        Ok(true) => {}
        Ok(false) => {
            if !args.latched && !one_shot {
                eprintln!(
                    "{TOOL}: no subscriber of '{}' within {} s: the message reaches nobody",
                    args.topic, args.wait
                );
            }
        }
        Err(cause) => return fail(&cause),
    }
    let mut next = Instant::now();
    loop {
        if !publisher.publish(&payload) {
            return fail(&format!("'{}' refused the message", args.topic));
        }
        let Some(period) = period else { break };
        next = next.checked_add(period).unwrap_or_else(Instant::now);
        match sleep_until(next, &stopped, &mut idle) {
            Ok(true) => {}
            Ok(false) => return ExitCode::SUCCESS,
            Err(cause) => return fail(&cause),
        }
    }
    if one_shot {
        let held = Instant::now().checked_add(LINGER).unwrap_or_else(Instant::now);
        if let Err(cause) = sleep_until(held, &stopped, &mut idle) {
            return fail(&cause);
        }
        if !has_subscriber(&publisher) {
            eprintln!("{TOOL}: no subscriber of '{}' came: the message reached nobody", args.topic);
        }
    }
    if args.latched {
        println!("{TOOL}: holding the latched message on '{}'; Ctrl-C to stop", args.topic);
        while !stopped() {
            if let Err(cause) = idle(IDLE_WAIT) {
                return fail(&cause);
            }
        }
    }
    ExitCode::SUCCESS
}

/// The type of the message: from the topic's streams on the bus, else from the message
/// paths, `--msg-path` first, then the SDK's `share/hypha/msg`.
fn find_type(bus: &BusNode, args: &PubArgs) -> Result<Typed, String> {
    let streams = bus.list_topics()?;
    let mut named: Vec<Typed> = Vec::new();
    for stream in streams.iter().filter(|stream| stream.name == args.topic) {
        let schema = bus
            .resolve_schema_hash_now(&stream.name, stream.schema_hash)
            .map_err(|cause| format!("schema lookup failed for '{}': {cause}", stream.name))?;
        let Some(schema) = schema else { continue };
        let wanted = args.type_name.as_ref().is_none_or(|wanted| *wanted == schema.data_type);
        if wanted && !named.iter().any(|typed| typed.md5 == schema.md5) {
            named.push(Typed {
                type_name: schema.data_type,
                md5: schema.md5,
                definition: schema.definition,
            });
        }
    }
    if named.len() > 1 {
        let types: Vec<String> =
            named.iter().map(|typed| format!("{} ({})", typed.type_name, &typed.md5)).collect();
        return Err(format!(
            "'{}' has streams of {}: name one with --type, or stop the endpoints that disagree",
            args.topic,
            types.join(", ")
        ));
    }
    if let Some(typed) = named.pop() {
        return Ok(typed);
    }
    let Some(full) = &args.type_name else {
        return Err(format!(
            "no stream of '{}' names its type: give --type <package/Name>",
            args.topic
        ));
    };
    let type_name = full
        .split_once('/')
        .filter(|(package, name)| !package.is_empty() && !name.is_empty() && !name.contains('/'))
        .map(|(package, name)| TypeName::new(package, name))
        .ok_or_else(|| format!("--type {full} is not a package/Name type"))?;
    let mut paths = args.msg_paths.clone();
    paths.extend(std::env::current_exe().ok().and_then(|exe| installed_message_path(&exe)));
    let resolved = MessageLibrary::new(paths).resolve(&type_name).map_err(|cause| {
        format!("{cause}: give a --msg-path that holds {full}, or start a node that uses it")
    })?;
    Ok(Typed { type_name: resolved.type_name, md5: resolved.md5, definition: resolved.definition })
}

fn has_subscriber(publisher: &RawPublisher) -> bool {
    matches!(publisher.min_subscriber_buffer(), Ok(Some(_)))
}

/// Wait up to `limit` for a subscriber of `publisher`; false when none came. A subscriber that
/// joins is a graph event, which `watch` hears: the thread sleeps in the kernel until then.
///
/// # Errors
/// The text of the failure when the graph event cannot be read.
fn wait_for_subscriber(
    publisher: &RawPublisher,
    watch: &GraphWatch,
    limit: Duration,
    stopped: &impl Fn() -> bool,
) -> Result<bool, String> {
    let deadline = Instant::now().checked_add(limit).unwrap_or_else(Instant::now);
    loop {
        if has_subscriber(publisher) {
            return Ok(true);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || stopped() {
            return Ok(false);
        }
        watch.wait(left.min(IDLE_WAIT))?;
    }
}

/// Wait until `deadline` in spans of at most [`IDLE_WAIT`]; false when stopped first.
///
/// # Errors
/// The text of the failure when `idle` fails.
fn sleep_until(
    deadline: Instant,
    stopped: &impl Fn() -> bool,
    idle: &mut impl FnMut(Duration) -> Result<(), String>,
) -> Result<bool, String> {
    while Instant::now() < deadline {
        if stopped() {
            return Ok(false);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        idle(left.min(IDLE_WAIT))?;
    }
    Ok(!stopped())
}

fn fail(cause: &str) -> ExitCode {
    eprintln!("{TOOL}: {cause}");
    ExitCode::FAILURE
}
