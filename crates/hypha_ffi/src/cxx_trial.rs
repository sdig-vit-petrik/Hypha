//! Trial of #936: one slice of the node runtime through a bridge that the `cxx` crate
//! generates, in place of C functions. Behind the `cxx-trial` feature; nothing else of this
//! crate uses it.
//!
//! The slice: a node, one cycle with a bell, one typed input and one loaned output. A step is
//! pulled, as the C ABI pulls it: [`Runtime::next`] hands out the step, the calls on the
//! runtime read its input and lend its output, and [`Runtime::done`] gives it back. Every call
//! returns a [`bridge::Status`] value: no `Result` crosses, so C++ sees no exception.
//!
//! The functions below wrap `hypha_node::safe` and nothing else. The one thing the safe layer
//! cannot give is a slice that outlives the closure that borrowed it, which is what a C++
//! caller holds between two calls; `input` and `lend` are the only `unsafe`.

#![expect(unreachable_pub, reason = "the bridge macro declares its shared types `pub`")]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    reason = "the bridge macro puts the arguments of a call into one `unsafe` block"
)]
#![expect(
    clippy::unnecessary_box_returns,
    reason = "the bridge hands an opaque Rust type to C++ only as a rust::Box"
)]
#![expect(
    clippy::elidable_lifetime_names,
    reason = "a shared struct of the bridge that holds a slice names its lifetime"
)]

use std::sync::Arc;
use std::time::Duration;

use hypha_node::safe::{
    CycleId, Error, HyphaBell, HyphaInputSource, HyphaNode, Next, PublisherSettings,
    SubscriberIdentity, SubscriberSettings, Work, WorkKind, cycle_add_bell, cycle_bind_input,
    cycle_bind_output, cycle_commit, cycle_create, cycle_release, cycle_step_access, emission_lend,
    emission_return, emission_send, image_sample, input_source_create, input_source_release,
    last_error, node_create, node_default_waitset, node_destroy, payload_capacity, publish,
    subscribe_typed, waitset_done, waitset_next, waitset_request_stop,
};
use hypha_node::{HyphaCycleBindingOptions, HyphaCycleInputMode, HyphaCycleTime};

#[cxx::bridge(namespace = "hypha::trial::bridge")]
mod bridge {
    /// The result of every call: the status code of `HyphaStatus` (0 is `Ok`) and, for a
    /// refusal, the reason that the C ABI keeps for `hypha_last_error`.
    struct Status {
        code: i32,
        reason: String,
    }

    /// The time of a step, as `HyphaCycleTime` carries it.
    struct StepTime {
        scheduled_nanos: i64,
        callback_start_nanos: i64,
        capture_steady_nanos: i64,
        elapsed_nanos: i64,
        missed_periods: u64,
        has_elapsed: bool,
        at_deadline: bool,
        at_bell: bool,
        message_stamp_nanos: i64,
        message_stamp_valid: bool,
    }

    /// What `next` found.
    enum WorkKind {
        /// The run is over; `Work::end_status` says how.
        End,
        /// A step is open: read and lend, then `done`.
        Step,
    }

    /// One item of the run.
    struct Work {
        status: Status,
        kind: WorkKind,
        time: StepTime,
        end_status: i32,
    }

    /// The newest sample of an input, in place in shared memory.
    struct Input<'a> {
        status: Status,
        bytes: &'a [u8],
    }

    /// A loan of an output: `bytes` are the slot in shared memory, written in place.
    struct Lent<'a> {
        status: Status,
        token: u64,
        bytes: &'a mut [u8],
    }

    extern "Rust" {
        type Runtime;
        type Bell;

        fn runtime_new(name: &str) -> Box<Runtime>;
        fn open(self: &mut Runtime) -> Status;
        fn add_input(
            self: &mut Runtime,
            topic: &str,
            data_type: &str,
            md5: &str,
            definition: &str,
            depth: usize,
            index: &mut u32,
        ) -> Status;
        fn add_output(
            self: &mut Runtime,
            topic: &str,
            data_type: &str,
            md5: &str,
            definition: &str,
            max_payload: u64,
            index: &mut u32,
        ) -> Status;
        fn add_bell(self: &mut Runtime, silence_ms: u32) -> Status;
        fn bell(self: &Runtime) -> Box<Bell>;
        fn commit(self: &mut Runtime) -> Status;
        fn next(self: &mut Runtime, limit_nanos: u64) -> Work;
        unsafe fn input<'a>(self: &'a mut Runtime, index: u32) -> Input<'a>;
        unsafe fn lend<'a>(self: &'a mut Runtime, output: u32, capacity: usize) -> Lent<'a>;
        fn send(self: &mut Runtime, token: u64, len: usize) -> Status;
        fn give_back(self: &mut Runtime, token: u64) -> Status;
        fn done(self: &mut Runtime, code: i32) -> Status;
        fn stop(self: &mut Runtime) -> Status;

        fn ring(self: &Bell) -> Status;
    }
}

