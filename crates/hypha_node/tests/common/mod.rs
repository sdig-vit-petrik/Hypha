//! The fixture of the runtime tests: a node on the test's bus domain, its `WaitSet`, its
//! ports, and cycles whose step is a closure ([`step::Step`]). A test calls these helpers
//! rather than the registration functions, so a changed signature is absorbed here once.

pub(crate) mod step;

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use hypha_node::cycle::{
    CycleHealth, HyphaCycleBindingOptions, HyphaCycleInputMode, HyphaInputSupervisionRequest,
    HyphaSupervisionLimits, InputState,
};
use hypha_node::safe::{
    self, CallbackAction, CycleId, CycleSnapshots, Error, HyphaInputSource, HyphaNode,
    HyphaPublisher, HyphaSubscriber, HyphaWaitSet, HyphaWaitSetRunReport, PayloadCapacity,
    PublisherSettings, SubscriberIdentity, SubscriberSettings, WaitSetLease,
};
use hypha_node::timeline::{CycleClock, HostClock, NodeSetup, TimeMode, Timeline, TimelineSource};

pub(crate) use step::{Log, Seen, Step, log, recording, run_pulled, tick};

pub(crate) const MS: u64 = 1_000_000;
pub(crate) const TYPE: &str = "std_msgs/Counter";
pub(crate) const MD5: &str = "d9d213e8c146065ec958333c617eb1a6";
/// The identity of `/clock` frames, `rosgraph_msgs/Clock`.
pub(crate) const CLOCK_MD5: &str = "a9c97c1d230cfc112e270351a944ee47";
/// How long [`run_until`] runs before it calls the wait a hang. Only a hang reaches it: a
/// loaded host may take seconds, and a tighter bound would test its speed (#64).
pub(crate) const HANG_LIMIT: Duration = Duration::from_secs(60);

