//! `hypha_sovd`: the SOVD diagnostics server of one host and domain (#822).
//!
//! The main thread reads the `~/state` of every node from the bus and judges its faults once
//! per report; [`server::serve`] answers technicians on threads of its own. Usage:
//! `hypha_sovd --state-dir DIR [--address 127.0.0.1:8080]`.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hypha_sdk::host_usage::{HostSampler, space};
use hypha_sdk::log::{Level, LogFiles};
use hypha_sdk::message::DecodeOwned as _;
use hypha_sdk::msgs::hypha_msgs::NodeState;
use hypha_sdk::proc_usage::{ProcSampler, started_after_boot};
use hypha_sdk::reflect::{MessageSchema, read_tree};
use hypha_sdk::{
    BusNode, NodeInfo, RawSubscriber, ReceivedSample, RosTime, StreamFollower, StreamListings,
    StreamSelector, SubscriberOptions, TopicInfo, WaitSet,
};
use hypha_sovd::api::{self, RequestError};
use hypha_sovd::data::data_reply;
use hypha_sovd::fault::Stamp;
use hypha_sovd::json::from_value;
use hypha_sovd::logs::{self, KnownLogs, NoLogs};
use hypha_sovd::memory::Memory;
use hypha_sovd::observe::{failing_of, node_dead};
use hypha_sovd::parameters::{NoParameters, NodeParameters};
use hypha_sovd::server::{self, OWN_APP, ReadAnswer, Shared};
use hypha_sovd::system::{
    App, CLOCK_TOPIC, Host, Moment, ReplayTime, Report, Types, runs, topics_of,
};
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
    // A host whose clock was never set may read a time before 1970, which is written as 1970.
    let utc = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    Stamp {
        boot,
        since_boot_nanos: hypha_sdk::clock::steady_now_nanos().unsigned_abs(),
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
    let listener = TcpListener::bind(address).map_err(|e| format!("{address}: {e}"))?;
    {
        // It ends with the process, which waits for no client.
        let shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("sovd-http".into())
            .spawn(move || server::serve(&listener, &shared, stamp))
            .map_err(|e| format!("no HTTP thread: {e}"))?;
    }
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
            for streams in [&mut follower, &mut known.clock] {
                if let Err(error) = streams.apply(&bus, &listing) {
                    server::log(Level::Warn, format_args!("{error}"));
                }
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
            let now = known.replay.at(hypha_sdk::clock::steady_now_nanos());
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
    let stream = listing
        .iter()
        .find(|stream| stream.name == topic && stream.publishers > 0)
        .ok_or_else(|| RequestError::NoResource(format!("'{topic}' has no publisher")))?;
    let schema = bus
        .resolve_schema_hash_now(topic, stream.schema_hash)
        .map_err(|error| RequestError::Failed(error.to_string()))?
        .ok_or_else(|| {
            RequestError::Unavailable(format!("the schema of '{topic}' is not known yet"))
        })?;
    let mut reflected = MessageSchema::from_definition(&schema.data_type, &schema.definition)
        .map_err(RequestError::Failed)?;
    let options = SubscriberOptions::default().keeping(1);
    let mut subscriber = bus
        .subscribe_raw_stream(topic, stream.schema_hash, options)
        .map_err(|error| RequestError::Unavailable(error.to_string()))?;
    let sample =
        next_sample(bus, &mut subscriber).map_err(RequestError::Failed)?.ok_or_else(|| {
            let waited = server::READ_WAIT.as_millis();
            RequestError::Unavailable(format!("no sample of '{topic}' within {waited} ms"))
        })?;
    let bytes = sample
        .bytes()
        .ok_or_else(|| RequestError::Failed(format!("a sample of '{topic}' has no bytes")))?;
    let value =
        read_tree(&mut reflected, &schema.data_type, bytes).map_err(RequestError::Failed)?;
    Ok(data_reply(topic, &schema.data_type, from_value(&value)))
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
    /// `/clock`, read once a tick: the main loop does not wait on it.
    clock: StreamFollower,
    replay: ReplayTime,
    types: Types,
    /// By process id.
    processes: BTreeMap<i32, Process>,
    load: ProcSampler,
    host: HostSampler,
    logs: KnownLogs,
    state_dir: PathBuf,
}

/// What does not change while a process runs, read once.
struct Process {
    build_id: Option<String>,
    parameters: Result<Arc<NodeParameters>, NoParameters>,
    logs: Result<LogFiles, NoLogs>,
}

impl Known {
    fn new(state_dir: PathBuf) -> Self {
        Self {
            listing: Vec::new(),
            clock: StreamFollower::new(vec![CLOCK_TOPIC.into()], StreamSelector::default(), 1),
            replay: ReplayTime::default(),
            types: Types::default(),
            processes: BTreeMap::new(),
            load: ProcSampler::default(),
            host: HostSampler::default(),
            logs: KnownLogs::default(),
            state_dir,
        }
    }

    /// Read `/clock` and tell the time of this tick.
    fn now(&mut self) -> Result<Moment, String> {
        let steady = hypha_sdk::clock::steady_now_nanos();
        let mut clock = None;
        while let Some(sample) = self.clock.next_sample()? {
            let time = sample.bytes().and_then(RosTime::decode_clock).map(RosTime::as_nanos);
            clock = time.and_then(|nanos| i64::try_from(nanos).ok()).or(clock);
        }
        self.replay.tick(steady, clock);
        Ok(self.replay.at(steady))
    }

    /// Read the host, the load of the live processes of `registry` and the next types.
    fn sample(&mut self, bus: &BusNode, registry: &[NodeInfo], name: String) -> Host {
        let alive: Vec<i32> = registry.iter().filter(|n| n.is_alive).map(|n| n.pid).collect();
        self.processes.retain(|pid, _| alive.contains(pid));
        self.load.sample(&alive, Instant::now());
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
            pid: Some(node.pid),
            topics: topics_of(&node.name, &self.listing, |topic, hash| self.types.get(topic, hash)),
            ..App::remembered(node.name.clone())
        };
        if node.is_alive && runs(node.pid, &node.executable) {
            app.usage = self.load.usage(node.pid);
            app.uptime = host
                .usage
                .uptime
                .zip(started_after_boot(node.pid))
                .and_then(|(host, started)| host.checked_sub(started));
            let process =
                self.processes.entry(node.pid).or_insert_with(|| Process::read(node, app.uptime));
            app.build_id.clone_from(&process.build_id);
            app.parameters.clone_from(&process.parameters);
            app.logs.clone_from(&process.logs);
        } else if node.is_alive {
            app.parameters = Err(NoParameters::NotSeen);
            app.logs = Err(NoLogs::NoParameters(NoParameters::NotSeen));
        }
        app
    }
}