use bridge::{Input, Lent, Status, StepTime};

impl From<Result<(), Error>> for Status {
    fn from(result: Result<(), Error>) -> Self {
        match result {
            Ok(()) => Self { code: 0, reason: String::new() },
            Err(error) => Self::refused(error),
        }
    }
}

impl Status {
    fn refused(error: Error) -> Self {
        Self { code: error as i32, reason: last_error() }
    }
}

impl From<HyphaCycleTime> for StepTime {
    fn from(time: HyphaCycleTime) -> Self {
        Self {
            scheduled_nanos: time.scheduled_nanos,
            callback_start_nanos: time.callback_start_nanos,
            capture_steady_nanos: time.capture_steady_nanos,
            elapsed_nanos: time.elapsed_nanos,
            missed_periods: time.missed_periods,
            has_elapsed: time.has_elapsed,
            at_deadline: time.at_deadline,
            at_bell: time.at_bell,
            message_stamp_nanos: time.message_stamp_nanos,
            message_stamp_valid: time.message_stamp_valid,
        }
    }
}

/// A node with one triggered cycle. The C++ side owns it as a `rust::Box`.
pub(crate) struct Runtime {
    name: String,
    node: Option<Arc<HyphaNode>>,
    cycle: Option<CycleId>,
    /// The sources the cycle's inputs read; a cycle that binds one keeps its own share.
    #[expect(clippy::vec_box, reason = "`input_source_release` takes the box it gave out")]
    sources: Vec<Box<HyphaInputSource>>,
    bell: Option<HyphaBell>,
    /// The step the caller works on, from `next` to `done`.
    work: Option<Work>,
    /// Counts the steps handed out; the high half of a loan's token, so that the token of an
    /// earlier step names nothing in a later one.
    generation: u32,
}

/// The bell of the cycle, which a thread of the node's own rings. Empty before `add_bell`.
pub(crate) struct Bell {
    inner: Option<HyphaBell>,
}

fn runtime_new(name: &str) -> Box<Runtime> {
    Box::new(Runtime {
        name: name.to_owned(),
        node: None,
        cycle: None,
        sources: Vec::new(),
        bell: None,
        work: None,
        generation: 0,
    })
}

impl Runtime {
    /// Run `body` on the default `WaitSet` of the node and the cycle.
    fn with_cycle<R>(
        &self,
        body: impl FnOnce(&hypha_node::safe::HyphaWaitSet, CycleId) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let (Some(node), Some(cycle)) = (&self.node, self.cycle) else {
            return Err(Error::InvalidState);
        };
        let lease = node_default_waitset(node)?;
        body(lease.waitset()?, cycle)
    }

    fn open(&mut self) -> Status {
        let created = (|| {
            let node = node_create(crate::replay::source(), &self.name, None, None)?;
            let cycle = {
                let lease = node_default_waitset(&node)?;
                cycle_create(lease.waitset()?, &self.name, 0)?
            };
            Ok::<_, Error>((node, cycle))
        })();
        match created {
            Ok((node, cycle)) => {
                self.node = Some(node);
                self.cycle = Some(cycle);
                Status::from(Ok(()))
            }
            Err(error) => Status::refused(error),
        }
    }