/// The replay source with another host clock.
pub(crate) struct ReplayOn(pub(crate) &'static dyn HostClock);

impl TimelineSource for ReplayOn {
    fn mode(&self) -> Result<TimeMode, safe::Error> {
        hypha_replay::source().mode()
    }

    fn open(
        &self,
        mode: TimeMode,
        setup: &NodeSetup<'_>,
    ) -> Result<Box<dyn Timeline>, safe::Error> {
        hypha_replay::source().open(mode, setup)
    }

    fn host_clock(&self) -> &dyn HostClock {
        self.0
    }

    fn grid_clock(&self, cadence: hypha_time::Cadence) -> Result<Box<dyn CycleClock>, safe::Error> {
        hypha_replay::source().grid_clock(cadence)
    }

    fn driver_clock(
        &self,
        set: &safe::HyphaWaitSet,
        cycle: &hypha_node::cycle::Cycle,
        setup: &hypha_node::cycle::DriverSetup,
    ) -> Result<(Box<dyn CycleClock>, Duration), safe::Error> {
        hypha_replay::source().driver_clock(set, cycle, setup)
    }
}

/// Simulated time is process-wide: under `cargo test` the cases of this binary take turns.
static SERIAL: Mutex<()> = Mutex::new(());

/// The binary's turn: simulated time and the executor are process-wide.
pub(crate) fn turn() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One node of a test, destroyed with the fixture. It holds the binary's turn.
pub(crate) struct Bus {
    pub(crate) node: Arc<HyphaNode>,
    /// The node's name, as its progress reports carry it.
    pub(crate) name: String,
    /// Whether the test put the process on simulated time, which the drop ends.
    simulated: bool,
    /// Held by the first node of a test; a peer node shares its turn.
    _serial: Option<MutexGuard<'static, ()>>,
}

impl Bus {
    /// A node that the test made itself, such as one of an executor. The test holds the
    /// binary's turn.
    pub(crate) fn of(node: Arc<HyphaNode>) -> Self {
        let name = safe::node_name(&node).to_owned();
        Self { node, name, simulated: false, _serial: None }
    }

    /// A node on host time without a parameter file.
    pub(crate) fn new(label: &str) -> Self {
        Self::create(hypha_replay::source(), label, None, true, None)
    }

    /// A node on host time, created from `source`.
    pub(crate) fn on_source(label: &str, source: &'static dyn TimelineSource) -> Self {
        Self::create(source, label, None, true, None)
    }

    /// A second node of the same test, on host time.
    pub(crate) fn peer(label: &str) -> Self {
        Self::create(hypha_replay::source(), label, None, false, None)
    }

    /// A node on host time whose parameter file is `table`.
    pub(crate) fn with_parameters(label: &str, table: &str) -> Self {
        Self::create(hypha_replay::source(), label, Some(table), true, None)
    }

    /// A node created on simulated time, in the replay lockstep when `lockstep`: it reads
    /// `/clock`. The drop ends simulated time.
    pub(crate) fn on_clock_topic(label: &str, lockstep: bool) -> Self {
        Self::on_clock(label, lockstep, "")
    }

    /// [`Bus::on_clock_topic`] whose parameter file is `table`.
    pub(crate) fn on_clock(label: &str, lockstep: bool, table: &str) -> Self {
        let mut bus =
            Self::create(hypha_replay::source(), label, Some(table), true, Some(lockstep));
        bus.simulated = true;
        bus
    }

    /// A further node of the test in the replay lockstep, whose parameter file is `table`.
    pub(crate) fn lockstep_peer(label: &str, table: &str) -> Self {
        Self::create(hypha_replay::source(), label, Some(table), false, Some(true))
    }

    /// A node on host time whose clock the test then sets to `start_nanos` of simulated
    /// time, by hand.
    pub(crate) fn simulated(label: &str, start_nanos: i64) -> Self {
        let mut bus = Self::new(label);
        bus.simulate(start_nanos);
        bus
    }

    /// [`Bus::simulated`] whose parameter file is `table`.
    pub(crate) fn simulated_with(label: &str, start_nanos: i64, table: &str) -> Self {
        let mut bus = Self::with_parameters(label, table);
        bus.simulate(start_nanos);
        bus
    }

    /// Put the process on simulated time at `start_nanos`, until the drop.
    pub(crate) fn simulate(&mut self, start_nanos: i64) {
        safe::clock_enable_sim_time(0).expect("simulated time");
        self.simulated = true;
        set_clock(start_nanos);
    }

    /// A node; `first` takes the binary's turn, and `clock_topic` puts it on `/clock`, in
    /// the lockstep when true. The variables are set for the creation only.
    fn create(
        source: &'static dyn TimelineSource,
        label: &str,
        table: Option<&str>,
        first: bool,
        clock_topic: Option<bool>,
    ) -> Self {
        let serial = first.then(turn);
        let name = hypha_testkit::unique_name(label);
        let file = table.map(|text| {
            let path = std::env::temp_dir().join(format!("{name}.toml"));
            std::fs::write(&path, text).expect("the parameter file");
            path
        });
        let path = file.as_ref().map(|path| path.to_string_lossy().into_owned());
        if let Some(lockstep) = clock_topic {
            hypha_testkit::set_env("HYPHA_USE_SIM_TIME", "1");
            hypha_testkit::set_env("HYPHA_OPEN_LOOP", if lockstep { "0" } else { "1" });
        }
        let node = safe::node_create(source, &name, path.as_deref(), None);
        hypha_testkit::remove_env("HYPHA_USE_SIM_TIME");
        hypha_testkit::remove_env("HYPHA_OPEN_LOOP");
        if let Some(file) = file {
            std::fs::remove_file(file).unwrap_or_default();
        }
        let node = node.expect("a test node");
        Self { node, name, simulated: false, _serial: serial }
    }

    /// The node's `WaitSet`, lent until the lease drops.
    pub(crate) fn lease(&self) -> WaitSetLease<'_> {
        safe::node_default_waitset(&self.node).expect("the default WaitSet")
    }

    /// The turns the node's `WaitSet` has run.
    pub(crate) fn sweeps(&self) -> u64 {
        safe::waitset_turns(&self.node)
    }

    /// A publisher of `topic`, with a payload bound of `bound` bytes (zero: growable) and
    /// `loans` loans (zero: the default).
    pub(crate) fn publisher(&self, topic: &str, bound: usize, loans: u32) -> HyphaPublisher {
        let payload =
            if bound == 0 { PayloadCapacity::Growable } else { PayloadCapacity::Bounded(bound) };
        let settings =
            PublisherSettings { loaned_samples: loans, ..PublisherSettings::bounded_by(payload) };
        safe::publish(&self.node, topic, TYPE, MD5, "", settings).expect("a publisher")
    }

    /// A publisher of the framework topic `topic` of the message `(type, md5, definition)`.
    pub(crate) fn framework_publisher(
        &self,
        topic: &str,
        (data_type, md5, definition): (&str, &str, &str),
    ) -> HyphaPublisher {
        let settings = PublisherSettings::bounded_by(PayloadCapacity::Growable);
        safe::publish(&self.node, topic, data_type, md5, definition, settings)
            .expect("a framework publisher")
    }

    /// A subscriber of `topic`, or of every topic a `**` pattern matches, `depth` deep.
    pub(crate) fn subscriber(&self, topic: &str, depth: usize) -> Arc<HyphaSubscriber> {
        self.reader(topic, MD5, depth)
    }

    /// A subscriber of `topic` whose frames carry the identity `md5`, `depth` deep.
    pub(crate) fn reader(&self, topic: &str, md5: &str, depth: usize) -> Arc<HyphaSubscriber> {
        let identity =
            SubscriberIdentity { data_type: TYPE, expected_md5: Some(md5), definition: "" };
        let settings = SubscriberSettings { depth, no_publisher_warning_after_nanos: 0 };
        safe::subscribe_typed(&self.node, topic, &identity, settings).expect("a subscriber")
    }

    /// A fresh topic with its publisher and a subscriber `depth` deep.
    pub(crate) fn topic(&self, depth: usize) -> (String, HyphaPublisher, Arc<HyphaSubscriber>) {
        let topic = format!("/{}", hypha_testkit::unique_name("topic"));
        let publisher = self.publisher(&topic, 0, 0);
        (topic.clone(), publisher, self.subscriber(&topic, depth))
    }

    /// Attach the supervision of `port` to binding `index`: `(silence, stagnation)` are the
    /// checks the port declares, and it reads its topic from its table.
    pub(crate) fn supervise(
        &self,
        set: &HyphaWaitSet,
        cycle: &Cycle,
        index: u32,
        port: &str,
        checks: (bool, bool),
    ) -> Result<Option<HyphaSupervisionLimits>, (Error, String)> {
        supervise_port(&self.node, set, cycle.id, index, port, checks)
    }

    /// Make binding `index` of `cycle` a trigger read as the port `port`, whose table gives
    /// its silence limit.
    pub(crate) fn trigger(&self, set: &HyphaWaitSet, cycle: &Cycle, index: u32, port: &str) {
        self.supervise(set, cycle, index, port, (true, false)).expect("a silence limit");
        safe::cycle_set_trigger(set, cycle.id, index).expect("a trigger");
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        safe::node_destroy(&self.node);
        if self.simulated {
            safe::clock_disable_sim_time();
        }
    }
}

