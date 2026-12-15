//! The caller-owned `WaitSet` serves event, periodic, and silence work on the calling thread.
#![cfg(test)]

mod support;
use support::sealed_send;

use core::time::Duration;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hypha_core::port::{
    PortError, TopicSpec,
    dispatch::{AttachmentId, MAX_REGISTRATIONS, StopReason},
};
use hypha_shm::waitset::{
    Answer, Call, Dispatcher, EventOutcome, Next, Pace, Progression, Trigger, WaitSet,
};
use hypha_shm::{Steady, Subscriber, Transport};
use hypha_testkit::unique_name;

const BUDGET: u32 = 64;

/// Counts what one run delivered, then stops the run after enough work.
struct CountingDispatcher {
    endpoints: Vec<(AttachmentId, Subscriber)>,
    data: Vec<Vec<u8>>,
    intervals: u64,
    stop_after_data: usize,
    stop_after_intervals: u64,
}

impl CountingDispatcher {
    fn new(stop_after_data: usize, stop_after_intervals: u64) -> Self {
        Self {
            endpoints: Vec::new(),
            data: Vec::new(),
            intervals: 0,
            stop_after_data,
            stop_after_intervals,
        }
    }

    fn own(&mut self, attachment: AttachmentId, endpoint: Subscriber) {
        self.endpoints.push((attachment, endpoint));
    }

    fn enough(&self) -> Progression {
        let data_done = self.stop_after_data > 0 && self.data.len() >= self.stop_after_data;
        let intervals_done =
            self.stop_after_intervals > 0 && self.intervals >= self.stop_after_intervals;
        if data_done || intervals_done {
            return Progression::Stop;
        }
        Progression::Continue
    }
}

impl Dispatcher for CountingDispatcher {
    fn on_event(&mut self, attachment: AttachmentId) -> EventOutcome {
        let Some(entry) = self.endpoints.iter_mut().find(|(id, _)| *id == attachment) else {
            return EventOutcome::Drained;
        };
        let received = match entry.1.try_receive() {
            Ok(Some(sample)) => sample,
            Ok(None) => return EventOutcome::Drained,
            Err(cause) => return EventOutcome::Fail(cause),
        };
        self.data.push(received.payload().to_vec());
        match self.enough() {
            Progression::Stop => EventOutcome::Stop,
            Progression::Fail(cause) => EventOutcome::Fail(cause),
            Progression::Continue => EventOutcome::MoreWork,
        }
    }

    fn on_interval(&mut self, _attachment: AttachmentId, _missed: u64) -> Progression {
        self.intervals = self.intervals.saturating_add(1);
        self.enough()
    }
}

