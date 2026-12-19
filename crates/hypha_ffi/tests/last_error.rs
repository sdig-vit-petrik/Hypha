#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! `hypha_last_error` carries the reason of the last refusal on the calling thread.

mod common;
use crate::common::{create_node, last_error, unique};

use std::ptr::{self, null, null_mut};

use hypha_ffi::*;

#[test]
fn a_commit_refused_for_its_schedule_records_the_reason_and_the_next_create_clears_it() {
    let node = create_node(&unique("last_error"));
    let mut waitset = ptr::null_mut();
    assert_eq!(unsafe { hypha_node_default_waitset(node, &raw mut waitset) }, HyphaStatus::Ok);
    let cycle = unsafe { common::cycle::create(waitset, "no_schedule", 0) };
    assert_eq!(last_error(), "");
    assert_eq!(unsafe { hypha_cycle_commit(cycle) }, HyphaStatus::InvalidArgument);
    assert_eq!(last_error(), "cycle 'no_schedule' is refused: it has neither a rate nor a trigger");

    // A too-small buffer reports the length and leaves the buffer alone.
    let mut small = [0x7f_u8; 4];
    let mut length = 0_usize;
    assert_eq!(
        unsafe { hypha_last_error(small.as_mut_ptr().cast(), small.len(), &raw mut length) },
        HyphaStatus::TooLarge
    );
    assert_eq!(length, last_error().len());
    assert_eq!(small, [0x7f; 4]);
    assert_eq!(
        unsafe { hypha_last_error(ptr::null_mut(), 0, ptr::null_mut()) },
        HyphaStatus::InvalidArgument
    );

    let next = unsafe { common::cycle::create(waitset, "next", 1_000_000) };
    assert_eq!(last_error(), "");
    assert!(!next.is_null());
    unsafe {
        hypha_cycle_destroy(cycle);
        hypha_cycle_destroy(next);
        hypha_node_destroy(node);
    }
}

#[test]
fn a_cycle_on_a_cli_tool_node_is_refused_with_the_reason() {
    let node_name = format!("_hyphacli_{}", unique("last_error_tool"));
    let node = create_node(&node_name);
    let mut waitset = ptr::null_mut();
    assert_eq!(unsafe { hypha_node_default_waitset(node, &raw mut waitset) }, HyphaStatus::Ok);
    let cycle = unsafe { common::cycle::create(waitset, "tool_cycle", 1_000_000) };
    assert_eq!(unsafe { hypha_cycle_commit(cycle) }, HyphaStatus::InvalidState);
    assert_eq!(
        last_error(),
        format!("cycle 'tool_cycle' is refused: the CLI tool node '{node_name}' runs no cycle")
    );
    unsafe {
        hypha_cycle_destroy(cycle);
        hypha_node_destroy(node);
    }
}

const INVALID: HyphaStatus = HyphaStatus::InvalidArgument;