/// [`Bus::supervise`] for the node `node` and the cycle `cycle`.
pub(crate) fn supervise_port(
    node: &HyphaNode,
    set: &HyphaWaitSet,
    cycle: CycleId,
    index: u32,
    port: &str,
    checks: (bool, bool),
) -> Result<Option<HyphaSupervisionLimits>, (Error, String)> {
    let request = HyphaInputSupervisionRequest {
        unsupervised: !checks.0,
        check_stagnation: checks.1,
        takes_topic: true,
    };
    safe::cycle_bind_input_supervision(set, cycle, node, &request, port, index)
}

/// A parameter table with one input port `trigger_<ms>` per silence limit in `limits_ms`.
pub(crate) fn trigger_tables(limits_ms: &[u64]) -> String {
    limits_ms.iter().fold(String::new(), |mut text, ms| {
        writeln!(text, "[ports.inputs.trigger_{ms}]\nsilence_ms = {ms}").expect("a String");
        text
    })
}

/// Set the simulated clock.
pub(crate) fn set_clock(nanos: i64) {
    safe::clock_set_sim_time(nanos).expect("the simulated clock moves");
}

/// Send `bytes` as one frame.
pub(crate) fn send(publisher: &HyphaPublisher, bytes: &[u8]) {
    send_at(publisher, bytes, -1);
}

