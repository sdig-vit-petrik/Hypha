//! A step of a cycle on host time polls a server of the bus only when a request came or the
//! server holds one (#456). The test sets the wake flag as the `WaitSet` does.
#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "a failed setup is a test failure"
)]

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::CycleServices;
use crate::node::HyphaNode;
use crate::service::{ServiceDecl, client_call, service_client_create};
use crate::status::CallbackAction;

fn decl(name: &str) -> ServiceDecl<'_> {
    ServiceDecl {
        name,
        literal: true,
        type_name: "std_srvs/SetBool",
        md5: "09fb03525b03e7ea1fd3992bafd87e16",
        request_definition: "",
        response_definition: "",
        policy: None,
        timeout: Some(Duration::from_millis(300)),
    }
}

/// A cycle's server, its wake flag, and a client of the same service.
struct Rig {
    node: Arc<HyphaNode>,
    services: CycleServices,
    wake: Arc<std::sync::atomic::AtomicBool>,
    client: crate::service::HyphaClient,
}

fn rigged() -> Rig {
    let node =
        crate::node::node_create(&hypha_testkit::unique_name("wake"), None, None).expect("node");
    let name = format!("/{}", hypha_testkit::unique_name("wake_srv"));
    let mut services = CycleServices::default();
    services.add_server(&node, &decl(&name)).expect("server");
    let mut wakes = services.open_wakes().expect("wakes");
    assert_eq!(wakes.len(), 1);
    let wake = wakes.pop().expect("one wake").1;
    let client = service_client_create(&node, &decl(&name), false).expect("client");
    Rig { node, services, wake, client }
}

impl Rig {
    fn step(&mut self, cut: Option<i64>) {
        self.services.begin(0, cut, Some(&self.node.transport));
    }

    fn polls(&self) -> u32 {
        self.services.servers[0].polls
    }

    fn call(&self) {
        let done = |_: &crate::service::CallResult| CallbackAction::Continue;
        assert_eq!(
            client_call(&self.client, &[1], Box::new(done)),
            Ok(crate::service::CallStatus::Sent)
        );
    }
}

#[test]
fn a_step_with_no_request_makes_no_receive_call() {
    let mut rig = rigged();
    // The flag starts set: the first step reads what came before the run.
    rig.step(None);
    assert_eq!(rig.polls(), 1);
    for _ in 0..5 {
        rig.step(None);
    }
    assert_eq!(rig.polls(), 1, "a server with no request and no wake is not polled");
}

#[test]
fn a_request_is_read_in_the_first_step_after_its_wake() {
    let mut rig = rigged();
    rig.step(None);
    rig.call();
    rig.step(None);
    assert_eq!(rig.polls(), 1, "the request is not read before the wake says it came");
    assert!(rig.services.servers[0].queued.is_empty());
    rig.wake.store(true, Ordering::Release);
    rig.step(None);
    assert_eq!(rig.polls(), 2);
    assert_eq!(rig.services.servers[0].queued.len(), 1, "read in the step after the wake");
    assert!(!rig.wake.load(Ordering::Acquire), "a poll clears the wake");
}

#[test]
fn a_server_that_holds_a_request_is_polled_and_a_replay_step_always() {
    let mut rig = rigged();
    rig.step(None);
    rig.call();
    rig.wake.store(true, Ordering::Release);
    rig.step(None);
    assert_eq!(rig.polls(), 2);
    rig.step(None);
    assert_eq!(rig.polls(), 3, "a held request keeps the server polled, for its client may leave");
    let mut idle = rigged();
    idle.step(None);
    idle.step(Some(1));
    assert_eq!(idle.polls(), 2, "a replay step polls whatever the wake says");
}

type SharedCore = Arc<std::sync::Mutex<Option<Arc<crate::service::ServerCore>>>>;

/// A step handler that calls in its first step and stops once the server has received the
/// request. It never touches its image, time or emission.
struct CallThenStop {
    client: crate::service::HyphaClient,
    core: SharedCore,
    steps: Arc<std::sync::atomic::AtomicU32>,
}

impl crate::cycle::CycleStepHandler for CallThenStop {
    fn step(
        &mut self,
        _image: *const crate::cycle::HyphaCycleImage,
        _time: *const crate::cycle::HyphaCycleTime,
        _emission: *mut crate::cycle::HyphaCycleEmission,
    ) -> CallbackAction {
        if self.steps.fetch_add(1, Ordering::Relaxed) == 0 {
            let done = |_: &crate::service::CallResult| CallbackAction::Continue;
            let sent = client_call(&self.client, &[1], Box::new(done));
            assert_eq!(sent, Ok(crate::service::CallStatus::Sent));
        }
        let core = crate::locked(&self.core).clone();
        let received = core.and_then(|core| {
            core.with_port(|port| match port {
                crate::service::port::ServerPort::Bus(bus) => bus.counters().received,
                crate::service::port::ServerPort::Fed(_) => 0,
            })
        });
        if received == Some(1) { CallbackAction::Stop } else { CallbackAction::Continue }
    }
}

#[test]
fn a_committed_cycle_polls_its_server_only_for_the_wake_of_a_request() {
    let node =
        crate::node::node_create(&hypha_testkit::unique_name("wired"), None, None).expect("node");
    let name = format!("/{}", hypha_testkit::unique_name("wired_srv"));
    let client = service_client_create(&node, &decl(&name), false).expect("client");
    let steps = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let core = SharedCore::default();
    let handler = CallThenStop { client, core: Arc::clone(&core), steps: Arc::clone(&steps) };
    let lease = crate::waitset::node_default_waitset(&node).expect("waitset");
    let set = lease.waitset().expect("lent");
    let adopt = move |_: crate::cycle::CycleId, _: &Arc<crate::cycle::CycleSnapshots>| {
        Box::new(handler) as Box<dyn crate::cycle::CycleStepHandler>
    };
    let id = crate::cycle::cycle_create(set, "wired", 1_000_000, Some(adopt)).expect("cycle");
    crate::service::cycle_bind_server(set, id, &decl(&name)).expect("bind");
    crate::cycle::cycle_commit(set, id).expect("commit");
    let server = set.cycle(id).expect("cycle");
    *crate::locked(&core) =
        Some(Arc::clone(&server.step_ref().expect("step").services.servers[0].core));
    drop(server);
    // The hang guard only; the run ends when the server has received the request.
    crate::waitset::waitset_run(set, Some(Duration::from_secs(30))).expect("run");
    let seen = steps.load(Ordering::Relaxed);
    let server = set.cycle(id).expect("cycle");
    let step = server.step_ref().expect("step");
    let polls = step.services.servers[0].polls;
    assert_eq!(step.services.servers[0].queued.len(), 1, "the step after the wake read it");
    // The run's first step polls once, and a first-turn wake may add one; the request adds one.
    assert!((2..=3).contains(&polls), "polled {polls} times in {seen} steps");
}
