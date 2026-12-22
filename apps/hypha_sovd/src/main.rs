//! `hypha_sovd`: the SOVD diagnostics server of one host and domain (#822).
//!
//! The main thread reads the `~/state` of every node from the bus and judges its faults once
//! per report; a `tiny_http` thread answers technicians. Usage:
//! `hypha_sovd --state-dir DIR [--address 127.0.0.1:8080]`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hypha_sdk::host_usage::{HostSampler, space};
use hypha_sdk::log::Level;
use hypha_sdk::message::DecodeOwned as _;
use hypha_sdk::msgs::hypha_msgs::NodeState;
use hypha_sdk::proc_usage::{ProcSampler, started_after_boot};
use hypha_sdk::reflect::{MessageSchema, read_tree};
use hypha_sdk::{
    BusNode, NodeInfo, RawSubscriber, ReceivedSample, StreamFollower, StreamListings,
    StreamSelector, SubscriberOptions, TopicInfo, WaitSet,
};
use hypha_sovd::api;
use hypha_sovd::data::data_reply;
use hypha_sovd::fault::Stamp;
use hypha_sovd::json::from_value;
use hypha_sovd::memory::Memory;
use hypha_sovd::observe::{failing_of, node_dead};
use hypha_sovd::parameters::NodeParameters;
use hypha_sovd::server::{self, OWN_APP, ReadAnswer, Shared};
use hypha_sovd::system::{App, Host, Report, Types, runs, topics_of};
use hypha_sovd::version::build_id;

/// How often dead and silent nodes are judged, and the memory written when due.
const TICK: Duration = Duration::from_secs(1);
/// The longest the main thread sleeps while the bus is quiet.
const IDLE_WAIT: Duration = Duration::from_millis(200);

fn main() -> ExitCode {
    let (address, state_dir) = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!(
                "hypha_sovd: {message}\nusage: hypha_sovd --state-dir DIR [--address HOST:PORT]"
            );
            return ExitCode::FAILURE;
        }
    };
    match run(&address, state_dir) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("hypha_sovd: {message}");
            ExitCode::FAILURE
        }
    }
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<(String, PathBuf), String> {
    let mut address = "127.0.0.1:8080".to_owned();
    let mut state_dir = None;
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--address" => address = value,
            "--state-dir" => state_dir = Some(PathBuf::from(value)),
            _ => return Err(format!("unknown argument '{flag}'")),
        }
    }
    Ok((address, state_dir.ok_or("--state-dir is required")?))
}

fn stamp(boot: u32) -> Stamp {
    let utc = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    Stamp {
        boot,
        since_boot_nanos: u64::try_from(hypha_sdk::clock::steady_now_nanos()).unwrap_or(0),
        utc_nanos: i64::try_from(utc.as_nanos()).unwrap_or(i64::MAX),
    }
}

fn read_line(path: &str) -> String {
    std::fs::read_to_string(path).map(|text| text.trim().to_owned()).unwrap_or_default()
}

fn run(address: &str, state_dir: PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(&state_dir).map_err(|e| format!("{}: {e}", state_dir.display()))?;
    let host = read_line("/proc/sys/kernel/hostname");
    let host = if host.is_empty() { "host".to_owned() } else { host };
    let boot_id = read_line("/proc/sys/kernel/random/boot_id");
    let shared = Shared::open(host, Memory::new(&state_dir), &boot_id, stamp(0));
    let boot = shared.boot();
    let http = Arc::new(tiny_http::Server::http(address).map_err(|e| format!("{address}: {e}"))?);
    let serving = {
        let (http, shared) = (Arc::clone(&http), Arc::clone(&shared));
        std::thread::Builder::new()
            .name("sovd-http".into())
            .spawn(move || server::serve(&http, &shared, stamp))
            .map_err(|e| format!("no HTTP thread: {e}"))?
    };
    {
        let state = shared.lock();
        server::log(
            Level::Info,
            format_args!(
                "serving http://{address}{} for host '{}': boot {boot}, {} faults remembered in {}",
                api::BASE,
                state.host.name,
                state.faults.records().count(),
                state_dir.display()
            ),
        );
    }
    let result = follow(&shared, boot, state_dir);
    http.unblock();
    let _ = serving.join();
    let mut state = shared.lock();
    shared.save_due(&mut state, true, stamp(boot));
    server::log(Level::Info, format_args!("stopped"));
    result
}