/// Send `bytes` as one frame stamped with framework time `stamp_nanos` (`-1`: the clock).
pub(crate) fn send_at(publisher: &HyphaPublisher, bytes: &[u8], stamp_nanos: i64) {
    let mut loan = safe::publisher_loan_frame(publisher, bytes.len()).expect("a loan");
    loan.payload_mut().expect("the loan's bytes").copy_from_slice(bytes);
    safe::loan_send(loan, stamp_nanos).expect("a send");
}

/// A publisher of `/clock`.
pub(crate) fn clock_publisher(bus: &Bus) -> HyphaPublisher {
    bus.framework_publisher("/clock", ("rosgraph_msgs/Clock", CLOCK_MD5, ""))
}

/// Publish `/clock` at `nanos`, as the ROS `secs` and `nsecs` pair.
pub(crate) fn publish_clock(clock: &HyphaPublisher, nanos: u64) {
    send_clock(clock, nanos, None);
}

/// [`publish_clock`] as the repeat of a sample: with its send time `sent_nanos`.
pub(crate) fn repeat_clock(clock: &HyphaPublisher, nanos: u64, sent_nanos: u64) {
    send_clock(clock, nanos, Some(sent_nanos));
}

fn send_clock(clock: &HyphaPublisher, nanos: u64, sent_nanos: Option<u64>) {
    let secs = u32::try_from(nanos / 1_000_000_000).expect("secs");
    let nsecs = u32::try_from(nanos % 1_000_000_000).expect("nsecs");
    let mut payload = secs.to_le_bytes().to_vec();
    payload.extend_from_slice(&nsecs.to_le_bytes());
    let mut loan = safe::publisher_loan_frame(clock, payload.len()).expect("a loan");
    loan.payload_mut().expect("the loan's bytes").copy_from_slice(&payload);
    if let Some(sent_nanos) = sent_nanos {
        loan.stand_since(sent_nanos);
    }
    safe::loan_send(loan, -1).expect("a send");
}

/// The next frame `subscriber` holds: its payload, and its transport and framework send
/// times; `None` when none is queued.
pub(crate) fn receive(subscriber: &HyphaSubscriber) -> Option<(Vec<u8>, u64, u64)> {
    let sample = safe::subscriber_receive(subscriber).expect("a receive")?;
    let payload = safe::sample_payload(&sample).expect("the payload").to_vec();
    let identity = safe::sample_identity(&sample).expect("the identity");
    Some((payload, identity.transport_sent_nanos, identity.framework_sent_nanos))
}

/// An input source of `set` over `subscriber`; `None` is an unwired input.
pub(crate) fn source(
    set: &HyphaWaitSet,
    subscriber: Option<Arc<HyphaSubscriber>>,
) -> HyphaInputSource {
    *safe::input_source_create(set, subscriber).map_err(|(error, _)| error).expect("a source")
}

/// The binding options of a required input in `mode` that takes `per_step` samples a step.
pub(crate) fn options(mode: HyphaCycleInputMode, per_step: usize) -> HyphaCycleBindingOptions {
    HyphaCycleBindingOptions { mode, max_samples_per_iteration: per_step, optional: false }
}

/// A cycle of a test: its id, the snapshots its binding views come from, and its steps.
pub(crate) struct Cycle {
    pub(crate) id: CycleId,
    snapshots: Arc<OnceLock<Arc<CycleSnapshots>>>,
    steps: Arc<AtomicU64>,
}

impl Cycle {
    /// The steps that ran.
    pub(crate) fn steps(&self) -> u64 {
        self.steps.load(Ordering::SeqCst)
    }

    fn snapshots(&self) -> &CycleSnapshots {
        self.snapshots.get().expect("the cycle's snapshots")
    }

    /// The cycle's health after its last step.
    pub(crate) fn health(&self) -> CycleHealth {
        safe::cycle_state(self.snapshots()).health
    }

    /// Binding `index` as the last finished step saw it.
    pub(crate) fn binding(&self, index: u32) -> InputState {
        self.try_binding(index).expect("a binding view")
    }

    pub(crate) fn try_binding(&self, index: u32) -> Result<InputState, Error> {
        safe::cycle_state(self.snapshots())
            .inputs
            .get(index as usize)
            .cloned()
            .ok_or(Error::InvalidArgument)
    }