#[test]
fn an_event_driven_subscription_delivers_queued_data_on_the_calling_thread() {
    let topic = format!("/{}", unique_name("waitset_event"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");

    let receiver = Transport::with_name(&unique_name("waitset_event_rx")).expect("rx");
    let sender = Transport::with_name(&unique_name("waitset_event_tx")).expect("tx");
    let publisher = sender.publish(&spec).expect("publish");
    let subscriber = receiver.subscribe(&spec).expect("subscribe");

    let mut waitset = receiver.waitset(&unique_name("waitset_event_ctl")).expect("waitset");
    let subscriber = subscriber;
    let listener = subscriber.open_listeners().expect("open a listener");
    let attachment = waitset.attach(listener, Trigger::Event).expect("attach");

    let mut loan = publisher.loan(4).expect("loan");
    loan.as_mut_bytes().copy_from_slice(b"scan");
    loan.send_frame(sealed_send::metadata(), 0).expect("send");

    let mut dispatcher = CountingDispatcher::new(1, 0);
    dispatcher.own(attachment, subscriber);
    let report = waitset.run(BUDGET, &mut dispatcher);

    assert_eq!(report.reason, StopReason::Requested);
    assert_eq!(dispatcher.data, vec![b"scan".to_vec()]);
}

#[test]
fn a_periodic_subscription_ticks_without_any_publisher() {
    let topic = format!("/{}", unique_name("waitset_periodic"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");

    let receiver = Transport::with_name(&unique_name("waitset_periodic_rx")).expect("rx");
    let subscriber = receiver.subscribe(&spec).expect("subscribe");

    let mut waitset = receiver.waitset(&unique_name("waitset_periodic_ctl")).expect("waitset");
    let subscriber = subscriber;
    let listener = subscriber.open_listeners().expect("open a listener");
    let attachment =
        waitset.attach(listener, Trigger::Periodic(Duration::from_millis(10))).expect("attach");

    let mut dispatcher = CountingDispatcher::new(0, 3);
    dispatcher.own(attachment, subscriber);
    let report = waitset.run(BUDGET, &mut dispatcher);

    assert_eq!(report.reason, StopReason::Requested);
    assert!(dispatcher.intervals >= 3, "the interval must tick without a publisher");
}

#[test]
fn a_stop_handle_ends_a_run_from_another_thread() {
    let topic = format!("/{}", unique_name("waitset_stop"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");

    let receiver = Transport::with_name(&unique_name("waitset_stop_rx")).expect("rx");
    let subscriber = receiver.subscribe(&spec).expect("subscribe");
    let mut waitset = receiver.waitset(&unique_name("waitset_stop_ctl")).expect("waitset");
    let subscriber = subscriber;
    let listener = subscriber.open_listeners().expect("open a listener");
    let attachment =
        waitset.attach(listener, Trigger::Periodic(Duration::from_millis(10))).expect("attach");

    let handle = waitset.stop_handle();
    let ticks = Arc::new(AtomicUsize::new(0));
    let stopper_ticks = Arc::clone(&ticks);
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        stopper_ticks.store(1, Ordering::SeqCst);
        handle.request_stop().expect("stop");
    });

    let mut dispatcher = CountingDispatcher::new(0, 0);
    dispatcher.own(attachment, subscriber);
    let report = waitset.run(BUDGET, &mut dispatcher);
    stopper.join().expect("join");

    assert_eq!(report.reason, StopReason::Requested);
    assert_eq!(ticks.load(Ordering::SeqCst), 1, "the stop came from the other thread");
}

#[test]
fn two_waitsets_run_on_two_application_threads() {
    let topic_a = format!("/{}", unique_name("waitset_pair_a"));
    let topic_b = format!("/{}", unique_name("waitset_pair_b"));

    let transport_a = Transport::with_name(&unique_name("waitset_pair_rx_a")).expect("rx a");
    let transport_b = Transport::with_name(&unique_name("waitset_pair_rx_b")).expect("rx b");
    let subscriber_a = transport_a
        .subscribe(&TopicSpec::new(&topic_a).with_type("hypha_test/Data"))
        .expect("sub a");
    let subscriber_b = transport_b
        .subscribe(&TopicSpec::new(&topic_b).with_type("hypha_test/Data"))
        .expect("sub b");

    let mut waitset_a = transport_a.waitset(&unique_name("waitset_pair_ctl_a")).expect("ws a");
    let mut waitset_b = transport_b.waitset(&unique_name("waitset_pair_ctl_b")).expect("ws b");
    let subscriber_a = subscriber_a;
    let subscriber_b = subscriber_b;
    let listener_a = subscriber_a.open_listeners().expect("open a listener");
    let listener_b = subscriber_b.open_listeners().expect("open a listener");
    let attachment_a =
        waitset_a.attach(listener_a, Trigger::Periodic(Duration::from_millis(10))).expect("a");
    let attachment_b =
        waitset_b.attach(listener_b, Trigger::Periodic(Duration::from_millis(10))).expect("b");

    let worker = std::thread::spawn(move || {
        let mut dispatcher = CountingDispatcher::new(0, 2);
        dispatcher.own(attachment_b, subscriber_b);
        let report = waitset_b.run(BUDGET, &mut dispatcher);
        (report.reason, dispatcher.intervals)
    });

    let mut dispatcher = CountingDispatcher::new(0, 2);
    dispatcher.own(attachment_a, subscriber_a);
    let report_a = waitset_a.run(BUDGET, &mut dispatcher);
    let (reason_b, intervals_b) = worker.join().expect("join");

    assert_eq!(report_a.reason, StopReason::Requested);
    assert_eq!(reason_b, StopReason::Requested);
    assert!(dispatcher.intervals >= 2);
    assert!(intervals_b >= 2);
}

/// Count the threads of this process through the operating system.
///
/// Process-global: needs one process per test, as nextest gives.
fn thread_count() -> usize {
    let pid = std::process::id();
    let output =
        std::process::Command::new("ps").args(["-M", &pid.to_string()]).output().expect("ps -M");
    String::from_utf8_lossy(&output.stdout).lines().count().saturating_sub(1)
}

#[test]
fn the_caller_owned_path_adds_no_thread() {
    let topic = format!("/{}", unique_name("waitset_nothread"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");

    let before = thread_count();
    let receiver = Transport::with_name(&unique_name("waitset_nothread_rx")).expect("rx");
    let subscriber = receiver.subscribe(&spec).expect("subscribe");
    let mut waitset = receiver.waitset(&unique_name("waitset_nothread_ctl")).expect("waitset");
    let subscriber = subscriber;
    let listener = subscriber.open_listeners().expect("open a listener");
    waitset.attach(listener, Trigger::Event).expect("attach");
    let after = thread_count();

    println!("M1 threads: before={before} after={after}");
    assert_eq!(after, before, "the caller-owned path must create no thread");
}

/// A bounded run takes one dispatch turn even when its limit passed before the first one.
#[test]
fn a_bounded_run_takes_one_turn_even_when_its_limit_passed_during_setup() {
    let topic = format!("/{}", unique_name("waitset_one_turn"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");

    let receiver = Transport::with_name(&unique_name("waitset_one_turn_rx")).expect("rx");
    let sender = Transport::with_name(&unique_name("waitset_one_turn_tx")).expect("tx");
    let publisher = sender.publish(&spec).expect("publish");
    let subscriber = receiver.subscribe(&spec).expect("subscribe");

    let mut waitset = receiver.waitset(&unique_name("waitset_one_turn_ctl")).expect("waitset");
    let listener = subscriber.open_listeners().expect("open a listener");
    let attachment = waitset.attach(listener, Trigger::Event).expect("attach");

    let mut loan = publisher.loan(4).expect("loan");
    loan.as_mut_bytes().copy_from_slice(b"scan");
    loan.send_frame(sealed_send::metadata(), 0).expect("send");

    let mut dispatcher = CountingDispatcher::new(0, 0);
    dispatcher.own(attachment, subscriber);
    // One nanosecond has passed before the run first looks at its deadline.
    let report = waitset.run_for(BUDGET, Duration::from_nanos(1), &mut dispatcher);

    assert_eq!(report.reason, StopReason::Deadline);
    assert_eq!(dispatcher.data, vec![b"scan".to_vec()], "the queued sample was not served");
}

/// A dispatcher with no work whose tick ends the run as `ending` says.
struct EndingTick {
    ending: Progression,
}

impl Dispatcher for EndingTick {
    fn on_event(&mut self, _attachment: AttachmentId) -> EventOutcome {
        EventOutcome::Drained
    }

    fn on_interval(&mut self, _attachment: AttachmentId, _missed: u64) -> Progression {
        Progression::Continue
    }

    fn on_tick(&mut self) -> Progression {
        self.ending
    }
}

/// The tick after a turn can end the run, as a stop or as a failure of the attachment-less
/// tick: the report says which.
#[test]
fn a_tick_that_ends_the_run_is_reported_after_its_turn() {
    let topic = format!("/{}", unique_name("waitset_tick"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");
    let receiver = Transport::with_name(&unique_name("waitset_tick_rx")).expect("rx");
    let subscriber = receiver.subscribe(&spec).expect("subscribe");
    for (ending, reason, error) in [
        (Progression::Stop, StopReason::Requested, None),
        (
            Progression::Fail(PortError::InvalidState),
            StopReason::RuntimeFailed,
            Some(PortError::InvalidState),
        ),
    ] {
        let mut waitset = receiver.waitset(&unique_name("waitset_tick_ctl")).expect("waitset");
        let listener = subscriber.open_listeners().expect("open a listener");
        waitset.attach(listener, Trigger::Event).expect("attach");
        let report = waitset.run(BUDGET, &mut EndingTick { ending });
        assert_eq!((report.reason, report.error), (reason, error), "{ending:?}");
    }
}

/// A registration without a listener cannot wait for an event, and the table is bounded.
#[test]
fn a_waitset_refuses_an_event_without_a_listener_and_a_full_table() {
    let receiver = Transport::with_name(&unique_name("waitset_limit_rx")).expect("rx");
    let mut waitset = receiver.waitset(&unique_name("waitset_limit_ctl")).expect("waitset");
    assert_eq!(waitset.attach(Vec::new(), Trigger::Event), Err(PortError::InvalidTopic));
    let mut ids = Vec::new();
    for _ in 0..MAX_REGISTRATIONS {
        let period = Trigger::Periodic(Duration::from_secs(1));
        ids.push(waitset.attach(Vec::new(), period).expect("attach"));
    }
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), MAX_REGISTRATIONS, "every registration has an identifier of its own");
    let full = waitset.attach(Vec::new(), Trigger::Periodic(Duration::from_secs(1)));
    assert_eq!(full, Err(PortError::ResourceLimit));
    let first = ids.first().copied().expect("an identifier");
    waitset.detach(first).expect("detach");
    assert!(waitset.attach(Vec::new(), Trigger::Timed).is_ok(), "a detached place is free");
}

/// A stop handle outliving its `WaitSet` finds no socket to wake, and says so.
#[test]
fn a_stop_handle_of_a_dropped_waitset_is_disconnected() {
    let receiver = Transport::with_name(&unique_name("waitset_gone_rx")).expect("rx");
    let waitset = receiver.waitset(&unique_name("waitset_gone_ctl")).expect("waitset");
    let handle = waitset.stop_handle();
    assert_eq!(handle.request_stop(), Ok(()), "a live WaitSet is woken");
    drop(waitset);
    assert_eq!(handle.request_stop(), Err(PortError::Disconnected));
}

/// Takes the ring of `bell` at each event and stops after `rings` of them.
struct BellDisp {
    bell: hypha_shm::Bell,
    taken: usize,
    rings: usize,
}

impl Dispatcher for BellDisp {
    fn on_event(&mut self, _: AttachmentId) -> EventOutcome {
        self.taken = self.taken.saturating_add(usize::from(self.bell.take()));
        if self.taken >= self.rings { EventOutcome::Stop } else { EventOutcome::Drained }
    }

    fn on_interval(&mut self, _: AttachmentId, _: u64) -> Progression {
        Progression::Continue
    }
}

#[test]
fn a_ring_from_another_thread_ends_a_wait_and_rings_before_a_take_are_one() {
    let receiver = Transport::with_name(&unique_name("waitset_bell_rx")).expect("rx");
    let mut waitset = receiver.waitset(&unique_name("waitset_bell_ctl")).expect("waitset");
    let bell = waitset.bell();
    waitset.attach(vec![bell.listener()], Trigger::Event).expect("attach");
    let ringer = bell.clone();
    let ring = std::thread::spawn(move || ringer.ring().expect("ring"));
    let mut dispatcher = BellDisp { bell: bell.clone(), taken: 0, rings: 1 };
    let report = waitset.run(BUDGET, &mut dispatcher);
    ring.join().expect("join");
    assert_eq!((report.reason, dispatcher.taken), (StopReason::Requested, 1));

    // Rings before a take are one: the next run finds one.
    for _ in 0..3 {
        bell.ring().expect("ring");
    }
    let mut dispatcher = BellDisp { bell: bell.clone(), taken: 0, rings: 1 };
    let report = waitset.run(BUDGET, &mut dispatcher);
    assert_eq!((report.reason, dispatcher.taken), (StopReason::Requested, 1));
    assert!(!bell.take(), "the take left nothing");
}

#[test]
fn a_ring_after_the_waitset_is_gone_or_the_bell_is_closed_is_refused() {
    let receiver = Transport::with_name(&unique_name("waitset_bell_gone_rx")).expect("rx");
    let waitset = receiver.waitset(&unique_name("waitset_bell_gone_ctl")).expect("waitset");
    let (open, closed) = (waitset.bell(), waitset.bell());
    assert_eq!(open.ring(), Ok(()), "a live WaitSet is woken");
    closed.close();
    assert_eq!(closed.ring(), Err(PortError::Disconnected));
    assert!(!closed.take(), "a refused ring sets nothing");
    drop(waitset);
    assert_eq!(open.ring(), Err(PortError::Disconnected));
}

struct GraphWakeDisp {
    woke: Arc<AtomicUsize>,
    started: Option<Arc<std::sync::Barrier>>,
}

impl Dispatcher for GraphWakeDisp {
    fn on_event(&mut self, _: AttachmentId) -> EventOutcome {
        self.woke.fetch_add(1, Ordering::SeqCst);
        EventOutcome::Stop
    }

    fn on_interval(&mut self, _: AttachmentId, _: u64) -> Progression {
        Progression::Continue
    }

    fn next_deadline(&mut self, _: hypha_time::Time) -> Option<hypha_time::Time> {
        if let Some(barrier) = self.started.take() {
            barrier.wait();
        }
        None
    }
}

/// Detaching one of two graph listeners on a `WaitSet` keeps the remaining graph listener
/// waking on graph changes (#770).
#[test]
fn detaching_one_of_two_graph_listeners_keeps_waitset_waking() {
    let run = unique_name("graph_detach_two");
    let transport = Transport::with_name(&run).expect("transport");
    let mut waitset = transport.waitset("ctl").expect("waitset");

    let g1 = transport.graph_listener().expect("g1");
    let g2 = transport.graph_listener().expect("g2");
    let id1 = waitset.attach(vec![g1], Trigger::Wake).expect("attach 1");
    let _id2 = waitset.attach(vec![g2], Trigger::Wake).expect("attach 2");
    waitset.detach(id1).expect("detach 1");
    graph_event_wakes(&mut waitset, &run);
}

/// A graph listener attached after the last one detached watches the graph event again: a
/// publisher of another node wakes the `WaitSet`.
#[test]
fn a_graph_listener_attached_after_the_last_one_left_wakes_the_waitset() {
    let run = unique_name("graph_detach_all");
    let transport = Transport::with_name(&run).expect("transport");
    let mut waitset = transport.waitset("ctl").expect("waitset");
    let first = transport.graph_listener().expect("first");
    let id = waitset.attach(vec![first], Trigger::Wake).expect("attach");
    waitset.detach(id).expect("detach the last graph listener");
    let second = transport.graph_listener().expect("second");
    waitset.attach(vec![second], Trigger::Wake).expect("attach again");
    graph_event_wakes(&mut waitset, &run);
}

/// Run `waitset` while a node of another name makes a publisher: the graph event wakes it once.
fn graph_event_wakes(waitset: &mut WaitSet, run: &str) {
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let b_pub = Arc::clone(&barrier);
    let woke = Arc::new(AtomicUsize::new(0));
    let topic = format!("/{run}/trigger");
    let notifier_name = format!("{run}_notifier");
    let notifier = std::thread::spawn(move || {
        let other = Transport::with_name(&notifier_name).expect("other");
        b_pub.wait();
        let _pub = other.publish(&TopicSpec::new(&topic).with_type("hypha_test/Data")).expect("p");
    });

    let mut disp = GraphWakeDisp { woke: Arc::clone(&woke), started: Some(barrier) };
    let report = waitset.run_for(BUDGET, Duration::from_secs(5), &mut disp);
    notifier.join().expect("join");
    assert_eq!(report.reason, StopReason::Requested);
    assert_eq!(woke.load(Ordering::SeqCst), 1, "remaining graph listener woke the WaitSet");
}

/// Counts the turns of a run and the periodic calls of each, and stops after `turns` turns.
struct Turns {
    stop_after: u32,
    ticks: u32,
    intervals: Vec<u64>,
}

impl Dispatcher for Turns {
    fn on_event(&mut self, _attachment: AttachmentId) -> EventOutcome {
        EventOutcome::Drained
    }

    fn on_interval(&mut self, _attachment: AttachmentId, missed: u64) -> Progression {
        self.intervals.push(missed);
        Progression::Continue
    }

    fn on_tick(&mut self) -> Progression {
        self.ticks = self.ticks.saturating_add(1);
        if self.ticks >= self.stop_after { Progression::Stop } else { Progression::Continue }
    }
}

/// At the manual pace a run reads no clock and never enters the native wait: each turn ticks
/// every periodic registration once, whatever its period, and no tick is missed.
#[test]
fn a_manual_waitset_ticks_each_periodic_registration_once_a_turn_and_never_waits() {
    let steady = Steady::new(|| hypha_time::Time::ZERO);
    assert_eq!(format!("{steady:?}"), "Steady", "a source prints its name, not its closure");
    let transport =
        Transport::with_clock(&unique_name("waitset_manual_rx"), steady, Pace::Manual).expect("rx");
    let mut waitset = transport.waitset("manual_ctl").expect("waitset");
    for period in [Duration::from_secs(3600), Duration::from_millis(1)] {
        waitset.attach(Vec::new(), Trigger::Periodic(period)).expect("attach");
    }
    let mut dispatcher = Turns { stop_after: 3, ticks: 0, intervals: Vec::new() };
    let report = waitset.run(BUDGET, &mut dispatcher);

    assert_eq!(report.reason, StopReason::Requested);
    assert_eq!(dispatcher.intervals, vec![0; 6], "two registrations, three turns, none missed");
    assert_eq!(transport.native_waits(), 0, "a manual run entered the native wait");
    let limited = waitset.run_for(BUDGET, Duration::from_secs(1), &mut dispatcher);
    assert_eq!(limited.error, Some(PortError::InvalidState), "a limit is time, and there is none");
}

/// At the host pace the count follows the native waits a run enters: one that has nothing
/// to do waits for a ring until another thread stops it.
#[test]
fn a_host_waitset_counts_the_native_wait_it_enters() {
    let transport = Transport::with_name(&unique_name("waitset_host_rx")).expect("rx");
    let mut waitset = transport.waitset("host_ctl").expect("waitset");
    let stop = waitset.stop_handle();
    let mut dispatcher = Turns { stop_after: u32::MAX, ticks: 0, intervals: Vec::new() };
    let report = std::thread::scope(|scope| {
        scope.spawn(|| {
            while transport.native_waits() == 0 {
                std::thread::yield_now();
            }
            stop.request_stop().expect("stop");
        });
        waitset.run(BUDGET, &mut dispatcher)
    });
    assert_eq!(report.reason, StopReason::Requested);
    assert!(transport.native_waits() >= 1);
}

/// A `Wake` registration attached to an open run starts idle, as one attached before the run
/// does: only a notification calls it. An event registration attached with it is called at
/// the next turn.
#[test]
fn a_wake_registration_attached_to_an_open_run_starts_idle() {
    let steady = Steady::new(|| hypha_time::Time::ZERO);
    let name = unique_name("waitset_open_run");
    let transport = Transport::with_clock(&name, steady, Pace::Manual).expect("transport");
    let spec = TopicSpec::new(&format!("/{name}")).with_type("hypha_test/Data");
    let (idle, eager) = (
        transport.subscribe(&spec).expect("a subscriber"),
        transport.subscribe(&spec).expect("another subscriber"),
    );
    let mut waitset = transport.waitset("open_run_ctl").expect("waitset");
    let mut run = waitset.start_run(BUDGET, None);
    let woken = waitset.attach(idle.open_listeners().expect("listeners"), Trigger::Wake);
    let evented = waitset.attach(eager.open_listeners().expect("listeners"), Trigger::Event);
    let (woken, evented) = (woken.expect("attach"), evented.expect("attach"));
    let mut called = Vec::new();
    let report = loop {
        let answer = match run.next(&waitset, |_| None) {
            Next::Call(Call::Event(id)) => {
                called.push(id);
                Answer::Event(EventOutcome::Drained)
            }
            Next::Call(Call::Tick) => Answer::Progress(Progression::Stop),
            Next::Call(_) => Answer::Progress(Progression::Continue),
            Next::End(report) => break report,
        };
        if let Some(report) = run.answer(answer) {
            break report;
        }
    };
    assert_eq!(waitset.end_run(report).reason, StopReason::Requested);
    assert_eq!(called, [evented], "the registration of {woken:?} waits for a notification");
}