fn follow(shared: &Shared, boot: u32, state_dir: PathBuf) -> Result<(), String> {
    let bus = BusNode::new(OWN_APP)?;
    let state_hash = hypha_sdk::schema_hash_from_md5(NodeState::SCHEMA_HASH);
    let mut listings = StreamListings::new(&bus)?;
    let mut follower = StreamFollower::new(vec!["/*/state".into()], StreamSelector::default(), 4);
    let mut seen: BTreeMap<String, Report> = BTreeMap::new();
    let mut known = Known::new(state_dir);
    let mut next_tick = Instant::now();
    while bus.ok() {
        if let Some(listing) = listings.list_if_changed(&bus)? {
            if let Err(error) = follower.apply(&bus, &listing) {
                server::log(Level::Warn, format_args!("{error}"));
            }
            known.listing = listing;
        }
        while let Some(sample) = follower.next_sample()? {
            let (Some(identity), Some(bytes)) = (sample.identity(), sample.bytes()) else {
                continue;
            };
            let node = identity.topic.trim_start_matches('/').trim_end_matches("/state");
            if Some(identity.schema_hash) != state_hash || node.contains('/') {
                continue;
            }
            let Ok(state) = NodeState::decode_from(bytes) else { continue };
            let at = stamp(boot);
            shared.report(&mut shared.lock(), node, &failing_of(&state), at);
            let now = hypha_sdk::clock::steady_now_nanos();
            match seen.get_mut(node) {
                Some(report) => report.renew(state, now, at.utc_nanos),
                None => {
                    seen.insert(node.to_owned(), Report::new(state, now, at.utc_nanos));
                }
            }
        }
        if let Some((ticket, topic)) = shared.take_read() {
            shared.answer_read(ticket, read_topic(&bus, &known.listing, &topic));
        }
        if Instant::now() >= next_tick {
            next_tick += TICK;
            tick(&bus, shared, &mut seen, &mut known, boot)?;
        }
        follower.wait(&bus, IDLE_WAIT.min(next_tick.saturating_duration_since(Instant::now())))?;
    }
    Ok(())
}

/// The next sample of `topic`, decoded by its schema, waiting at most [`server::READ_WAIT`].
/// It subscribes for this read only, so a topic nobody asks for costs nothing.
fn read_topic(bus: &BusNode, listing: &[TopicInfo], topic: &str) -> ReadAnswer {
    let failed = |status, code, message: String| (status, api::error_body(code, &message));
    let Some(stream) = listing.iter().find(|s| s.name == topic && s.publishers > 0) else {
        return failed(404, "resource-not-found", format!("'{topic}' has no publisher"));
    };
    let schema = match bus.resolve_schema_hash_now(topic, stream.schema_hash) {
        Ok(Some(schema)) => schema,
        Ok(None) => {
            return failed(
                503,
                "service-unavailable",
                format!("the schema of '{topic}' is not known yet"),
            );
        }
        Err(error) => return failed(500, "internal-error", format!("{error:?}")),
    };
    let mut reflected = match MessageSchema::from_definition(&schema.data_type, &schema.definition)
    {
        Ok(reflected) => reflected,
        Err(error) => return failed(500, "internal-error", error),
    };
    let options = SubscriberOptions::default().keeping(1);
    let mut subscriber = match bus.subscribe_raw_stream(topic, stream.schema_hash, options) {
        Ok(subscriber) => subscriber,
        Err(error) => return failed(503, "service-unavailable", error.to_string()),
    };
    match next_sample(bus, &mut subscriber) {
        Ok(Some(sample)) => match sample
            .bytes()
            .map(|b| read_tree(&mut reflected, &schema.data_type, b))
        {
            Some(Ok(value)) => (200, data_reply(topic, &schema.data_type, from_value(&value))),
            Some(Err(error)) => failed(500, "internal-error", error),
            None => failed(500, "internal-error", format!("a sample of '{topic}' has no bytes")),
        },
        Ok(None) => failed(
            503,
            "service-unavailable",
            format!("no sample of '{topic}' within {} ms", server::READ_WAIT.as_millis()),
        ),
        Err(error) => failed(500, "internal-error", error),
    }
}

/// The next sample of `subscriber`, waiting at most [`server::READ_WAIT`] on the node's
/// `WaitSet`; `None` when none came. The wake is detached again: the `WaitSet` is the node's
/// own and outlives this read.
fn next_sample(
    bus: &BusNode,
    subscriber: &mut RawSubscriber,
) -> Result<Option<ReceivedSample>, String> {
    let mut waitset = WaitSet::new(bus)?;
    let wake = waitset.attach_wake(&[subscriber])?;
    let deadline = Instant::now() + server::READ_WAIT;
    let sample = loop {
        match subscriber.try_receive() {
            Ok(Some(sample)) => break Ok(Some(sample)),
            Ok(None) => {}
            Err(error) => break Err(error.to_string()),
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break Ok(None);
        }
        // Another stream of the node may end the run: read again until the deadline.
        if let Some(error) = waitset.run_for(left).err() {
            break Err(error);
        }
    };
    waitset.detach(wake)?;
    sample
}

/// What the server learned of the system between two ticks.
struct Known {
    listing: Vec<TopicInfo>,
    types: Types,
    build_ids: BTreeMap<i32, String>,
    parameters: BTreeMap<i32, Result<Arc<NodeParameters>, String>>,
    processes: ProcSampler,
    host: HostSampler,
    state_dir: PathBuf,
}