    fn add_input(
        &mut self,
        topic: &str,
        data_type: &str,
        md5: &str,
        definition: &str,
        depth: usize,
        index: &mut u32,
    ) -> Status {
        let Some(node) = self.node.clone() else {
            return Status::refused(Error::InvalidState);
        };
        let identity = SubscriberIdentity { data_type, expected_md5: Some(md5), definition };
        let settings = SubscriberSettings { depth, no_publisher_warning_after_nanos: 0 };
        let bound = self.with_cycle(|set, cycle| {
            let subscriber = subscribe_typed(&node, topic, &identity, settings)?;
            let source = input_source_create(set, Some(subscriber)).map_err(|(error, _)| error)?;
            let options = HyphaCycleBindingOptions {
                mode: HyphaCycleInputMode::Latest,
                max_samples_per_iteration: 0,
                optional: false,
            };
            let bound = cycle_bind_input(set, cycle, &source, &options);
            Ok((source, bound))
        });
        match bound {
            Ok((source, Ok(bound))) => {
                self.sources.push(source);
                *index = bound;
                Status::from(Ok(()))
            }
            Ok((source, Err(error))) => {
                input_source_release(source);
                Status::refused(error)
            }
            Err(error) => Status::refused(error),
        }
    }

    fn add_output(
        &mut self,
        topic: &str,
        data_type: &str,
        md5: &str,
        definition: &str,
        max_payload: u64,
        index: &mut u32,
    ) -> Status {
        let Some(node) = self.node.clone() else {
            return Status::refused(Error::InvalidState);
        };
        let bound = self.with_cycle(|set, cycle| {
            let settings = PublisherSettings {
                latch: false,
                loaned_samples: 0,
                payload: payload_capacity(max_payload)?,
                initial_payload: 0,
            };
            let publisher = publish(&node, topic, data_type, md5, definition, settings)?;
            cycle_bind_output(set, cycle, Box::new(publisher), 1).map_err(|(error, _)| error)
        });
        match bound {
            Ok(bound) => {
                *index = bound;
                Status::from(Ok(()))
            }
            Err(error) => Status::refused(error),
        }
    }

    fn add_bell(&mut self, silence_ms: u32) -> Status {
        match self.with_cycle(|set, cycle| cycle_add_bell(set, cycle, silence_ms)) {
            Ok(bell) => {
                self.bell = Some(bell);
                Status::from(Ok(()))
            }
            Err(error) => Status::refused(error),
        }
    }

    fn bell(&self) -> Box<Bell> {
        Box::new(Bell { inner: self.bell.clone() })
    }

    fn commit(&mut self) -> Status {
        self.with_cycle(cycle_commit).into()
    }

    /// The next step of the run, or its end. `limit_nanos` bounds the wait.
    fn next(&mut self, limit_nanos: u64) -> bridge::Work {
        let ended = |status: Status, end_status| bridge::Work {
            status,
            kind: bridge::WorkKind::End,
            time: HyphaCycleTime::default().into(),
            end_status,
        };
        let (Some(node), None) = (&self.node, &self.work) else {
            return ended(Status::refused(Error::InvalidState), 0);
        };
        let next = node_default_waitset(node).and_then(|lease| {
            waitset_next(lease.waitset()?, Some(Duration::from_nanos(limit_nanos)))
        });
        match next {
            Err(error) => ended(Status::refused(error), 0),
            Ok(Next::End(report)) => ended(Status::from(Ok(())), report.status),
            Ok(Next::Work(work)) => {
                let WorkKind::Step { time, .. } = work.kind() else {
                    // Only a cycle is attached: any other item cannot occur; give it back.
                    let refused = Err(Error::InvalidState);
                    let given = node_default_waitset(node)
                        .and_then(|lease| waitset_done(lease.waitset()?, work, refused));
                    return ended(Status::refused(given.err().unwrap_or(Error::InvalidState)), 0);
                };
                self.work = Some(work);
                self.generation = self.generation.wrapping_add(1);
                bridge::Work {
                    status: Status::from(Ok(())),
                    kind: bridge::WorkKind::Step,
                    time: time.into(),
                    end_status: 0,
                }
            }
        }
    }