/// A refused call for each wrapper family, each with only null or unknown arguments.
type Refusal = (&'static str, fn() -> HyphaStatus);

fn refusals() -> Vec<Refusal> {
    vec![
        ("config", || unsafe {
            hypha_config_unread_keys(null(), null(), 0, null_mut(), 0, &mut 0)
        }),
        ("node", || unsafe { hypha_node_name(null(), null_mut(), 0, &mut 0) }),
        ("graph", || unsafe { hypha_graph_snapshot(null(), &mut null_mut(), &mut 0, &mut 0) }),
        ("topic", || unsafe { hypha_topic_validate_public_name(null(), 3) }),
        ("publisher", || unsafe {
            let mut out = null_mut();
            hypha_publish(
                null_mut(),
                null(),
                0,
                null(),
                0,
                null(),
                0,
                null(),
                0,
                null(),
                &raw mut out,
            )
        }),
        ("subscriber", || unsafe { hypha_subscriber_topic(null(), null_mut(), 0, &mut 0) }),
        ("loan", || unsafe { hypha_loan_send(null_mut(), -1) }),
        ("waitset next", || unsafe { hypha_waitset_next(null_mut(), 0, &mut HyphaWork::none()) }),
        ("waitset timer", || unsafe { hypha_waitset_attach_timer(null_mut(), 1, &mut 0) }),
        ("waitset detach", || unsafe { hypha_waitset_detach(null_mut(), 0) }),
        ("waitset done", || unsafe { hypha_waitset_done(null_mut(), 1, 0) }),
        ("waitset stop", || unsafe { hypha_waitset_request_stop(null_mut()) }),
        ("cycle create", || unsafe {
            hypha_cycle_create(null_mut(), null(), 0, 0, &mut null_mut(), &mut 0)
        }),
        ("cycle commit", || unsafe { hypha_cycle_commit(null_mut()) }),
        ("cycle source", || unsafe {
            hypha_input_source_create(null_mut(), null_mut(), &mut null_mut())
        }),
        ("image", || unsafe { hypha_cycle_image_sample(0, 0, 0, null_mut()) }),
        ("emission", || unsafe { hypha_cycle_emission_commit(0) }),
        ("step cycle", || unsafe {
            let spec: HyphaStepInputSpec = std::mem::zeroed();
            hypha_step_cycle_bind_input(null_mut(), &raw const spec, &mut 0, &mut 0)
        }),
        ("step begin", || unsafe { hypha_step_cycle_begin(null_mut(), 0, &mut 0, &mut 0) }),
        ("log", || unsafe { hypha_log_module_register(null(), 3, &mut 0) }),
        ("param", || unsafe { hypha_param_validate_nonempty(null(), 3) }),
        ("number", || hypha_param_validate_number(1.0, 99, 0.0, 0.0)),
        ("clock", || hypha_clock_set_sim_time(-1)),
    ]
}

#[test]
fn a_refused_call_records_a_reason_and_the_next_successful_call_clears_it() {
    for (family, refused) in refusals() {
        // A reason planted by an earlier refusal must not survive a refusal that has its own.
        assert_eq!(unsafe { hypha_cycle_state(null(), null_mut(), null_mut(), 0) }, INVALID);
        let stale = last_error();
        assert_eq!(refused(), INVALID, "{family}");
        let reason = last_error();
        assert!(!reason.is_empty() && reason != stale, "{family}: reason {reason:?}");

        assert_eq!(unsafe { hypha_param_validate_nonempty(c"x".as_ptr(), 1) }, HyphaStatus::Ok);
        assert_eq!(last_error(), "", "{family}: a successful call clears the reason");
    }
}

#[test]
fn a_refusal_with_no_reason_of_its_own_names_the_call_and_the_status() {
    assert_eq!(unsafe { hypha_waitset_request_stop(null_mut()) }, INVALID);
    assert_eq!(last_error(), "hypha_waitset_request_stop refused the call with InvalidArgument");
    // A reason read twice stays: `hypha_last_error` neither clears nor records.
    assert_eq!(last_error(), "hypha_waitset_request_stop refused the call with InvalidArgument");
}

/// What a flag site needs: a node and a cycle of its `WaitSet`.
struct Env {
    node: *mut HyphaNode,
    cycle: *mut HyphaCycle,
}

/// The status of a call and the reason it left, read before the cleanup clears it.
type Seen = (HyphaStatus, String);

/// Read the reason, then run `cleanup`, which makes calls of its own.
fn seen(status: HyphaStatus, cleanup: impl FnOnce()) -> Seen {
    let reason = last_error();
    cleanup();
    (status, reason)
}

/// One place that takes a flag: it makes a call with the flag set to `value`.
struct FlagSite {
    name: &'static str,
    call: fn(&Env, u8) -> Seen,
}

fn step_cycle(triggered: u8) -> *mut HyphaStepCycle {
    let mut cycle = null_mut();
    let status = unsafe { hypha_step_cycle_create(null(), triggered, &raw mut cycle) };
    assert_eq!(status, HyphaStatus::Ok);
    cycle
}

fn destroy_step_cycle(cycle: *mut HyphaStepCycle) {
    unsafe { hypha_step_cycle_destroy(cycle) };
}

fn step_input_spec() -> HyphaStepInputSpec {
    HyphaStepInputSpec {
        options: HyphaCycleBindingOptions { mode: 0, max_samples_per_iteration: 1, optional: 0 },
        port_name: c"".as_ptr(),
        port_name_len: 0,
        from_param: 0,
        optional_topic: 0,
        unsupervised: 0,
    }
}

fn step_output_spec() -> HyphaStepOutputSpec {
    HyphaStepOutputSpec {
        max_messages_per_step: 1,
        port_name: c"".as_ptr(),
        port_name_len: 0,
        from_param: 0,
        optional_topic: 0,
    }
}

fn step_bind_input(spec: &HyphaStepInputSpec) -> Seen {
    let cycle = step_cycle(0);
    let status = unsafe { hypha_step_cycle_bind_input(cycle, spec, &mut 0, &mut 0) };
    seen(status, || destroy_step_cycle(cycle))
}

fn step_bind_output(spec: &HyphaStepOutputSpec) -> Seen {
    let cycle = step_cycle(0);
    let status = unsafe { hypha_step_cycle_bind_output(cycle, spec, &mut 0, &mut 0) };
    seen(status, || destroy_step_cycle(cycle))
}

fn bind_input(env: &Env, options: HyphaCycleBindingOptions) -> Seen {
    let mut waitset = null_mut();
    assert_eq!(unsafe { hypha_node_default_waitset(env.node, &raw mut waitset) }, HyphaStatus::Ok);
    let mut source = null_mut();
    let created = unsafe { hypha_input_source_create(waitset, null_mut(), &raw mut source) };
    assert_eq!(created, HyphaStatus::Ok);
    let status = unsafe { hypha_cycle_bind_input(env.cycle, source, &raw const options, &mut 0) };
    // A cycle keeps the source it binds, and a refused source stays the caller's.
    seen(status, || unsafe { hypha_input_source_destroy(source) })
}

fn supervision(env: &Env, flags: [u8; 3]) -> Seen {
    let request = HyphaInputSupervisionRequest {
        node: env.node,
        name: c"".as_ptr(),
        name_len: 0,
        unsupervised: flags[0],
        check_stagnation: flags[1],
        takes_topic: flags[2],
    };
    let mut result = HyphaInputSupervisionResult::default();
    let mut detail = [0_u8; 256];
    let status = unsafe {
        hypha_cycle_bind_input_supervision(
            env.cycle,
            0,
            &raw const request,
            &raw mut result,
            detail.as_mut_ptr().cast(),
            detail.len(),
            &mut 0,
        )
    };
    seen(status, || {})
}

fn deadline(armed: u8) -> Seen {
    let cycle = step_cycle(1);
    let (mut step, mut at_deadline) = (0, 0);
    let begun =
        unsafe { hypha_step_cycle_begin(cycle, 1_000, &raw mut step, &raw mut at_deadline) };
    assert_eq!(begun, HyphaStatus::Ok);
    let status = unsafe { hypha_cycle_emission_set_deadline(step, 2_000, armed) };
    seen(status, || {
        assert_eq!(unsafe { hypha_step_cycle_end(cycle, step, 0) }, HyphaStatus::Ok);
        destroy_step_cycle(cycle);
    })
}

fn publish(env: &Env, latch: u8) -> Seen {
    let topic = format!("/{}", unique("last_error_latch"));
    let options = HyphaPublisherOptions { latch, ..Default::default() };
    let mut publisher = null_mut();
    let status = unsafe {
        hypha_publish(
            env.node,
            topic.as_ptr().cast(),
            topic.len(),
            c"std_msgs/Counter".as_ptr(),
            16,
            c"d9d213e8c146065ec958333c617eb1a6".as_ptr(),
            32,
            c"".as_ptr(),
            0,
            &raw const options,
            &raw mut publisher,
        )
    };
    seen(status, || unsafe { hypha_publisher_destroy(publisher) })
}

const FLAG_SITES: &[FlagSite] = &[
    FlagSite {
        name: "cycle bind input optional",
        call: |env, value| {
            let options =
                HyphaCycleBindingOptions { mode: 0, max_samples_per_iteration: 1, optional: value };
            bind_input(env, options)
        },
    },
    FlagSite { name: "supervision unsupervised", call: |env, v| supervision(env, [v, 0, 0]) },
    FlagSite { name: "supervision check_stagnation", call: |env, v| supervision(env, [0, v, 0]) },
    FlagSite { name: "supervision takes_topic", call: |env, v| supervision(env, [0, 0, v]) },
    FlagSite {
        name: "cycle set_class_based",
        call: |env, value| seen(unsafe { hypha_cycle_set_class_based(env.cycle, value) }, || {}),
    },
    FlagSite {
        name: "step cycle create triggered",
        call: |_, value| {
            let mut cycle = null_mut();
            let status = unsafe { hypha_step_cycle_create(null(), value, &raw mut cycle) };
            seen(status, || {
                if !cycle.is_null() {
                    destroy_step_cycle(cycle);
                }
            })
        },
    },
    FlagSite {
        name: "step bind input options.optional",
        call: |_, value| {
            let mut spec = step_input_spec();
            spec.options.optional = value;
            step_bind_input(&spec)
        },
    },
    FlagSite {
        name: "step bind input from_param",
        call: |_, v| step_bind_input(&HyphaStepInputSpec { from_param: v, ..step_input_spec() }),
    },
    FlagSite {
        name: "step bind input optional_topic",
        call: |_, v| {
            step_bind_input(&HyphaStepInputSpec { optional_topic: v, ..step_input_spec() })
        },
    },
    FlagSite {
        name: "step bind input unsupervised",
        call: |_, v| step_bind_input(&HyphaStepInputSpec { unsupervised: v, ..step_input_spec() }),
    },
    FlagSite {
        name: "step bind output from_param",
        call: |_, v| step_bind_output(&HyphaStepOutputSpec { from_param: v, ..step_output_spec() }),
    },
    FlagSite {
        name: "step bind output optional_topic",
        call: |_, v| {
            step_bind_output(&HyphaStepOutputSpec { optional_topic: v, ..step_output_spec() })
        },
    },
    FlagSite { name: "emission set_deadline armed", call: |_, value| deadline(value) },
    FlagSite { name: "publisher options.latch", call: publish },
];

#[test]
fn each_flag_site_refuses_two_and_accepts_zero_and_one() {
    let node = create_node(&unique("last_error_flags"));
    let mut waitset = null_mut();
    assert_eq!(unsafe { hypha_node_default_waitset(node, &raw mut waitset) }, HyphaStatus::Ok);
    let cycle = unsafe { common::cycle::create(waitset, "flags", 1_000_000) };
    let env = Env { node, cycle };
    for site in FLAG_SITES {
        let (status, reason) = (site.call)(&env, 2);
        assert_eq!(status, INVALID, "{}: a flag of 2", site.name);
        assert!(reason.ends_with(" is 2: a flag is 0 or 1"), "{}: {reason:?}", site.name);
        let (status, reason) = (site.call)(&env, 0);
        assert_eq!((status, reason.as_str()), (HyphaStatus::Ok, ""), "{}: a flag of 0", site.name);
        // A 1 passes the flag check; the site may still refuse it for a reason of its own.
        let (status, reason) = (site.call)(&env, 1);
        let message = format!("{}: a flag of 1 was refused as a flag ({status:?})", site.name);
        assert!(!reason.contains("a flag is 0 or 1"), "{message}");
    }
    unsafe {
        hypha_cycle_destroy(cycle);
        hypha_node_destroy(node);
    }
}