    /// Bind `input` in `mode`, taking `per_step` samples a step.
    pub(crate) fn bind(
        &self,
        set: &HyphaWaitSet,
        input: &HyphaInputSource,
        mode: HyphaCycleInputMode,
        per_step: usize,
    ) -> Result<u32, Error> {
        self.bind_with(set, input, options(mode, per_step))
    }

    /// Bind `input` with `options`.
    pub(crate) fn bind_with(
        &self,
        set: &HyphaWaitSet,
        input: &HyphaInputSource,
        options: HyphaCycleBindingOptions,
    ) -> Result<u32, Error> {
        safe::cycle_bind_input(set, self.id, input, &options)
    }

    /// Bind `publisher` as an output of `messages` a step.
    pub(crate) fn output(&self, set: &HyphaWaitSet, publisher: HyphaPublisher, messages: u32) {
        safe::cycle_bind_output(set, self.id, Box::new(publisher), messages)
            .map_err(|(error, _)| error)
            .expect("an output");
    }

    /// Commit the cycle.
    pub(crate) fn commit(&self, set: &HyphaWaitSet) {
        safe::cycle_commit(set, self.id).expect("a commit");
    }
}

/// A cycle of `period_nanos` (zero: triggered) whose step continues.
pub(crate) fn cycle(set: &HyphaWaitSet, period_nanos: u64) -> Cycle {
    cycle_answering(set, period_nanos, |_| CallbackAction::Continue)
}

/// A cycle whose step gives `answer(step number)`.
pub(crate) fn cycle_answering(
    set: &HyphaWaitSet,
    period_nanos: u64,
    mut answer: impl FnMut(u64) -> CallbackAction + Send + 'static,
) -> Cycle {
    stepping(set, period_nanos, move |step| answer(step.number))
}

/// A cycle whose step runs `step`.
pub(crate) fn stepping(
    set: &HyphaWaitSet,
    period_nanos: u64,
    step: impl FnMut(&mut Step<'_, '_, '_, '_>) -> CallbackAction + Send + 'static,
) -> Cycle {
    let name = hypha_testkit::unique_name("cycle");
    try_stepping(set, &name, period_nanos, step).expect("a cycle")
}

/// A cycle called `name` whose step gives `answer(step number)`, or the refusal.
pub(crate) fn try_cycle(
    set: &HyphaWaitSet,
    name: &str,
    period_nanos: u64,
    mut answer: impl FnMut(u64) -> CallbackAction + Send + 'static,
) -> Result<Cycle, Error> {
    try_stepping(set, name, period_nanos, move |step| answer(step.number))
}

/// A cycle called `name` whose step runs `step`, or the refusal of its creation.
pub(crate) fn try_stepping(
    set: &HyphaWaitSet,
    name: &str,
    period_nanos: u64,
    step: impl FnMut(&mut Step<'_, '_, '_, '_>) -> CallbackAction + Send + 'static,
) -> Result<Cycle, Error> {
    let steps = Arc::new(AtomicU64::new(0));
    let id = safe::cycle_create(set, name, period_nanos)?;
    let snapshots = Arc::new(OnceLock::new());
    snapshots.get_or_init(|| safe::cycle_snapshots(set, id).expect("the snapshots of a cycle"));
    step::register_step(set, id, Arc::clone(&steps), step);
    Ok(Cycle { id, snapshots, steps })
}

/// Run `set` for `nanos` of host time.
pub(crate) fn run(set: &HyphaWaitSet, nanos: u64) -> HyphaWaitSetRunReport {
    step::run_pulled(set, Some(Duration::from_nanos(nanos)))
}

/// Run `set` for `nanos` and return the status of the run, zero when it went well.
pub(crate) fn run_status(set: &HyphaWaitSet, nanos: u64) -> i32 {
    run(set, nanos).status
}

/// Run `set` in 10 ms slices until `done` holds; false when only a hang would end it.
pub(crate) fn run_until(set: &HyphaWaitSet, mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while !done() {
        if began.elapsed() >= HANG_LIMIT {
            return false;
        }
        run(set, 10 * MS);
    }
    true
}