    /// The newest sample of the input `index`, in place.
    ///
    /// # Safety
    /// The caller reads `bytes` only until it gives the step back with `done`.
    unsafe fn input(&mut self, index: u32) -> Input<'_> {
        let read = self.with_cycle(|set, cycle| {
            cycle_step_access(set, cycle, |image, _| {
                image_sample(image, index, 0).map(|sample| sample.payload.raw_parts())
            })?
        });
        match read {
            Ok((bytes, len)) => Input {
                status: Status::from(Ok(())),
                // SAFETY: `raw_parts` of a sample of the open step: bytes read in place move
                // only between steps, and the caller of this function reads them before it
                // gives the step back.
                bytes: unsafe { std::slice::from_raw_parts(bytes, len) },
            },
            Err(error) => Input { status: Status::refused(error), bytes: &[] },
        }
    }

    /// A loan of `capacity` payload bytes of the output `output`.
    ///
    /// # Safety
    /// The caller writes `bytes` only until it sends or returns the loan with `token`, or
    /// gives the step back with `done`.
    unsafe fn lend(&mut self, output: u32, capacity: usize) -> Lent<'_> {
        let slot = self.with_cycle(|set, cycle| {
            cycle_step_access(set, cycle, |_, emission| {
                emission_lend(emission, output, capacity)
                    .map(|(token, bytes)| (token, bytes.as_mut_ptr(), bytes.len()))
            })?
        });
        match slot {
            Ok((token, bytes, len)) => Lent {
                status: Status::from(Ok(())),
                token: u64::from(self.generation).rotate_left(32) | token,
                // SAFETY: the pointer and length come from `emission_lend` of this step. The
                // step's loan list owns the slot and moves it only to send or return it, and
                // the caller of this function writes through the slice only until then; the
                // list never touches the bytes.
                bytes: unsafe { std::slice::from_raw_parts_mut(bytes, len) },
            },
            Err(error) => Lent { status: Status::refused(error), token: 0, bytes: &mut [] },
        }
    }

    /// The loan of the step in `packed`, or `InvalidState` for one of another step.
    fn unpack(&self, packed: u64) -> Result<u64, Error> {
        let generation = u32::try_from(packed.rotate_left(32) & u64::from(u32::MAX));
        let current = self.work.is_some() && generation == Ok(self.generation);
        current.then_some(packed & u64::from(u32::MAX)).ok_or(Error::InvalidState)
    }

    fn send(&mut self, packed: u64, len: usize) -> Status {
        let sent = self.unpack(packed).and_then(|token| {
            self.with_cycle(|set, cycle| {
                cycle_step_access(set, cycle, |_, emission| emission_send(emission, token, len))?
            })
        });
        sent.into()
    }

    fn give_back(&mut self, packed: u64) -> Status {
        let returned = self.unpack(packed).and_then(|token| {
            self.with_cycle(|set, cycle| {
                cycle_step_access(set, cycle, |_, emission| emission_return(emission, token))?
            })
        });
        returned.into()
    }

    /// Ask the run to end: `next` hands out its end after the items it has.
    fn stop(&mut self) -> Status {
        self.with_cycle(|set, _| waitset_request_stop(set).map(drop)).into()
    }

    /// Give the step back: 0 goes on with the run, another code ends it as failed.
    fn done(&mut self, code: i32) -> Status {
        let (Some(work), Some(node)) = (self.work.take(), &self.node) else {
            return Status::refused(Error::InvalidState);
        };
        let result = match code {
            0 => Ok(()),
            code => Err(Error::from_status_code(code).unwrap_or(Error::Backend)),
        };
        node_default_waitset(node)
            .and_then(|lease| waitset_done(lease.waitset()?, work, result))
            .into()
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.work = None;
        let (Some(node), Some(cycle)) = (self.node.take(), self.cycle.take()) else {
            return;
        };
        if let Ok(lease) = node_default_waitset(&node)
            && let Ok(set) = lease.waitset()
        {
            cycle_release(set, cycle);
        }
        for source in self.sources.drain(..) {
            input_source_release(source);
        }
        node_destroy(&node);
    }
}

impl Bell {
    /// Ring: the cycle runs one step. Any thread; never blocks.
    fn ring(&self) -> Status {
        match &self.inner {
            Some(bell) => bell.ring().into(),
            None => Status::refused(Error::InvalidState),
        }
    }
}