impl Known {
    fn new(state_dir: PathBuf) -> Self {
        Self {
            listing: Vec::new(),
            types: Types::default(),
            build_ids: BTreeMap::new(),
            parameters: BTreeMap::new(),
            processes: ProcSampler::default(),
            host: HostSampler::default(),
            state_dir,
        }
    }

    /// Read the host, the load of the live processes of `registry` and the next types.
    fn sample(&mut self, bus: &BusNode, registry: &[NodeInfo], name: String) -> Host {
        let alive: Vec<i32> = registry.iter().filter(|n| n.is_alive).map(|n| n.pid).collect();
        self.build_ids.retain(|pid, _| alive.contains(pid));
        self.parameters.retain(|pid, _| alive.contains(pid));
        self.processes.sample(&alive, Instant::now());
        self.types.learn(&self.listing, |topic, hash| {
            bus.resolve_schema_hash_now(topic, hash).ok().flatten().map(|schema| schema.data_type)
        });
        Host {
            name,
            usage: self.host.sample(),
            shared_memory: space(Path::new("/dev/shm")),
            disk: space(&self.state_dir),
        }
    }

    /// The app of a node of the registry, without its health.
    fn app(&mut self, node: &NodeInfo, host: &Host) -> App {
        let mut app = App {
            executable: node.executable.clone(),
            online: node.is_alive,
            pid: node.pid,
            topics: topics_of(&node.name, &self.listing, |topic, hash| self.types.get(topic, hash)),
            ..App::remembered(node.name.clone())
        };
        if node.is_alive && runs(node.pid, &node.executable) {
            let path = PathBuf::from(format!("/proc/{}/exe", node.pid));
            self.build_ids
                .entry(node.pid)
                .or_insert_with(|| build_id(&path).unwrap_or_default())
                .clone_into(&mut app.build_id);
            app.usage = self.processes.usage(node.pid);
            app.uptime = host
                .usage
                .uptime
                .zip(started_after_boot(node.pid))
                .and_then(|(host, started)| host.checked_sub(started));
            let read = || parameters_of(node, app.uptime);
            app.parameters = self.parameters.entry(node.pid).or_insert_with(read).clone();
        } else if node.is_alive {
            app.parameters = Err("the server does not see the process of the node".to_owned());
        }
        app
    }
}

/// The parameters of `node`, a process that runs for `uptime`; why there are none is logged.
fn parameters_of(node: &NodeInfo, uptime: Option<Duration>) -> Result<Arc<NodeParameters>, String> {
    let read = || {
        if !cfg!(target_os = "linux") {
            return Err("only Linux tells which file a node was started with".to_owned());
        }
        let uptime = uptime.ok_or("the server cannot read when the node started")?;
        NodeParameters::read(Path::new(&format!("/proc/{}", node.pid)), uptime).map(Arc::new)
    };
    read().inspect_err(|reason| {
        server::log(Level::Info, format_args!("app '{}' shows no parameters: {reason}", node.name));
    })
}

/// Judge the nodes that stopped reporting, update the host and the apps, and write the
/// memory when due. What it reads of the system it reads before it takes the state.
fn tick(
    bus: &BusNode,
    shared: &Shared,
    seen: &mut BTreeMap<String, Report>,
    known: &mut Known,
    boot: u32,
) -> Result<(), String> {
    let registry = bus.list_nodes()?;
    let name = shared.lock().host.name.clone();
    let host = known.sample(bus, &registry, name);
    let mut apps: BTreeMap<String, App> = BTreeMap::new();
    for node in
        registry.iter().filter(|n| !hypha_sdk::is_cli_node_name(&n.name) && n.name != OWN_APP)
    {
        // A name may have a dead process beside the live one: the live one is the app.
        if node.is_alive || !apps.contains_key(&node.name) {
            apps.insert(node.name.clone(), known.app(node, &host));
        }
    }
    let now = hypha_sdk::clock::steady_now_nanos();
    let at = stamp(boot);
    let mut state = shared.lock();
    for (name, report) in seen {
        let app = apps.entry(name.clone()).or_insert_with(|| App::remembered(name.clone()));
        if app.pid != 0 {
            report.of_process(app.pid);
        }
        app.silent = report.silent(app.online, now);
        app.health = report.health();
        if let Some(dead) = node_dead(app.online, now - report.last_report) {
            shared.report(&mut state, name, &[dead], at);
        }
    }
    for record in state.faults.records() {
        apps.entry(record.app.clone()).or_insert_with(|| App::remembered(record.app.clone()));
    }
    let apps: Vec<App> = apps.into_values().collect();
    for app in &apps {
        let was = state.apps.iter().find(|old| old.id == app.id).map(|old| old.online);
        match (was, app.online) {
            (None | Some(false), true) => server::log(
                Level::Info,
                format_args!("app '{}' is online: pid {}, {}", app.id, app.pid, app.executable),
            ),
            (Some(true), false) => {
                server::log(Level::Info, format_args!("app '{}' is offline", app.id));
            }
            _ => {}
        }
    }
    state.apps = apps;
    state.host = host;
    shared.save_due(&mut state, false, at);
    Ok(())
}