impl Process {
    /// The process of `node`, which runs for `uptime`. Why it shows no parameters or no log is
    /// logged.
    fn read(node: &NodeInfo, uptime: Option<Duration>) -> Self {
        let process = PathBuf::from(format!("/proc/{}", node.pid));
        let read = || {
            if !cfg!(target_os = "linux") {
                return Err(NoParameters::NotLinux);
            }
            let uptime = uptime.ok_or(NoParameters::NoStart)?;
            NodeParameters::read(&process, uptime).map(Arc::new)
        };
        let parameters = read();
        let logs = logs::files_of(&process, parameters.as_deref());
        let name = &node.name;
        if let Err(reason) = &parameters {
            server::log(
                Level::Info,
                format_args!("app '{name}' shows no parameters and no log: {reason}"),
            );
        } else if let Err(reason) = &logs {
            server::log(Level::Info, format_args!("app '{name}' shows no log: {reason}"));
        }
        Self { build_id: build_id(&process.join("exe")), parameters, logs }
    }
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
    let now = known.now()?;
    let at = stamp(boot);
    let mut state = shared.lock();
    for (name, report) in seen {
        let app = apps.entry(name.clone()).or_insert_with(|| App::remembered(name.clone()));
        if let Some(pid) = app.pid {
            report.of_process(pid);
        }
        app.health = report.health();
        let dead = node_dead(app.online, report.silent_nanos(now, app.on_replay_time()));
        app.silent = dead.is_some();
        if let Some(dead) = dead {
            shared.report(&mut state, name, &[dead], at);
        }
    }
    for record in state.faults.records() {
        apps.entry(record.app.clone()).or_insert_with(|| App::remembered(record.app.clone()));
    }
    let mut apps: Vec<App> = apps.into_values().collect();
    for app in &mut apps {
        known.logs.follow(app);
        let was = state.apps.iter().find(|old| old.id == app.id).map(|old| old.online);
        match (was, app.online, app.pid) {
            (None | Some(false), true, Some(pid)) => server::log(
                Level::Info,
                format_args!("app '{}' is online: pid {pid}, {}", app.id, app.executable),
            ),
            (Some(true), false, _) => {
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
