/* The C ABI for hypha. A callback sample lives only for its callback. */

#ifndef HYPHA_FFI_H
#define HYPHA_FFI_H

#define HYPHA_ABI_REVISION 44

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// Freshness verdict: the newest admitted sample is within the silence limit (for a latest
// binding with none retained, its held sample). A queued binding with no new sample is
// usable. The three verdict codes are those of the `hypha_msgs/RequiredInput` verdict.
#define HYPHA_CYCLE_VERDICT_USABLE 0

// Freshness verdict: no sample admitted since the binding was created.
#define HYPHA_CYCLE_VERDICT_NEVER_ARRIVED 1

// Freshness verdict: the newest admitted sample is older than the silence limit or stamped
// after the capture clock.
#define HYPHA_CYCLE_VERDICT_STALE 2

// The SDK default of `HyphaCycleBindingOptions::max_samples_per_iteration`.
#define HYPHA_DEFAULT_ARRIVALS_PER_STEP 8

// The port is a subscribing endpoint: its topic is in the `[ports.inputs.<name>]` table.
#define HYPHA_PORT_INPUT 0

// The port is a publishing endpoint: its topic is in the `[ports.outputs.<name>]` table.
#define HYPHA_PORT_OUTPUT 1

// The topic must be set and non-empty: the endpoint cannot be switched off.
#define HYPHA_PORT_TOPIC_REQUIRED 0

// An unset topic or `topic = ""` gives a disabled endpoint.
#define HYPHA_PORT_TOPIC_OPTIONAL 1

// `HyphaConfigValue::kind` of a boolean.
#define HYPHA_CONFIG_VALUE_BOOL 0

// `HyphaConfigValue::kind` of a whole number.
#define HYPHA_CONFIG_VALUE_INT 1

// `HyphaConfigValue::kind` of a number with a fraction.
#define HYPHA_CONFIG_VALUE_FLOAT 2

// `HyphaConfigValue::kind` of text.
#define HYPHA_CONFIG_VALUE_TEXT 3

// The SDK default of `HyphaSubscriberOptions::no_publisher_warning_after_nanos`; the
// ABI value zero disables the warning.
#define HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS 5000000000

// Why a run returned.
#define HYPHA_RUN_REASON_STOPPED 0

// Building the native attachments failed. No callback ran.
#define HYPHA_RUN_REASON_SETUP_FAILED 1

// The run failed after it started.
#define HYPHA_RUN_REASON_RUNTIME_FAILED 2

// A bounded run reached its time limit. The application asked for no stop.
#define HYPHA_RUN_REASON_DEADLINE 3

// A work item of a run: one sample of a subscription.
#define HYPHA_WORK_SAMPLE 1

// A work item of a run: one due period of a timer.
#define HYPHA_WORK_TIMER 2

// The run is over: `HyphaWork::report` tells how.
#define HYPHA_WORK_END 3

// A work item of a run: one step of a cycle.
#define HYPHA_WORK_STEP 4

// The exit code of a run that stopped as requested.
#define HYPHA_EXIT_CLEAN 0

// The exit code of a process whose arguments are wrong.
#define HYPHA_EXIT_USAGE 2

// The exit code of a run that failed, or of a start-up that failed for a reason other than
// the configuration. A supervisor may restart it.
#define HYPHA_EXIT_RUNTIME 70

// The exit code of a refused configuration. A restart cannot fix it.
#define HYPHA_EXIT_CONFIGURATION 78

// Set an input usable with the given payloads (`StepHarness::set`).
#define HYPHA_STEP_SET_USABLE 0

// Force an input stale (`StepHarness::setStale`).
#define HYPHA_STEP_SET_STALE 1

// Reset an input to never arrived with zero counters (`StepHarness::setNeverArrived`).
#define HYPHA_STEP_SET_NEVER_ARRIVED 2

// Force an input stagnant (`StepHarness::setStagnant(port, true)`).
#define HYPHA_STEP_SET_STAGNANT 3

// Clear forced stagnation (`StepHarness::setStagnant(port, false)`).
#define HYPHA_STEP_SET_NOT_STAGNANT 4

// What a call reports back.
//
// Only [`HyphaStatus::Ok`] means an output parameter was filled.
enum HyphaStatus
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : int32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  // The call succeeded.
  HYPHA_STATUS_OK = 0,
  // A pointer was null, or a length made no sense.
  HYPHA_STATUS_INVALID_ARGUMENT = 1,
  // The topic name was empty or refused.
  HYPHA_STATUS_INVALID_TOPIC = 2,
  // No buffer was free. The caller drops this message.
  HYPHA_STATUS_POOL_EXHAUSTED = 3,
  // The subscriber holds its maximum number of received samples.
  HYPHA_STATUS_BORROW_LIMIT = 8,
  // The requested buffer is larger than the transport carries.
  HYPHA_STATUS_TOO_LARGE = 4,
  // The endpoint is closed.
  HYPHA_STATUS_DISCONNECTED = 5,
  // The transport failed for a reason of its own.
  HYPHA_STATUS_BACKEND = 6,
  // A foreign callback threw, or returned this status. The call did nothing.
  HYPHA_STATUS_PANIC = 7,
  // The received-sample frame is not an hypha frame.
  HYPHA_STATUS_INVALID_FRAME = 9,
  // Owning receive and `WaitSet` dispatch were mixed on one subscriber.
  HYPHA_STATUS_INVALID_OPERATION = 10,
  // A required service, schema record, or capability was not available.
  HYPHA_STATUS_NOT_AVAILABLE = 11,
  // A schema record failed parsing, validation, or hash checking.
  HYPHA_STATUS_INVALID_SCHEMA = 12,
  // An operation was rejected because a fixed resource limit was reached.
  HYPHA_STATUS_RESOURCE_LIMIT = 13,
  // The frame CRC-32C does not match the sample header, payload and topic.
  HYPHA_STATUS_CORRUPT_PAYLOAD = 15,
  // The frame sequence was not newer than the last one from its publisher.
  HYPHA_STATUS_SEQUENCE_GAP = 16,
  // Static endpoint `QoS` does not match the topic service.
  HYPHA_STATUS_QOS_MISMATCH = 17,
  // Monotonic or simulation timeout elapsed.
  HYPHA_STATUS_TIMEOUT = 18,
  // Operation invoked in invalid state.
  HYPHA_STATUS_INVALID_STATE = 20,
  // A `/clock` sample went below the node's last one: a run of a `WaitSet` on simulated
  // time ends with it, whatever it dispatches (cycles, plain timers, plain
  // subscriptions); a command-line tool's node is exempt. The process restarts.
  HYPHA_STATUS_CLOCK_REWOUND = 22,
  // The application asked for its run to fail (`hypha_waitset_request_failure`).
  HYPHA_STATUS_APPLICATION_FAILED = 23,
  // The publisher's callers already hold all its loans (its loan count). Nothing was
  // taken from the pool: send or drop a held loan, then ask again.
  HYPHA_STATUS_LOAN_LIMIT = 24,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum HyphaStatus HyphaStatus;
#else
typedef int32_t HyphaStatus;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

// Which way a route carries data.
typedef enum HyphaFieldbusDirection {
  // From the fieldbus to a bus topic: the bridge publishes.
  HYPHA_FIELDBUS_DIRECTION_IN = 0,
  // From a bus topic to the fieldbus: the bridge subscribes.
  HYPHA_FIELDBUS_DIRECTION_OUT = 1,
} HyphaFieldbusDirection;

// The byte order of a dataset's multi-byte fields.
typedef enum HyphaFieldbusEndianness {
  // Most significant byte first.
  HYPHA_FIELDBUS_ENDIANNESS_BIG = 0,
  // Least significant byte first.
  HYPHA_FIELDBUS_ENDIANNESS_LITTLE = 1,
} HyphaFieldbusEndianness;

// The type of one parameter in a route's `[routes.endpoint]` table.
typedef enum HyphaFieldbusParamKind {
  // `string_value` / `string_value_len`.
  HYPHA_FIELDBUS_PARAM_KIND_STRING = 0,
  // `int_value`.
  HYPHA_FIELDBUS_PARAM_KIND_INTEGER = 1,
  // `float_value`.
  HYPHA_FIELDBUS_PARAM_KIND_FLOAT = 2,
  // `bool_value` (0 or 1).
  HYPHA_FIELDBUS_PARAM_KIND_BOOL = 3,
} HyphaFieldbusParamKind;

// The container type of a dataset field.
typedef enum HyphaFieldbusScalar {
  // One byte, 0 false.
  HYPHA_FIELDBUS_SCALAR_BOOL = 0,
  // `uint8_t`.
  HYPHA_FIELDBUS_SCALAR_U8 = 1,
  // `uint16_t`.
  HYPHA_FIELDBUS_SCALAR_U16 = 2,
  // `uint32_t`.
  HYPHA_FIELDBUS_SCALAR_U32 = 3,
  // `uint64_t`.
  HYPHA_FIELDBUS_SCALAR_U64 = 4,
  // `int8_t`.
  HYPHA_FIELDBUS_SCALAR_I8 = 5,
  // `int16_t`.
  HYPHA_FIELDBUS_SCALAR_I16 = 6,
  // `int32_t`.
  HYPHA_FIELDBUS_SCALAR_I32 = 7,
  // `int64_t`.
  HYPHA_FIELDBUS_SCALAR_I64 = 8,
  // `float`.
  HYPHA_FIELDBUS_SCALAR_F32 = 9,
  // `double`.
  HYPHA_FIELDBUS_SCALAR_F64 = 10,
} HyphaFieldbusScalar;

// How one cycle input binding consumes retained samples.
enum HyphaCycleInputMode
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  // Select the newest accepted sample.
  HYPHA_CYCLE_INPUT_MODE_LATEST = 0,
  // Consume retained samples with an independent cursor.
  HYPHA_CYCLE_INPUT_MODE_QUEUED = 1,
  // Queued, newest only: a step examines the newest pending sample and drops the older
  // ones as work-limit drops. A trigger in this mode steps on the newest of the samples
  // due together and passes the older ones, counted the same way: on host time every
  // sample pending in a turn, under simulated time the samples of one stamp
  // (execution-model.md §6.6). `max_samples_per_iteration` is the queue the binding
  // keeps between steps.
  HYPHA_CYCLE_INPUT_MODE_NEWEST = 2,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum HyphaCycleInputMode HyphaCycleInputMode;
#else
typedef uint32_t HyphaCycleInputMode;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

// What ended the lifecycle. The function takes the failure as a plain `u32`, so a value from
// C that names no failure is refused.
enum HyphaLifecycleFailure
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  // A configuration error escaped a phase.
  HYPHA_LIFECYCLE_FAILURE_CONFIG_ERROR = 0,
  // Any other error escaped a phase.
  HYPHA_LIFECYCLE_FAILURE_EXCEPTION = 1,
  // The application asked for its run to fail, with a reason.
  HYPHA_LIFECYCLE_FAILURE_FAIL_RUN = 2,
  // The application asked for its run to fail with a configuration error.
  HYPHA_LIFECYCLE_FAILURE_FAIL_RUN_CONFIGURATION = 3,
  // The run returned; `status` of `hypha_lifecycle_end` tells how.
  HYPHA_LIFECYCLE_FAILURE_RUN_ENDED = 4,
  // The arguments are wrong.
  HYPHA_LIFECYCLE_FAILURE_USAGE = 5,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum HyphaLifecycleFailure HyphaLifecycleFailure;
#else
typedef uint32_t HyphaLifecycleFailure;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

// The step of the lifecycle that a failure ended. The function takes the phase as a plain
// `u32`, so a value from C that names no phase is refused.
enum HyphaLifecyclePhase
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  // The command-line arguments.
  HYPHA_LIFECYCLE_PHASE_ARGUMENTS = 0,
  // Reading the parameter file.
  HYPHA_LIFECYCLE_PHASE_CONFIGURATION_LOADING = 1,
  // Building the application object.
  HYPHA_LIFECYCLE_PHASE_APPLICATION_CONSTRUCTION = 2,
  // Joining the bus.
  HYPHA_LIFECYCLE_PHASE_NODE_CREATION = 3,
  // The application's setup.
  HYPHA_LIFECYCLE_PHASE_SETUP = 4,
  // Committing the cycles.
  HYPHA_LIFECYCLE_PHASE_CYCLE_START = 5,
  // Looking for parameters that nothing read.
  HYPHA_LIFECYCLE_PHASE_CONFIGURATION_CHECK = 6,
  // Publishing the node's report.
  HYPHA_LIFECYCLE_PHASE_NODE_REPORT = 7,
  // The application's started step.
  HYPHA_LIFECYCLE_PHASE_STARTED = 8,
  // The run loop.
  HYPHA_LIFECYCLE_PHASE_RUN = 9,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum HyphaLifecyclePhase HyphaLifecyclePhase;
#else
typedef uint32_t HyphaLifecyclePhase;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

// The severity of a line. The functions take the level as a plain `u32`, so
// an invalid value from C is counted and never undefined behaviour.
enum HyphaLogLevel
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  // Finest detail.
  HYPHA_LOG_LEVEL_TRACE = 0,
  // Detail for a developer.
  HYPHA_LOG_LEVEL_DEBUG = 1,
  // Normal events.
  HYPHA_LOG_LEVEL_INFO = 2,
  // A fault that the node survives.
  HYPHA_LOG_LEVEL_WARN = 3,
  // A fault that stops one operation.
  HYPHA_LOG_LEVEL_ERROR = 4,
  // A fault that stops the node.
  HYPHA_LOG_LEVEL_FATAL = 5,
  // No line has this level. As a threshold it passes nothing.
  HYPHA_LOG_LEVEL_OFF = 6,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum HyphaLogLevel HyphaLogLevel;
#else
typedef uint32_t HyphaLogLevel;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

// Numeric configuration constraints. A range includes both endpoints.
enum HyphaNumberConstraint
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  // Refuse NaN and infinity.
  HYPHA_NUMBER_CONSTRAINT_FINITE = 0,
  // Require a finite value greater than zero.
  HYPHA_NUMBER_CONSTRAINT_POSITIVE = 1,
  // Require a finite value between finite, ordered bounds.
  HYPHA_NUMBER_CONSTRAINT_RANGE = 2,
  // Require a finite value of at least zero.
  HYPHA_NUMBER_CONSTRAINT_NON_NEGATIVE = 3,
  // Require a finite value less than zero.
  HYPHA_NUMBER_CONSTRAINT_NEGATIVE = 4,
  // Require a finite value of at most zero.
  HYPHA_NUMBER_CONSTRAINT_NON_POSITIVE = 5,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum HyphaNumberConstraint HyphaNumberConstraint;
#else
typedef uint32_t HyphaNumberConstraint;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

// A loaded parameter configuration, independent of any bus session. Opaque to the caller.
typedef struct HyphaConfig HyphaConfig;

// One cycle registration. Opaque to callers.
//
// The caller owns the handle and frees it with `hypha_cycle_destroy`, also after the
// destruction of the node: the cycle is gone with its `WaitSet` then, and the destroy only
// frees the handle.
typedef struct HyphaCycle HyphaCycle;

// A loaded route manifest.
typedef struct HyphaFieldbusManifest HyphaFieldbusManifest;

// A route's compiled plan, with the supervision state of its bus input.
typedef struct HyphaFieldbusPlan HyphaFieldbusPlan;

// One listing of the bus, taken at once by `hypha_graph_snapshot` or
// `hypha_graph_snapshot_nodes`: its entries do not change while it lives. Opaque to C.
typedef struct HyphaGraph HyphaGraph;

// An owned managed input source. Opaque to callers.
typedef struct HyphaInputSource HyphaInputSource;

// A borrowed buffer. Opaque to the caller.
//
// It is released by `hypha_loan_send` or by `hypha_loan_drop`. Losing the pointer
// holds a transport buffer until the publisher is released.
typedef struct HyphaLoan HyphaLoan;

// A session on the bus. Opaque to the caller.
//
// `hypha_node_create` reads two on/off variables, each `1` or `true` for on and `0`,
// `false` or unset for off, in any letter case; any other value is `InvalidArgument`.
// `HYPHA_USE_SIM_TIME` puts the node on simulated time, in the replay lockstep.
// `HYPHA_OPEN_LOOP` takes a node on simulated time out of the lockstep: it then follows
// `/clock` in an open-loop playback. A node on host time ignores it. A refused
// parameter file or `[log]` table is `InvalidArgument`, or `InvalidState` for a sink lock
// another process holds or a second, different `[log]` table. Each `WaitSet` on the node
// co-owns it, so the node outlives it whatever order (or thread) the caller destroys them
// in.
typedef struct HyphaNode HyphaNode;

// A sending endpoint. Opaque to the caller.
typedef struct HyphaPublisher HyphaPublisher;

// A headless cycle for step tests: real capture, outputs and deadlines with no bus.
typedef struct HyphaStepCycle HyphaStepCycle;

// A receiving endpoint. Opaque to the caller.
//
// It has one delivery style: owning receive (Rust SDK only) or `WaitSet` dispatch. The
// first claim fixes the style and a detach does not release it; the other style then
// returns `InvalidOperation` and consumes no sample. A notification is a wake hint, never data.
typedef struct HyphaSubscriber HyphaSubscriber;

// The `WaitSet` of one node, which owns it. Opaque to the caller.
//
// One thread at a time uses it: between runs any thread, during a run the thread that
// opened it with its first `hypha_waitset_next`. During a run another thread may call
// `hypha_waitset_request_stop`, `hypha_waitset_request_failure` and `hypha_cycle_state`; any
// other call that names this `WaitSet`, one of its cycles or input sources returns
// `InvalidState` on that thread and changes nothing. On the run's
// own thread the caller may attach, detach, and create, configure or destroy a cycle or an
// input source, between two calls of `hypha_waitset_next` and while it holds an item; the
// change takes effect at the next `hypha_waitset_next`. A second run on the thread returns
// `InvalidState`. Each call claims the `WaitSet` for the calling thread, and a run holds the
// claim from its first `hypha_waitset_next` to its end, so a call or a run that another
// thread starts meanwhile returns `InvalidState` (#83).
typedef struct HyphaWaitSet HyphaWaitSet;

// A configured value as it is stored. Only the field named by `kind` is
// meaningful; the others are zero or null. `text` is not NUL-terminated and
// borrows the configuration until it is destroyed (`hypha_config_destroy`, or
// `hypha_node_destroy` for a node's own configuration).
typedef struct HyphaConfigValue {
  // One of `HYPHA_CONFIG_VALUE_*`.
  uint32_t kind;
  // 0 or 1 when `kind` is `HYPHA_CONFIG_VALUE_BOOL`, else 0.
  uint8_t bool_value;
  // The whole number when `kind` is `HYPHA_CONFIG_VALUE_INT`, else 0.
  int64_t int_value;
  // The number when `kind` is `HYPHA_CONFIG_VALUE_FLOAT`, else 0.
  double float_value;
  // The bytes when `kind` is `HYPHA_CONFIG_VALUE_TEXT`, else null.
  const char *text;
  // The byte length of `text`, else 0.
  size_t text_len;
} HyphaConfigValue;

// The settings of a cycle that drives `/clock` for a simulator.
typedef struct HyphaClockDriverOptions {
  // The first `/clock` value, in nanoseconds, sent with no step. Zero or more, and below 2^32 seconds: `/clock` carries seconds in 32 bits.
  int64_t start_nanos;
  // A required participant silent this long fails the run. Positive.
  uint64_t timeout_nanos;
  // Simulated seconds per host second. Zero steps as fast as the participants allow;
  // otherwise positive and finite.
  double real_time_factor;
} HyphaClockDriverOptions;

// Cumulative cycle outcomes.
typedef struct HyphaCycleHealth {
  // Completed step callbacks.
  uint64_t iterations;
  // Cumulative timer missed periods.
  uint64_t missed_periods;
  // Step and pre-dispatch failures.
  uint64_t callback_failures;
  // Output send attempts.
  uint64_t output_attempts;
  // Successful output sends.
  uint64_t output_successes;
  // Failed output sends.
  uint64_t output_failures;
  // Framework time of the latest capture.
  int64_t observed_framework_nanos;
  // Host steady time of the latest capture.
  int64_t observed_steady_nanos;
  // Step callbacks that returned, failed ones included.
  uint64_t steps;
  // Host monotonic duration of the last step callback; zero before the first.
  uint64_t last_step_nanos;
  // The longest step callback since the commit, in host monotonic time; zero before
  // the first.
  uint64_t max_step_nanos;
  // Steps longer than the period, on host time only; zero for a triggered cycle and
  // under simulated time.
  uint64_t overruns;
} HyphaCycleHealth;

// The head of `hypha_cycle_state`: the number of inputs of the cycle and its cumulative
// outcomes as of the last finished step. The caller owns the struct, which holds no pointer
// and needs no destroy.
//
// `size` is `sizeof(HyphaCycleState)` of the caller's header, set by the caller; it must
// equal the library's, or the call is `HYPHA_STATUS_INVALID_ARGUMENT`.
typedef struct HyphaCycleState {
  // Set by the caller to `sizeof(HyphaCycleState)`; the library checks it exactly.
  uint32_t size;
  // The number of inputs of the cycle: the entries `hypha_cycle_state` fills, one per
  // binding, in binding order. Set also when the call is `HYPHA_STATUS_TOO_LARGE`.
  uint32_t input_count;
  // The cycle's counters.
  struct HyphaCycleHealth health;
} HyphaCycleState;

// What a cycle's last step captured from one input. A plain subscriber has none.
typedef struct HyphaInputCapture {
  // The age the verdict compared with the silence limit, on the capture clock.
  uint64_t age_nanos;
  // Samples the source had accepted at capture. Wraps.
  uint64_t received_total;
  // The sequence of the held sample. Zero when `has_held` is 0.
  uint64_t held_sequence;
  // Samples the step discarded as work-limit drops, and samples a newest-only trigger
  // passed.
  uint64_t work_limit_drops;
  // Usable samples selected for the step.
  size_t sample_count;
  // One of the `HYPHA_CYCLE_VERDICT_*` values.
  uint32_t verdict;
  // 1 when a held sample exists, else 0.
  uint8_t has_held;
  // 1 when the alive counter stood unchanged within the stagnation limit, else 0.
  uint8_t stagnant;
  // 1 when no sample came within the silence limit, an input that never arrived and
  // has passed its limit included; else 0. It can stand beside a verdict of never
  // arrived. Always 0 for an unsupervised input.
  uint8_t late;
  // 1 when the input is ok for its node: unwired, advisory, or usable and not
  // stagnant; else 0.
  uint8_t ok;
} HyphaInputCapture;

// Samples one input lost, by cause. Every count wraps. A plain value: nothing to destroy.
typedef struct HyphaInputLoss {
  // Samples overwritten in the history before the input examined them.
  uint64_t overflow;
  // Samples discarded by a queued work policy, newest-only passes included.
  uint64_t work_limit;
  // Samples the transport lost, from sequence gaps. A subscriber counts every gap; a
  // cycle input counts them only when it needs every sample.
  uint64_t sequence;
} HyphaInputLoss;

// What the transport of one input counted: seven `uint64_t` of plain data, read one by
// one and not at one instant. Every counter but `loan_budget` and `loan_held` only grows,
// and wraps.
typedef struct HyphaInputTransport {
  // Frames refused because their sequence was not newer than the last accepted one of
  // their publisher. A lost frame is not one: it counts in `HyphaInputLoss.sequence`.
  uint64_t not_newer;
  // Frames whose layout is not an hypha frame.
  uint64_t invalid_frame;
  // Frames whose CRC-32C does not match.
  uint64_t corrupt_payload;
  // Frames whose header names another schema than the stream they arrived on, a fault
  // of their sender.
  uint64_t schema_mismatch;
  // The owning samples the subscriber may hold at once.
  uint64_t loan_budget;
  // The owning samples it holds now.
  uint64_t loan_held;
  // Owning receives refused because the budget was full.
  uint64_t loan_refused;
} HyphaInputTransport;

// The state of one input: what `hypha_subscriber_state` writes for a subscriber. The
// library fills every field; the caller sets `size` and nothing else, and owns the struct.
// There is nothing to destroy and no pointer in it.
//
// `size` is `sizeof(HyphaInputState)` of the caller's header, and it must equal the
// library's: any other value is `HYPHA_STATUS_INVALID_ARGUMENT` and nothing is written.
typedef struct HyphaInputState {
  // Set by the caller to `sizeof(HyphaInputState)`; the library checks it exactly.
  uint32_t size;
  // 1 when `capture` holds a cycle's capture, else 0. Always 0 for a subscriber.
  uint8_t has_capture;
  // The last step's capture. Zero when `has_capture` is 0.
  struct HyphaInputCapture capture;
  // The samples the input never delivered.
  struct HyphaInputLoss loss;
  // Samples rejected because they were older than the silence limit. Wraps.
  uint64_t age_rejections;
  // The counters of the input's subscriber.
  struct HyphaInputTransport transport;
} HyphaInputState;

// Names the step a caller works on, from `hypha_waitset_next` (or the step harness) to its
// `hypha_waitset_done`: the `token` of a `HYPHA_WORK_STEP` item. The library checks it; zero
// names no step. The image and emission calls take it.
typedef uint64_t HyphaStep;

// Borrowed payload selected for one binding during the cycle callback.
typedef struct HyphaCycleSampleView {
  // ROS wire payload bytes.
  const uint8_t *payload;
  // Payload byte count.
  size_t payload_len;
  // Host monotonic transport send time.
  uint64_t transport_sent_nanos;
  // The sample's sequence in its source, for `hypha_cycle_image_reject_sample`.
  uint64_t sequence;
  // The publisher instance that sent the frame.
  uint64_t publisher_id;
  // The send sequence of that publisher, from the frame header. Wraps.
  uint64_t publisher_sequence;
} HyphaCycleSampleView;

// Capture policy for one cycle input binding.
typedef struct HyphaCycleBindingOptions {
  // Latest or queued capture, a `HyphaCycleInputMode`. Another value is
  // `HYPHA_STATUS_INVALID_ARGUMENT`.
  uint32_t mode;
  // Queued samples examined per iteration. Must be nonzero for queued mode. A queued
  // binding with more pending samples than its share drops the oldest of them. In
  // newest mode, nonzero too: the samples the binding keeps pending between steps; a
  // step examines one.
  size_t max_samples_per_iteration;
  // 1 excludes the binding from node health, 0 keeps it in. A disabled input is never
  // judged. Any other value is `HYPHA_STATUS_INVALID_ARGUMENT`.
  uint8_t optional;
} HyphaCycleBindingOptions;

// What one input's supervision binding reads: the port table, the checks the code
// It is read for the call only.
//
// `silence_ms` is required on an enabled input, advisory or not, unless `unsupervised`
// is set, and refused with it; `silence_ms = 0` is an input with no time limit, as the
// tag is. `stagnation_ms` is read when `check_stagnation` is set. A limit is 1 ms to one
// hour. A key the request does not allow and a limit out of range are `InvalidArgument`;
// a declared limit that is missing is `NotAvailable`.
typedef struct HyphaInputSupervisionRequest {
  // The node whose parameter file holds `ports.inputs.<name>`. Not null.
  const struct HyphaNode *node;
  // The port name, `name_len` UTF-8 bytes. Empty for an unnamed port, which
  // accepts no declared check.
  const char *name;
  // The byte length of `name`.
  size_t name_len;
  // 1 when the port is tagged `unsupervised`: it runs without `silence_ms`. Else 0.
  uint8_t unsupervised;
  // 1 when the port reads `stagnation_ms` (it has an alive counter). Else 0.
  uint8_t check_stagnation;
  // 1 when the port reads its topic from the table, so a `topic` key is allowed. Else 0.
  uint8_t takes_topic;
} HyphaInputSupervisionRequest;

// Silence and stagnation limits of one supervised input, in nanoseconds.
// Zero turns that check off.
typedef struct HyphaSupervisionLimits {
  // Time without an accepted sample before the input is silent.
  int64_t silence_nanos;
  // Time without an alive change before the input is stagnant.
  int64_t stagnation_nanos;
} HyphaSupervisionLimits;

// What the binding attached.
typedef struct HyphaInputSupervisionResult {
  // Nonzero when limits attached: the input is supervised.
  uint8_t attached;
  // The limits that attached, in nanoseconds; zero when `attached` is zero.
  struct HyphaSupervisionLimits limits;
} HyphaInputSupervisionResult;

// The manifest-wide settings.
typedef struct HyphaFieldbusManifestInfo {
  // `[cycle] rate_hz`.
  uint32_t rate_hz;
  // `[supervision] silence_ms`, 0 when off.
  uint32_t silence_ms;
  // `[supervision] stagnation_ms`, 0 when off.
  uint32_t stagnation_ms;
  // The routes, indexed from 0.
  size_t route_count;
} HyphaFieldbusManifestInfo;

// One route's settings, transport-agnostic. Endpoint parameters are read by index with
// `hypha_fieldbus_endpoint_param_info`.
typedef struct HyphaFieldbusRouteInfo {
  // The route's name.
  const char *name;
  // The bytes of `name`.
  size_t name_len;
  // The bus topic.
  const char *shm_topic;
  // The bytes of `shm_topic`.
  size_t shm_topic_len;
  // The ROS type, `package/Name`.
  const char *msg_type;
  // The bytes of `msg_type`.
  size_t msg_type_len;
  // Which way the route carries data.
  enum HyphaFieldbusDirection direction;
  // The queue depth of the bus endpoint.
  size_t qos_depth;
  // The byte order of the dataset's multi-byte scalars.
  enum HyphaFieldbusEndianness endianness;
  // The opaque transport kind (`endpoint.kind`).
  const char *endpoint_kind;
  // The bytes of `endpoint_kind`.
  size_t endpoint_kind_len;
  // The parameters in `endpoint`, indexed from 0.
  size_t endpoint_param_count;
  // The dataset's bytes as the manifest gives them: 0 for an auto-packed route (no
  // `[[routes.fields]]`), whose size the schema sets. The size of every route is
  // `HyphaFieldbusPlanInfo::dataset_size`.
  size_t dataset_size;
  // The least incoming payload length, 0 for exactly `dataset_size`.
  size_t min_len;
  // The fields the manifest lists, indexed from 0: none for an auto-packed route.
  size_t field_count;
} HyphaFieldbusRouteInfo;

// One scalar parameter from a route's `[routes.endpoint]` table. Fields of the other
// kinds are zero or null.
typedef struct HyphaFieldbusEndpointParamInfo {
  // The parameter key.
  const char *key;
  // The bytes of `key`.
  size_t key_len;
  // Which value field is active.
  enum HyphaFieldbusParamKind kind;
  // Active when `kind == String`.
  const char *string_value;
  // The bytes of `string_value`.
  size_t string_value_len;
  // Active when `kind == Integer`.
  int64_t int_value;
  // Active when `kind == Float`.
  double float_value;
  // Active when `kind == Bool` (0 or 1).
  uint8_t bool_value;
} HyphaFieldbusEndpointParamInfo;

// One field of a route.
typedef struct HyphaFieldbusFieldInfo {
  // The ROS field path.
  const char *msg;
  // The bytes of `msg`.
  size_t msg_len;
  // The first byte of the container in the dataset.
  size_t offset;
  // The bytes of the container.
  size_t size;
  // The container's type.
  enum HyphaFieldbusScalar scalar;
  // The first bit of a bit field.
  uint32_t bit;
  // The width of a bit field, 0 for the whole container.
  uint32_t bits;
  // The opaque transport-specific address string, null when absent.
  const char *address;
  // The bytes of `address`, 0 when absent.
  size_t address_len;
} HyphaFieldbusFieldInfo;

// A compiled plan's ROS type and sizes.
typedef struct HyphaFieldbusPlanInfo {
  // The type name.
  const char *data_type;
  // The bytes of `data_type`.
  size_t data_type_len;
  // The MD5 identity.
  const char *md5;
  // The bytes of `md5`.
  size_t md5_len;
  // The canonical definition.
  const char *definition;
  // The bytes of `definition`.
  size_t definition_len;
  // The bytes of each message `execute_rx` writes.
  size_t message_len;
  // The bytes of the dataset.
  size_t dataset_size;
} HyphaFieldbusPlanInfo;

// The identifier of a registered module.
typedef uint32_t HyphaLogModule;

// One check as the C ABI passes it: borrowed for the call that receives it and copied
// before that call returns. A null pointer is allowed only for a length of zero.
typedef struct HyphaNodeCheck {
  // The name bytes: UTF-8, not NUL-terminated, 1 to `MAX_NAME_BYTES` (128) bytes.
  const char *name;
  // The byte count of `name`.
  size_t name_len;
  // 0 `OK`, 1 `WARN`, 2 `ERROR`, 3 `STALE`, the levels of `diagnostic_msgs`.
  uint8_t level;
  // The message bytes: UTF-8, not NUL-terminated; empty allowed. At most 256 bytes: a
  // longer message is cut, at a character boundary, and ends in `...`.
  const char *message;
  // The byte count of `message`.
  size_t message_len;
} HyphaNodeCheck;

// One node of a [`HyphaGraph`], as `hypha_graph_node` reads it. The strings are UTF-8,
// not NUL-terminated, and stay valid until `hypha_graph_destroy`.
typedef struct HyphaNodeInfo {
  // The node's registered name.
  const char *name;
  // The byte count of `name`.
  size_t name_len;
  // The node's executable name or path; empty when unknown.
  const char *executable;
  // The byte count of `executable`.
  size_t executable_len;
  // Process ID.
  int32_t pid;
  // Whether the process is alive (1) or dead (0).
  int32_t alive;
} HyphaNodeInfo;

// One stream of a [`HyphaGraph`], a topic and a schema, as `hypha_graph_topic` reads it.
typedef struct HyphaTopicInfo {
  // The topic name: UTF-8, not NUL-terminated, valid until `hypha_graph_destroy`.
  const char *name;
  // The byte count of `name`.
  size_t name_len;
  // The schema hash of the stream's frames: the first eight bytes of the MD5, 0 for the
  // stream of no schema.
  uint64_t schema_hash;
  // The publishers of the stream outside the node that took the listing.
  size_t publishers;
  // The subscribers of the stream outside the node that took the listing.
  size_t subscribers;
} HyphaTopicInfo;

// The service policy an endpoint declares, and the payload bound of a publisher.
// The struct holds no allocation and needs no destruction. The name is UTF-8, not
// NUL-terminated, borrowed for the call that receives it and copied before that call
// returns. A refused limit or name is `HYPHA_STATUS_INVALID_ARGUMENT`. A policy declared
// on a framework topic (`/clock`, `/clock_progress`) is checked for validity only.
typedef struct HyphaQos {
  // The policy name bytes, or null when `name_len` is zero. The name is 1 to 32
  // letters, digits, `_`, `-` or `.`, starting with a letter or digit.
  //
  // `name_len == 0` declares no policy; the endpoint adopts the topic's service. A
  // publisher creates a missing service with hypha's `default` policy. A subscriber
  // gets `HYPHA_STATUS_NOT_AVAILABLE` until a publisher has opened a non-framework topic.
  //
  // `name_len > 0`: the service must carry the same name and limits, or the endpoint is
  // refused with `HYPHA_STATUS_QOS_MISMATCH`. A missing service is created with them.
  const char *name;
  // The byte count of `name`. Zero declares no policy.
  size_t name_len;
  // Publishers the policy admits: 1 to 256 (`default`: 8; a framework topic: 32).
  // Ignored when `name_len` is zero.
  uint32_t max_publishers;
  // Subscribers the policy admits: 1 to 256 (`default`: 16; a framework topic: 32).
  // Ignored when `name_len` is zero.
  uint32_t max_subscribers;
  // The deepest queue a subscriber of the policy may ask for: 1 to 1024 (`default`
  // and a framework topic: 32). Ignored when `name_len` is zero.
  uint32_t max_depth;
  // The payload bound of a publisher, in bytes, for a type whose size varies. Zero
  // means growable. A fixed-size type is bounded to its exact encoded size, and a
  // larger loan or publish than the bound is `HYPHA_STATUS_TOO_LARGE`. A subscriber
  // ignores it.
  uint64_t max_payload_dynamic;
  // The first slot size, in bytes, of a growable publisher: a hint, not a bound. Zero
  // takes the framework default (4096). A value that does not fit `size_t` is
  // `HYPHA_STATUS_INVALID_ARGUMENT`.
  uint64_t initial_payload;
} HyphaQos;

// Endpoint options of a publisher, passed to `hypha_publish_with_qos`.
//
// The payload bound is `qos.max_payload_dynamic`: zero is growable, and a fixed-size
// type is bounded to its exact encoded size. A bound that does not fit `size_t` is
// `HYPHA_STATUS_INVALID_ARGUMENT`; a larger loan or publish fails with
// `HYPHA_STATUS_TOO_LARGE` and sends nothing. A growable publisher's first slot size is
// `qos.initial_payload`, 4096 bytes when zero.
typedef struct HyphaPublisherOptions {
  // 1 enables late-joiner replay, 0 does not. Any other value is
  // `HYPHA_STATUS_INVALID_ARGUMENT`.
  int32_t latch;
  // Samples this publisher may hold on loan at once. Zero selects the framework
  // default, `PUBLISHER_LOANED_SAMPLES` (2). A value that does not fit is
  // `HYPHA_STATUS_RESOURCE_LIMIT`.
  uint32_t loaned_samples;
  // The service policy this publisher declares, and its payload bound.
  struct HyphaQos qos;
} HyphaPublisherOptions;

// Declaration of one input binding of a [`HyphaStepCycle`].
typedef struct HyphaStepInputSpec {
  // Capture options (mode, max samples per step, advisory/optional health flag).
  struct HyphaCycleBindingOptions options;
  // Table name under `[ports.inputs.<name>]`, `port_name_len` UTF-8 bytes; empty for none.
  const char *port_name;
  // Byte length of `port_name`.
  size_t port_name_len;
  // 1 when the port reads its topic from `[ports.inputs.<name>]`, else 0.
  uint8_t from_param;
  // 1 when the port is tagged `optionalTopic`, else 0.
  uint8_t optional_topic;
  // 1 when the port is tagged `unsupervised`, else 0.
  uint8_t unsupervised;
} HyphaStepInputSpec;

// Declaration of one output binding of a [`HyphaStepCycle`].
typedef struct HyphaStepOutputSpec {
  // Maximum messages the output may send in one step (`perStep`).
  uint32_t max_messages_per_step;
  // Table name under `[ports.outputs.<name>]`, `port_name_len` UTF-8 bytes; empty for none.
  const char *port_name;
  // Byte length of `port_name`.
  size_t port_name_len;
  // 1 when the output reads its topic from `[ports.outputs.<name>]`, else 0.
  uint8_t from_param;
  // 1 when the output is tagged `optionalTopic`, else 0.
  uint8_t optional_topic;
} HyphaStepOutputSpec;

// One encoded payload slice passed into a headless step input.
typedef struct HyphaStepPayload {
  // Serialized ROS 1 payload bytes; may be null only when `len` is 0.
  const uint8_t *data;
  // Byte length of `data`.
  size_t len;
} HyphaStepPayload;

// Endpoint and resource options of a subscriber, passed to `hypha_subscribe_typed`.
//
// `qos` declares the service policy the topic must carry, or none. Its payload bound
// does not apply to a subscriber.
typedef struct HyphaSubscriberOptions {
  // Number of pending samples retained for this subscriber. Zero selects the
  // service's maximum depth. A depth above the service's `max_depth` is refused
  // with `HYPHA_STATUS_RESOURCE_LIMIT`.
  size_t depth;
  // Warn once after this many nanoseconds without a connected publisher. Zero disables it.
  // A wildcard pattern never warns.
  uint64_t no_publisher_warning_after_nanos;
  // The service policy this subscriber declares, or none.
  struct HyphaQos qos;
} HyphaSubscriberOptions;

// Identifies one registration. Never zero, and never the identifier of
// another live registration.
typedef uint64_t HyphaAttachmentId;

// Identity joined from the subscription topic and the frame header.
typedef struct HyphaSampleIdentity {
  // Subscription topic bytes.
  const char *topic;
  // Topic byte count.
  size_t topic_len;
  // Host monotonic time, in nanoseconds, at which the publisher sent the frame.
  uint64_t transport_sent_nanos;
  // Framework time, in nanoseconds, at which the publisher sent the frame: simulated
  // time on a sim-time node, and wall time otherwise.
  uint64_t framework_sent_nanos;
  // 64-bit schema hash prefix from MD5.
  uint64_t schema_hash;
} HyphaSampleIdentity;

// One taken sample of a work item. Its payload and topic are valid until the item is done.
typedef struct HyphaDelivery {
  // The message payload.
  const uint8_t *payload;
  // Payload byte count.
  size_t payload_len;
  // Topic, schema hash and send times.
  struct HyphaSampleIdentity identity;
  // Nanoseconds between the send and this delivery, on the host monotonic clock.
  uint64_t transport_age_nanos;
} HyphaDelivery;

// Time observed for one cycle iteration.
typedef struct HyphaCycleTime {
  // The time the timer was scheduled to fire: simulated time under simulated time, else
  // the monotonic host clock. Not a wall-clock stamp.
  int64_t scheduled_nanos;
  // Framework time at entry to the SDK callback, which every frame the step sends
  // carries. A replay step under simulated time takes its deadline.
  int64_t callback_start_nanos;
  // Host monotonic time used to evaluate binding ages.
  int64_t capture_steady_nanos;
  // Time between the previous step and this one: the monotonic clock's difference on host
  // time, the simulated clock's under simulated time.
  int64_t elapsed_nanos;
  // Periods that passed since the previous step without a step: 0 when the step is on
  // time, in a replay step and in a triggered step.
  uint64_t missed_periods;
  // Nonzero when elapsed time is present.
  uint8_t has_elapsed;
  // Nonzero when a triggered step runs at the deadline the cycle asked for: no sample, and
  // no trigger reads stale because of it.
  uint8_t at_deadline;
  // Header stamp of this iteration, in nanoseconds since the Unix epoch.
  // Framework time under simulated time, otherwise wall time.
  int64_t message_stamp_nanos;
  // Nonzero when a `RosTime` can hold the stamp. Zero also when the wall clock reads
  // before the Unix epoch; the step still runs, so the caller checks the flag.
  uint8_t message_stamp_valid;
} HyphaCycleTime;

// The outcome of one run.
typedef struct HyphaWaitSetRunReport {
  // One of the `HYPHA_RUN_REASON_*` values.
  uint32_t reason;
  // An [`HyphaStatus`] value. Zero when the run stopped as requested.
  int32_t status;
  // The registration the failure belongs to. Zero when it belongs to none.
  HyphaAttachmentId attachment;
  // Callbacks that ran longer than 10 ms of host monotonic time. Each is logged at
  // most once per 1 s warning interval.
  uint64_t slow_callbacks;
} HyphaWaitSetRunReport;

// One item `hypha_waitset_next` hands out. Only the parts of its `kind` are filled; the
// others are zero.
typedef struct HyphaWork {
  // One of the `HYPHA_WORK_*` values. Never zero after a call that returned `Ok`.
  uint32_t kind;
  // The registration the item belongs to. Zero for `HYPHA_WORK_END`.
  HyphaAttachmentId attachment;
  // Names the item for `hypha_waitset_done`. Zero for `HYPHA_WORK_END`.
  uint64_t token;
  // `HYPHA_WORK_SAMPLE`: the sample, valid until `hypha_waitset_done` for `token`.
  struct HyphaDelivery sample;
  // `HYPHA_WORK_TIMER`: the periods missed since the previous call, 0 on time.
  uint64_t missed_periods;
  // `HYPHA_WORK_STEP`: the cycle the step belongs to, the id `hypha_cycle_create` wrote.
  uint64_t cycle;
  // `HYPHA_WORK_STEP`: the time of the step. `token` names the step in the image and
  // emission calls until `hypha_waitset_done`.
  struct HyphaCycleTime step_time;
  // `HYPHA_WORK_END`: how the run ended.
  struct HyphaWaitSetRunReport report;
} HyphaWork;

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

// Returns the ABI revision compiled into this shared library.
//
// C and C++ clients must compare this exactly with `HYPHA_ABI_REVISION` before any
// other ABI call; no other call checks the caller's revision.
uint32_t hypha_abi_revision(void);

// Copy the reason of the last refusal on this thread to `out`, UTF-8 without a
// terminator. Every other call clears the reason on entry and leaves one when it returns a
// status other than `Ok`: its own, or a generic one that names the call and the status. The
// text is empty after a call that succeeded, and after a call that returns no status and
// fails. This call neither clears nor records, so a `TooLarge` retry reads the same reason.
// `*out_len` receives the length; `TooLarge`, with `out` untouched, when `capacity` is too
// small. `InvalidArgument` for a null `out_len`.
//
// # Safety
// `out` is null or `capacity` writable bytes. `out_len` points to a writable `size_t`.
HyphaStatus hypha_last_error(char *out,
                             size_t capacity,
                             size_t *out_len);

// Return framework time in nanoseconds since the Unix epoch (UTC), simulated while
// simulated time is enabled. Inside a cycle step it is the time of the step.
int64_t hypha_clock_now_nanos(void);

// Return the host monotonic clock time in nanoseconds. It never follows simulated time.
int64_t hypha_clock_steady_now_nanos(void);

// Return 1 while the active clock is simulated, else 0.
int32_t hypha_clock_is_sim_time(void);

// Enable simulated time at `initial_nanos`, for a test or a tool that owns the
// simulation; not beside a sim-time node or a clock-driver cycle.
//
// Returns `HyphaStatus::InvalidArgument` when `initial_nanos` is negative.
HyphaStatus hypha_clock_enable_sim_time(int64_t initial_nanos);

// Disable simulated time and restore the UTC wall clock. Returns `HyphaStatus::Ok`.
HyphaStatus hypha_clock_disable_sim_time(void);

// Set the simulated clock value.
//
// Returns `HyphaStatus::InvalidArgument` when simulated time is disabled or
// `nanos` is negative.
HyphaStatus hypha_clock_set_sim_time(int64_t nanos);

// Advance the simulated clock by `delta_nanos`.
//
// Returns `HyphaStatus::InvalidArgument` when simulated time is disabled or
// `delta_nanos` is negative.
HyphaStatus hypha_clock_advance_sim_time(int64_t delta_nanos);

// Load a parameter file without joining the bus; a zero `parameter_file_len` creates
// an empty configuration. On success the caller owns `*out` and releases it with
// `hypha_config_destroy`.
//
// # Safety
// `parameter_file` holds `parameter_file_len` bytes when that is nonzero. `out` points
// to one writable pointer.
HyphaStatus hypha_config_create(const char *parameter_file,
                                size_t parameter_file_len,
                                struct HyphaConfig **out);

// Release a configuration handle. Passing null is allowed and does nothing.
//
// # Safety
// `config` must come from `hypha_config_create` and must not be used afterwards.
void hypha_config_destroy(struct HyphaConfig *config);

// Borrow the configuration of `node`. The pointer lives as long as `node` and
// must not be passed to `hypha_config_destroy`. Returns null when `node` is null.
//
// # Safety
// `node` must come from `hypha_node_create`, or be null.
const struct HyphaConfig *hypha_node_config(const struct HyphaNode *node);

// Write the unread keys of `config` under `prefix` (all for a zero `prefix_len`),
// joined by `'\n'`, to `out`; `node.name` and the keys `hypha_config_ignore` or the
// file's `unused` list ignore are excluded. `TooLarge` when `out_capacity`
// is too small; `out_len` then holds the byte length.
//
// # Safety
// `config` is live. `prefix` holds `prefix_len` bytes when that is nonzero. `out` is
// null or `out_capacity` writable bytes. `out_len` points to a writable `usize`.
HyphaStatus hypha_config_unread_keys(const struct HyphaConfig *config,
                                     const char *prefix,
                                     size_t prefix_len,
                                     char *out,
                                     size_t out_capacity,
                                     size_t *out_len);

// Check that every key of `config` was read or ignored. `Ok` when it was. `InvalidArgument`
// when a key was not, or `config` is null; `hypha_last_error` then holds `unread parameter(s):
// a, b`, the unread keys sorted, as `hypha_config_unread_keys` lists them (`node.name` and
// ignored keys are not unread). That reason is recorded and not logged: the caller logs the
// failure, as `hypha_lifecycle_end` does. Nothing is marked as read. The caller keeps
// `config`; nothing is allocated or returned to free.
//
// # Safety
// `config` is live or null.
HyphaStatus hypha_config_check_unread(const struct HyphaConfig *config);

// Write to `out` where `key`, which `config` does not set, is set instead: the nearest
// scopes that set the same last name, as `found in [height_filter]` or `found at the top
// level`. Empty text when `key` is set or no scope sets that name. Nothing is marked as
// read. `TooLarge` when `out_capacity` is too small; `out_len` then holds the byte length.
//
// `InvalidArgument`: a null `config` or `out_len`, a null `key`, or a `key`
// that is not UTF-8.
//
// # Safety
// `config` is live. `key` holds `key_len` bytes. `out` is null or `out_capacity` writable
// bytes. `out_len` points to a writable `usize`.
HyphaStatus hypha_config_key_hint(const struct HyphaConfig *config,
                                  const char *key,
                                  size_t key_len,
                                  char *out,
                                  size_t out_capacity,
                                  size_t *out_len);

// Mark `key`, a key, a table or a list entry (`sensors[0].rate`), as set on purpose and
// not read, for `reason`: it and every key under it leave `hypha_config_unread_keys`,
// logged once at info. A key `config` does not set is accepted; a second call for the
// same key keeps the first reason and returns `Ok`. Both texts are UTF-8, read for the
// call only and copied; nothing is returned to free.
//
// `InvalidArgument`: a null `config`, a zero `key_len` or `reason_len`, a null text with
// a nonzero length, or text that is not UTF-8.
//
// # Safety
// `config` is live or null. `key` holds `key_len` bytes and `reason` holds `reason_len`
// bytes.
HyphaStatus hypha_config_ignore(const struct HyphaConfig *config,
                                const char *key,
                                size_t key_len,
                                const char *reason,
                                size_t reason_len);

// Resolve the file name that the text parameter `key` holds against the directory of
// the file that wrote `key`, and write it to `out`. An absolute name, or any name when
// `config` was loaded from no file, stays as it is. Marks `key` as read.
//
// `InvalidArgument`: a null `config` or `out_len`, or `key` names no text value or an
// empty one. `TooLarge`: `out_capacity` is too small; `out_len` then holds the byte
// length. `out` may be null only with `out_capacity` 0.
//
// # Safety
// `config` is live. `key` holds `key_len` bytes. `out` is null or `out_capacity`
// writable bytes. `out_len` points to a writable `usize`.
HyphaStatus hypha_config_resolve_key(const struct HyphaConfig *config,
                                     const char *key,
                                     size_t key_len,
                                     char *out,
                                     size_t out_capacity,
                                     size_t *out_len);

// Read the topic of port `name`, as written, from the parameter file of `node` into
// `out`. `direction` is a `HYPHA_PORT_*` value. `rule` `HYPHA_PORT_TOPIC_REQUIRED`
// refuses an unset topic with `NotAvailable` and `topic = ""` with `InvalidArgument`;
// `HYPHA_PORT_TOPIC_OPTIONAL` gives length 0 for both. `InvalidArgument`: another
// direction or rule, an empty name or an entry that is not a table with a text `topic`.
// `InvalidTopic`: an invalid topic or a subscription pattern (`/*/state`). `TooLarge`: a
// short buffer.
//
// # Safety
// `node` is live. `name` holds `name_len` bytes. `out` is null or `out_capacity`
// writable bytes. `out_len` points to a writable `size_t`.
HyphaStatus hypha_param_topic(const struct HyphaNode *node,
                              uint32_t direction,
                              const char *name,
                              size_t name_len,
                              uint32_t rule,
                              char *out,
                              size_t out_capacity,
                              size_t *out_len);

// Read the scalar parameter `name` of `config` into `out`, unconverted.
//
// `NotAvailable`: no scalar has that name. `InvalidArgument`: `name` is a list, a null
// pointer, or not UTF-8; the reason in `hypha_last_error` tells which. `out` is written
// only on `Ok`; a text value borrows `config`.
//
// # Safety
// `config` is live. `name` holds `name_len` bytes. `out` points to one writable
// `HyphaConfigValue`.
HyphaStatus hypha_config_value(const struct HyphaConfig *config,
                               const char *name,
                               size_t name_len,
                               struct HyphaConfigValue *out);

// Write the number of elements of the list `name` in `config` to `out_len`.
// `NotAvailable`: no list has that name. `InvalidArgument`: a scalar, a null pointer, or a
// non-UTF-8 `name`; the reason in `hypha_last_error` tells which. `out_len` is written only
// on `Ok`.
//
// # Safety
// `config` is live. `name` holds `name_len` bytes. `out_len` points to a writable `usize`.
HyphaStatus hypha_config_list_len(const struct HyphaConfig *config,
                                  const char *name,
                                  size_t name_len,
                                  size_t *out_len);

// Read element `index` of the list `name` in `config`, or its `field` when the element
// is a table (empty `field`: the element itself), into `out`. `NotAvailable`: no such list,
// index or field. `InvalidArgument`: a table with an empty `field`, a null pointer or a
// non-UTF-8 name; the reason in `hypha_last_error` tells which. `out` is written only on
// `Ok`; a text value borrows `config`.
//
// # Safety
// `config` is live. `name` and `field` hold `name_len` and `field_len` bytes. `out`
// points to one writable `HyphaConfigValue`.
HyphaStatus hypha_config_list_value(const struct HyphaConfig *config,
                                    const char *name,
                                    size_t name_len,
                                    size_t index,
                                    const char *field,
                                    size_t field_len,
                                    struct HyphaConfigValue *out);

// Validate a numeric value against a `HyphaNumberConstraint` (any other value:
// `InvalidArgument`). Bounds are read only for `Range`, inclusive. NaN and infinity
// are always refused.
HyphaStatus hypha_param_validate_number(double value,
                                        uint32_t constraint,
                                        double minimum,
                                        double maximum);

// Require at least one byte of UTF-8 text: `InvalidArgument` for a null pointer, a
// zero length or text that is not UTF-8, else `Ok`.
//
// # Safety
// `value` must point to `value_len` readable bytes.
HyphaStatus hypha_param_validate_nonempty(const char *value,
                                          size_t value_len);

// Make an uncommitted rate cycle drive `/clock`; its period is the clock step. Commit
// enables process-wide simulated time at `start_nanos`. The driver publishes
// `/clock = start_nanos` with no step; its first step runs at `start_nanos` plus one
// period. `options` is read for the call only. `InvalidArgument`: null pointer, a
// start below zero or of 2^32 seconds or more (`/clock` carries seconds in 32 bits; the
// reason is then `hypha_last_error`), a zero timeout, a factor that is negative or not finite, a cycle
// without a rate, or a triggered cycle.
// `InvalidState`: committed cycle.
//
// # Safety
// `cycle` is null or a live handle; `options` is null or readable.
HyphaStatus hypha_cycle_set_clock_driver(struct HyphaCycle *cycle,
                                         const struct HyphaClockDriverOptions *options);

// Add the node `name` to the participants that must acknowledge a driver cycle's start
// value before its first step. `name` points to `name_len` UTF-8 bytes, read for the call only.
// `InvalidArgument`: null cycle, empty or non-UTF-8 name, a cycle without
// `hypha_cycle_set_clock_driver`. `InvalidState`: committed cycle.
//
// # Safety
// `cycle` is null or a live handle; `name` is null or points to `name_len` bytes.
HyphaStatus hypha_cycle_expect_participant(struct HyphaCycle *cycle,
                                           const char *name,
                                           size_t name_len);

// Write the state of `cycle` as of its last finished step: its counters and the count of its
// inputs into `*head`, and one `HyphaInputState` per input, in binding order, into `inputs`.
// `inputs[i]` is the input the caller bound with index `i`; it carries no name (`~/state`
// does). Before the first step the counters are zero and an input has no capture. Any thread
// may call it, while the cycle runs too.
//
// The caller owns `*head` and `inputs`; nothing is allocated and nothing is destroyed. The
// caller sets `head->size` to `sizeof(HyphaCycleState)` and the `size` of each of the first
// `head->input_count` entries of `inputs` to `sizeof(HyphaInputState)`, and nothing else.
// The library checks every size exactly: any other value is `InvalidArgument`, and nothing
// is written. A null `cycle` or `head`, or a null `inputs` with a `capacity` above zero, is
// `InvalidArgument` too. `inputs` may be null with a `capacity` of 0, to ask for the count.
//
// `Ok` fills `*head` and the first `head->input_count` entries. When `capacity` is less than
// the count, `TooLarge` is returned, `head->input_count` holds the count, and nothing else is
// written: call again with room for that many. Entries past the count are not touched.
//
// # Safety
// `cycle` is null or a live cycle handle. `head` is null or one writable
// `HyphaCycleState` whose `size` is initialised. `inputs` is null or `capacity` writable
// `HyphaInputState`, each with an initialised `size`.
HyphaStatus hypha_cycle_state(const struct HyphaCycle *cycle,
                              struct HyphaCycleState *head,
                              struct HyphaInputState *inputs,
                              size_t capacity);

// Read sample `sample_index` of binding `binding_index` from the image of `step`: a
// borrowed view, valid until the step is done. `InvalidArgument` for an unknown binding or
// token; `InvalidState` for a token that is not open on this thread; `NotAvailable` for an
// index past the samples of the step.
//
// # Safety
// `out` must be writable.
HyphaStatus hypha_cycle_image_sample(HyphaStep step,
                                     uint32_t binding_index,
                                     size_t sample_index,
                                     struct HyphaCycleSampleView *out);

// Reserve a transport loan of `len` payload bytes for one message of `output_index`. On
// `HYPHA_STATUS_OK`, `*out` is exactly `len` writable bytes, owned by the library until
// `hypha_cycle_emission_commit` or the end of the step. The bytes are unspecified until
// written: the caller writes every byte of the message. `HYPHA_STATUS_POOL_EXHAUSTED` means
// the message was dropped, because no loan was free (or the output holds all its loans):
// `*out` is null, write nothing and do not commit; the step goes on and its run fails at
// dispatch. An unknown index, a `len` above the payload limit, a message past the per-step
// count, an allocation failure or a reserve while one is open is latched and returned. A
// null `out` is `InvalidArgument` and latches nothing; so is a token that names no open
// step.
// # Safety
// `out` must be writable.
HyphaStatus hypha_cycle_emission_reserve(HyphaStep step,
                                         uint32_t output_index,
                                         size_t len,
                                         uint8_t **out);

// Seal the reservation of the last `hypha_cycle_emission_reserve` for dispatch after
// the step. `HYPHA_STATUS_INVALID_STATE`, latched, when no reservation is open. A
// reservation still open when the step is done fails the step.
//
// # Safety
// Always safe to call; the token is checked.
HyphaStatus hypha_cycle_emission_commit(HyphaStep step);

// Ask that the triggered cycle runs a step with no sample at framework time `at_nanos`, in
// nanoseconds on the clock of the step's `HyphaCycleTime` (simulated time, else wall time), or with
// `armed` 0 drop the request and ignore `at_nanos`. `armed` is 0 or 1; any other value is
// `InvalidArgument`. A request replaces the earlier one;
// the step at it clears it, a sample before it leaves it, and an instant not after the
// current step runs on the next turn. `InvalidState` in the step of a rate cycle, nothing
// else is latched; `InvalidArgument` for a token that names no step.
//
// # Safety
// Always safe to call; the token is checked.
HyphaStatus hypha_cycle_emission_set_deadline(HyphaStep step,
                                              int64_t at_nanos,
                                              uint8_t armed);

// Lend `capacity` payload bytes of output `output_index` for one message the step writes
// in place, as `hypha_publisher_reserve_frame` does for a publisher. On `Ok`, `*out` points
// to `capacity` writable bytes, zeros, never an earlier frame's, and `*token` names the loan
// for `hypha_cycle_emission_send` or `hypha_cycle_emission_return`; the bytes are valid
// until one of them or the end of the step, which returns the loan unsent. A step may hold
// several loans, of any outputs, beside a reserve. The message counts against the output's
// per-step count from here. Nothing latches: `PoolExhausted` and `LoanLimit` when no loan is
// free (a refusal is no lost message and counts nothing), `ResourceLimit` past the count,
// `TooLarge` past the payload limit, `InvalidArgument` for an unknown output or a null
// pointer; `*out` is null and `*token` zero on any of them. The latched error of the step
// is returned as such.
// # Safety
// `out` and `token` must be writable.
HyphaStatus hypha_cycle_emission_lend(HyphaStep step,
                                      uint32_t output_index,
                                      size_t capacity,
                                      uint8_t **out,
                                      uint64_t *token);

// Stage the loan `token` for dispatch after the step with its first `len` bytes: the
// message is sent shrunk to them, in the order of the step's sends and commits, after a
// successful step. The loan is consumed either way. `InvalidArgument`, nothing staged, for
// a token the step does not hold (sent, returned, or of another step) or a `len` past the
// loan; the latched error of the step as such.
// # Safety
// Always safe to call; the step is checked.
HyphaStatus hypha_cycle_emission_send(HyphaStep step,
                                      uint64_t token,
                                      size_t len);

// Return the loan `token` unsent: its slot goes back to the pool and it no longer counts
// against the output's per-step count. `InvalidArgument` for a token the step does not
// hold.
// # Safety
// Always safe to call; the step is checked.
HyphaStatus hypha_cycle_emission_return(HyphaStep step,
                                        uint64_t token);

// Read the held sample of one image binding: the newest usable sample it captured. The
// payload is valid until the step is done. `NotAvailable` while `has_held` is zero;
// `InvalidArgument` for a null pointer, an unknown binding or a token that names no step.
//
// # Safety
// `view` must be writable.
HyphaStatus hypha_cycle_image_held(HyphaStep step,
                                   uint32_t binding_index,
                                   struct HyphaCycleSampleView *view);

// Report the alive counter of the newest sample this step read, applied after the step; the
// last value per binding counts. `InvalidArgument` for an unknown binding or a token that
// names no step.
//
// # Safety
// Always safe to call; the step is checked.
HyphaStatus hypha_cycle_image_alive(HyphaStep step,
                                    uint32_t binding_index,
                                    uint64_t value);

// Fill `*out` with the state of binding `binding_index` at this step: its capture (verdict,
// flags, age, held sample, sample count), its loss and age rejections, and the counters of
// its subscriber as of this call. `has_capture` is always 1. The caller owns `*out`, which
// holds no pointer and needs no destroy; it sets `out->size` to `sizeof(HyphaInputState)`
// and nothing else.
//
// `InvalidArgument`, with `*out` unchanged: a null `out`, a `size` that is not the library's
// exactly, an index past the last binding, a token that names no step.
//
// # Safety
// `out` is null or one writable `HyphaInputState` whose `size` is initialised.
HyphaStatus hypha_cycle_image_binding(HyphaStep step,
                                      uint32_t binding_index,
                                      struct HyphaInputState *out);

// Report that the sample `sequence` of binding `binding_index` did not decode.
//
// For a sample this capture selected. No binding selects it again; the binding is judged
// again without it and `*out` receives its state, as `hypha_cycle_image_binding` writes it.
// The caller sets `out->size` to `sizeof(HyphaInputState)` and nothing else. `InvalidArgument`:
// null `out`, a wrong `size`, an index past the last binding, a token that names no step.
// `NotAvailable`: a sequence the capture did not select. Calling it twice is harmless.
//
// # Safety
// `out` is null or one writable `HyphaInputState` whose `size` is initialised.
HyphaStatus hypha_cycle_image_reject_sample(HyphaStep step,
                                            uint32_t binding_index,
                                            uint64_t sequence,
                                            struct HyphaInputState *out);

// Begin one headless step at framework time `now_nanos`: capture the inputs and open the
// step. `*out_step` receives the token that names the step in the image and emission calls
// until `hypha_step_cycle_end`, and `*out_at_deadline` is 1 when the step runs at the
// deadline it asked for, else 0. Both are zero first, and stay zero on a refusal.
//
// `InvalidArgument`: a null `cycle`, `out_step` or `out_at_deadline`, or a `now_nanos` before
// the epoch (nothing is open). `InvalidState`: a step is open already.
//
// # Safety
// `cycle` is a live handle that no other thread uses. `out_step` and `out_at_deadline` are
// null or writable.
HyphaStatus hypha_step_cycle_begin(struct HyphaStepCycle *cycle,
                                   int64_t now_nanos,
                                   HyphaStep *out_step,
                                   uint8_t *out_at_deadline);

// End the step `step` that `hypha_step_cycle_begin` opened, which the caller worked on.
//
// `status` is a `HyphaStatus` value, what the caller's step came to. `HYPHA_STATUS_OK` keeps
// what the step sent on the outputs that are enabled; any other status sends nothing, as a
// failed step of a run does. Returns any latched emission error (such as `ResourceLimit`
// past `perStep`), even if the caller caught it, and else `status` when it is not `Ok`. A
// `status` that is no status value ends the step too, sends nothing, and the call returns
// `InvalidArgument`.
//
// `InvalidArgument`: a null `cycle`, a `step` that never was handed out or began on another
// cycle. `InvalidState`: a `step` that is already ended or began on another thread.
//
// # Safety
// `cycle` is a live handle that no other thread uses.
HyphaStatus hypha_step_cycle_end(struct HyphaStepCycle *cycle,
                                 HyphaStep step,
                                 int32_t status);

// Create an uncommitted cycle registration in `waitset`, and write its handle to `out` and
// its id to `out_id`, both zero first so that a refusal leaves zero. The caller owns the
// handle and frees it with `hypha_cycle_destroy`, also after the node's destruction. The id
// is the `cycle` of the `HYPHA_WORK_STEP` items of the cycle. The steps of a committed cycle
// come out of `hypha_waitset_next`.
//
// `period_nanos` is at most `i64::MAX`; zero makes a triggered cycle, which needs
// `hypha_cycle_set_trigger` before `hypha_cycle_commit`. `InvalidArgument`: a null
// `waitset`, `name`, `out` or `out_id`, an empty name or one another cycle of the `WaitSet`
// holds. `InvalidState`: another thread inside a call or a run on the `WaitSet`.
//
// # Safety
// `waitset` is null or a live `WaitSet` handle. `name` is null or points to `name_len`
// readable bytes. `out` and `out_id` are null or writable.
HyphaStatus hypha_cycle_create(struct HyphaWaitSet *waitset,
                               const char *name,
                               size_t name_len,
                               uint64_t period_nanos,
                               struct HyphaCycle **out,
                               uint64_t *out_id);

// Bind one source to an uncommitted cycle with `options`, read for the call, and write
// its input index to `out_index` (from zero in declaration order, apart from outputs).
// The cycle keeps the source's subscriber and history until it is destroyed; the caller
// keeps and destroys the handle. `InvalidArgument`: a source of another `WaitSet`, an
// unknown mode, or an `optional` that is not 0 or 1. `InvalidState`: a committed cycle.
//
// # Safety
// `cycle`, `source`, `options`, and `out_index` must be live pointers.
HyphaStatus hypha_cycle_bind_input(struct HyphaCycle *cycle,
                                   struct HyphaInputSource *source,
                                   const struct HyphaCycleBindingOptions *options,
                                   uint32_t *out_index);

// Check, read and attach the supervision of input `binding_index` in one call.
//
// A disabled input reads its keys and attaches nothing. `out` receives what attached,
// and a refusal writes its cause to `detail` (`detail_capacity` bytes; `detail_len`
// receives the length; a short buffer returns `TooLarge`). `InvalidState`: the cycle is
// committed or its `WaitSet` runs. `InvalidArgument` for a request flag that is not 0 or 1.
// # Safety
// `cycle` is live; `request`, `out` and `detail_len` are non-null; the request's `node`
// is live and `name` holds `name_len` bytes. `detail` is null or `detail_capacity`
// writable bytes.
HyphaStatus hypha_cycle_bind_input_supervision(struct HyphaCycle *cycle,
                                               uint32_t binding_index,
                                               const struct HyphaInputSupervisionRequest *request,
                                               struct HyphaInputSupervisionResult *out,
                                               char *detail,
                                               size_t detail_capacity,
                                               size_t *detail_len);

// Bind and take exclusive ownership of one publisher, as an output that sends at most
// `max_messages_per_step` messages a step; a refused send fails the run.
// `out_index` counts outputs from zero, apart from inputs. On `Ok` the cycle owns
// `publisher` until `hypha_cycle_destroy`: the caller must not destroy it, but may read
// it with `hypha_publisher_subscriber_count`. A refused bind leaves it to the caller.
// `InvalidArgument`: a zero count, a publisher of another node. `ResourceLimit`: fewer loans than the count. `InvalidState`: a publisher another
// cycle owns, a committed cycle or a running `WaitSet`.
//
// # Safety
// `cycle`, `publisher`, and `out_index` must be live pointers.
HyphaStatus hypha_cycle_bind_output(struct HyphaCycle *cycle,
                                    struct HyphaPublisher *publisher,
                                    uint32_t max_messages_per_step,
                                    uint32_t *out_index);

// Add the queued, wired input `binding_index` to the triggers of an uncommitted cycle
// created with `period_nanos == 0`: the cycle runs one step per sample of any trigger,
// in send-stamp order, a tie in binding order. Each call adds one trigger, a repeat adds
// nothing, and the order of the calls has no meaning; a trigger drops no arrival.
// Commit requires each trigger's silence limit to be positive; after the shortest limit
// without a step a fallback step runs. `InvalidArgument`: null cycle, unknown, latest or
// unwired binding, or a binding whose source another trigger reads. `ResourceLimit`:
// more than 64 triggers. `InvalidState`: committed cycle.
//
// # Safety
// `cycle` is null or a live handle.
HyphaStatus hypha_cycle_set_trigger(struct HyphaCycle *cycle,
                                    uint32_t binding_index);

// Mark a class-based cycle so its `[cycle]` and input tables may override code
// defaults. The commit reads the `[cycle]` key `rate_hz`; any other key refuses the
// commit. `InvalidArgument`: a `class_based` that is not 0 or 1. `InvalidState`: a committed
// cycle.
//
// # Safety
// `cycle` must be a live handle.
HyphaStatus hypha_cycle_set_class_based(struct HyphaCycle *cycle,
                                        uint8_t class_based);

// Atomically attach the cycle timer, triggers or clock driver after all bindings; an
// uncommitted cycle never runs. `InvalidArgument`: neither a period nor a trigger, both,
// or a refused `[cycle]` key. A trigger binding without a silence limit is untimed: it
// runs no fallback of its own, and a cycle of untimed triggers runs no fallback.
// `InvalidState`: a committed cycle, any cycle on a CLI tool node
// or on a node with a clock driver, and a driver in a process already on simulated
// time, on a node with another cycle, or while another process publishes `/clock`. A
// driver commit enables simulated time. A refusal reason goes to `hypha_last_error`.
// # Safety
// `cycle` must be a live handle.
HyphaStatus hypha_cycle_commit(struct HyphaCycle *cycle);

// Destroy a cycle: free the handle now, and release its publishers and source references,
// and drop its open step, if any. Null does nothing. A destroy never fails and the handle is
// never valid afterwards. When the `WaitSet` is free the cycle leaves it at once. When
// another thread is inside a call or a run on the `WaitSet`, or the caller works on a step of
// the cycle (an open item, between `hypha_waitset_next` and `hypha_waitset_done`), the cycle
// leaves it at the next safe point of the thread that holds the `WaitSet`: the start of its
// next `hypha_waitset_next`, the end of its `hypha_waitset_done`, or the end of its run. Until
// then a step the caller works on stays valid, and that thread's `hypha_waitset_next` hands out
// no further step of the cycle. After the node's destruction the cycle is gone already, and
// this frees the handle alone. Destroying a clock driver turns process simulated time off.
//
// # Safety
// `cycle` is null or a handle from `hypha_cycle_create` that is not destroyed yet.
void hypha_cycle_destroy(struct HyphaCycle *cycle);

// Open a managed receiver that stores accepted message bytes in bounded shared
// history. Success transfers `subscriber`; failure leaves it to the caller. A null
// `subscriber` makes an unwired input, which captures as `NeverArrived`.
//
// `InvalidArgument`: null `waitset` or `out`, or a subscriber of another node.
// `InvalidTopic`: a subscriber of a pattern (`/*/state`).
// `InvalidOperation`: the subscriber is attached to a `WaitSet`, was read by an owning
// receive, or belongs to another input source. `InvalidState`: another thread inside a call or a run on the `WaitSet`.
// `ResourceLimit`: no room for another source. The caller destroys the handle with
// `hypha_input_source_destroy`.
//
// # Safety
// `waitset` must be live, `subscriber` null or live, and `out` writable.
HyphaStatus hypha_input_source_create(struct HyphaWaitSet *waitset,
                                      struct HyphaSubscriber *subscriber,
                                      struct HyphaInputSource **out);

// Release the source handle. Null does nothing. A destroy never fails and the handle is never
// valid afterwards. A cycle that binds the source keeps its subscriber and history alive until
// that cycle is destroyed, so the handle of a bound source is released at any time. For a source
// no cycle binds, a `WaitSet` that another thread is inside frees the receiver and the history
// at the next safe point of the thread that holds the `WaitSet`: the start of its next
// `hypha_waitset_next`, the end of its `hypha_waitset_done`, or the end of its run.
//
// # Safety
// `source` is null or a live source handle.
void hypha_input_source_destroy(struct HyphaInputSource *source);

// Read and check the route manifest at `path` (`path_len` bytes of UTF-8, no
// terminator). `NotAvailable` when the file cannot be read, `InvalidArgument` when it is
// not a valid manifest or an argument is null; `hypha_last_error` gives the reason.
//
// # Safety
// `path` is null or `path_len` readable bytes. `out` is null or writable. The caller
// releases the manifest with `hypha_fieldbus_manifest_destroy`; plans compiled from it
// stay valid.
HyphaStatus hypha_fieldbus_manifest_load(const char *path,
                                         size_t path_len,
                                         struct HyphaFieldbusManifest **out);

// Release a manifest. Null is allowed and does nothing. A plan compiled from it stays
// valid.
//
// # Safety
// `manifest` comes from `hypha_fieldbus_manifest_load` and is not used afterwards.
void hypha_fieldbus_manifest_destroy(struct HyphaFieldbusManifest *manifest);

// Write the manifest-wide settings to `out`. `InvalidArgument` for a null argument.
//
// # Safety
// `manifest` is null or a live manifest. `out` is null or writable.
HyphaStatus hypha_fieldbus_manifest_info(const struct HyphaFieldbusManifest *manifest,
                                         struct HyphaFieldbusManifestInfo *out);

// Write the settings of route `route` to `out`. `InvalidArgument` for a null argument or
// an index past the last route.
//
// # Safety
// `manifest` is null or a live manifest. `out` is null or writable.
HyphaStatus hypha_fieldbus_route_info(const struct HyphaFieldbusManifest *manifest,
                                      size_t route,
                                      struct HyphaFieldbusRouteInfo *out);

// Write endpoint parameter `param` of route `route` to `out`. `InvalidArgument` for a
// null argument or an index past the last route or parameter.
//
// # Safety
// `manifest` is null or a live manifest. `out` is null or writable.
HyphaStatus hypha_fieldbus_endpoint_param_info(const struct HyphaFieldbusManifest *manifest,
                                               size_t route,
                                               size_t param,
                                               struct HyphaFieldbusEndpointParamInfo *out);

// Write field `field` of route `route` to `out`. `InvalidArgument` for a null argument or
// an index past the last route or field.
//
// # Safety
// `manifest` is null or a live manifest. `out` is null or writable.
HyphaStatus hypha_fieldbus_field_info(const struct HyphaFieldbusManifest *manifest,
                                      size_t route,
                                      size_t field,
                                      struct HyphaFieldbusFieldInfo *out);

// Compile route `route` of `manifest` on `node` against the schema of the topic's live
// stream. `InvalidArgument` for a null argument, an index past the last route or a route
// the schema refuses; `InvalidSchema` for a topic of two schemas; `NotAvailable` when no
// live stream has opened the topic yet; `InvalidState` inside a `WaitSet` run.
// `hypha_last_error` gives the reason.
//
// # Safety
// `node` and `manifest` are null or live handles. `out` is null or writable. The caller
// releases the plan with `hypha_fieldbus_plan_destroy`.
HyphaStatus hypha_fieldbus_plan_compile(const struct HyphaNode *node,
                                        const struct HyphaFieldbusManifest *manifest,
                                        size_t route,
                                        struct HyphaFieldbusPlan **out);

// Release a plan. Null is allowed and does nothing.
//
// # Safety
// `plan` comes from `hypha_fieldbus_plan_compile` and is not used afterwards.
void hypha_fieldbus_plan_destroy(struct HyphaFieldbusPlan *plan);

// Write the plan's ROS type and sizes to `out`. `InvalidArgument` for a null argument.
//
// # Safety
// `plan` is null or a live plan. `out` is null or writable.
HyphaStatus hypha_fieldbus_plan_info(const struct HyphaFieldbusPlan *plan,
                                     struct HyphaFieldbusPlanInfo *out);

// Translate the fieldbus bytes `input` (`input_len`) into one ROS 1 message in `out`
// (`out_capacity` bytes, at least `message_len` of the plan info); `*written` receives
// its length. `InvalidFrame` for a dataset of the wrong size or a value out of range,
// `CorruptPayload` for a failed integrity check, `TooLarge` for a small `out`,
// `InvalidArgument` for a null argument or for an `out` that overlaps `input`. Nothing in
// `out` is valid after a refusal.
//
// # Safety
// `plan` is null or a live plan. `input` is null or `input_len` readable bytes; `out` is
// null or `out_capacity` writable bytes. The two ranges must not overlap: the call refuses
// an overlap before it reads. `written` is null or writable.
HyphaStatus hypha_fieldbus_execute_rx(const struct HyphaFieldbusPlan *plan,
                                      const uint8_t *input,
                                      size_t input_len,
                                      uint8_t *out,
                                      size_t out_capacity,
                                      size_t *written);

// Translate the ROS 1 message `input` (`input_len`) into the dataset `out`
// (`out_capacity` bytes, at least `dataset_size` of the plan info); `*written` receives
// its length. The message counts as an arrival of the route's bus input at the
// framework clock's now (`hypha_fieldbus_plan_health`). `InvalidFrame` for a message
// that is not one of the type or holds a value out of range, `TooLarge` for a small
// `out`, `InvalidArgument` for a null argument or for an `out` that overlaps `input`.
//
// # Safety
// `plan` is null or a live plan no other thread uses during the call. `input` is null or
// `input_len` readable bytes; `out` is null or `out_capacity` writable bytes. The two
// ranges must not overlap: the call refuses an overlap before it reads. `written` is null
// or writable.
HyphaStatus hypha_fieldbus_execute_tx(struct HyphaFieldbusPlan *plan,
                                      const uint8_t *input,
                                      size_t input_len,
                                      uint8_t *out,
                                      size_t out_capacity,
                                      size_t *written);

// Write the health of the route's bus input at the framework clock's now, as a cycle input's
// capture reports it: the verdict to `*verdict`, and the flags `*stagnant` and `*late`.
// The verdict is one of the `HYPHA_CYCLE_VERDICT_*` values: never arrived while no
// message was accepted, stale when the last one is older than the manifest's
// `silence_ms`, else usable. `*late` is 1 exactly when the verdict is stale (an input that
// never arrived is not late). `*stagnant` is 1 when the alive field kept one value for longer
// than `stagnation_ms`, whatever the verdict. A flag is 0 or 1. `Ok` means all three outputs
// are written. A null argument is `InvalidArgument` and nothing is written.
//
// # Safety
// `plan` is null or a live plan no other thread writes during the call. `verdict` is null
// or writable storage for one `uint32_t`, `stagnant` and `late` for one `uint8_t` each;
// the caller owns all three, and the plan keeps no pointer to them.
HyphaStatus hypha_fieldbus_plan_health(const struct HyphaFieldbusPlan *plan,
                                       uint32_t *verdict,
                                       uint8_t *stagnant,
                                       uint8_t *late);

// Decide how a process ends after `failure` ended `phase`, and log the error that escaped
// a phase (`node failed in <phase>: <what>`, at level error, module `hypha`).
//
// `phase` is a `HyphaLifecyclePhase` and `failure` a `HyphaLifecycleFailure`. `status` is a
// `HyphaStatus` and is read for `RunEnded` only: `HYPHA_STATUS_OK` is a clean stop,
// `HYPHA_STATUS_CLOCK_REWOUND` a restart, any other status a failed run. `what` is the text
// of the error that escaped, `what_len` bytes, not terminated, any bytes; it is logged for
// `ConfigError` and `Exception` only. Null is valid with a length of zero.
//
// `*out_exit` receives the exit code: one of `HYPHA_EXIT_*`. `*out_restart` receives 1 when
// simulated time went back and the caller builds the node again instead of exiting; then
// `*out_exit` holds `HYPHA_EXIT_RUNTIME`, the code of a caller that cannot restart. Otherwise
// it receives 0. `Ok` fills both. `InvalidArgument`, with a reason for `hypha_last_error`
// and both outputs untouched: a null output, an unknown phase, failure or status, or a null
// `what` with a length above zero.
//
// # Safety
// `what` is null or points to `what_len` readable bytes. `out_exit` and `out_restart` are
// null or point to writable storage for one value each.
HyphaStatus hypha_lifecycle_end(uint32_t phase,
                                uint32_t failure,
                                int32_t status,
                                const char *what,
                                size_t what_len,
                                int32_t *out_exit,
                                uint8_t *out_restart);

// Borrow a payload buffer of `payload_size` bytes for one sample.
//
// On `Ok`, `*out` is the loan and `*out_payload` points to exactly `payload_size`
// writable bytes, valid until the loan is sent or dropped; both are null on any other
// status. The caller owns the loan and releases it with `hypha_loan_send` or
// `hypha_loan_drop`. A null `publisher`, `out` or `out_payload` is `InvalidArgument`.
// `InvalidState` once the node that made the publisher was destroyed
// (`hypha_node_destroy`): nothing is sent on a node that has left the bus.
//
// # Safety
// `publisher` must come from `hypha_publish_with_qos`. `out` and `out_payload` each
// point to one writable pointer.
HyphaStatus hypha_publisher_loan_frame(struct HyphaPublisher *publisher,
                                       size_t payload_size,
                                       struct HyphaLoan **out,
                                       uint8_t **out_payload);

// Borrow a payload buffer as `hypha_publisher_loan_frame` does, for a loan the caller may
// ask for again: a refusal takes no sequence number, so subscribers count no lost frame.
//
// `PoolExhausted` when the pool has no free buffer, `LoanLimit` when the publisher's
// callers hold all its loans (send or drop one, then ask again); every other status, the
// outputs and the safety rules are those of `hypha_publisher_loan_frame`. The bytes are
// zeros. The C++ typed loan (`Publisher<M>::loan`) uses it.
//
// # Safety
// As `hypha_publisher_loan_frame`.
HyphaStatus hypha_publisher_reserve_frame(struct HyphaPublisher *publisher,
                                          size_t payload_size,
                                          struct HyphaLoan **out,
                                          uint8_t **out_payload);

// Shorten a loan to its first `payload_size` bytes before it is sent, for a message
// that came out shorter than the bytes it reserved.
//
// The bytes kept stay where they are, and the payload pointer from
// `hypha_publisher_loan_frame` stays valid; subscribers receive `payload_size` bytes.
// The slot keeps its size in the pool; the frame header's `payload_len` carries the
// shorter length, and the CRC covers exactly those bytes. A null `loan` and a `payload_size` longer than the
// loan are `InvalidArgument`, and the loan is unchanged. It may be called more than once.
//
// # Safety
// `loan` must come from `hypha_publisher_loan_frame` and not yet be sent or dropped.
HyphaStatus hypha_loan_shrink(struct HyphaLoan *loan,
                              size_t payload_size);

// Send a filled loan. The loan is released whatever the result.
//
// The framework send time is `framework_sent_nanos` when it is zero or more, else
// framework time on the calling thread: the time of the cycle step or the replayed
// callback that sends, else the framework clock. A null `loan` returns `InvalidArgument`.
// `InvalidState`, and nothing sent, once the publisher's node was destroyed.
//
// # Safety
// `loan` must come from `hypha_publisher_loan_frame` and must not be used afterwards.
HyphaStatus hypha_loan_send(struct HyphaLoan *loan,
                            int64_t framework_sent_nanos);

// Release a loan without sending it, as when serialisation fails. Null is allowed.
//
// # Safety
// `loan` must come from `hypha_publisher_loan_frame` and must not be used afterwards.
void hypha_loan_drop(struct HyphaLoan *loan);

// Register a module by name; the same name gives the same identifier. Once 256 modules
// (`default` included) exist, a new name gives `HYPHA_STATUS_RESOURCE_LIMIT`, `out`
// untouched and the reason for `hypha_last_error`. A name has 1 to 64 bytes from `A-Z`,
// `a-z`, `0-9`, `_` and `/`. `InvalidArgument` for a null `out` or an invalid name.
//
// # Safety
// `name` holds `name_len` bytes. `out` points to writable storage for one identifier.
HyphaStatus hypha_log_module_register(const char *name,
                                      size_t name_len,
                                      HyphaLogModule *out);

// Write 1 to `out` when a line at `level` (a [`HyphaLogLevel`] value) reaches at least one
// target, otherwise 0, as for an unknown module. Lock-free. `InvalidArgument`: a null `out`
// or an unknown `level`, and `out` is left unchanged. A success leaves `hypha_last_error` as
// it is, so a caller may log a failure before it reads the reason.
//
// # Safety
// `out` is null or writable.
HyphaStatus hypha_log_enabled(HyphaLogModule module,
                              uint32_t level,
                              uint8_t *out);

// Write one line at `level`, a [`HyphaLogLevel`] value. The text need not be UTF-8; a message
// above 16 KiB is cut. `InvalidArgument`: an unknown `level`, or a null `text` with a
// `text_len` above zero. `Ok` for every other line, also one that no target takes (an
// unknown module, the level off). A refused line is counted. A success leaves
// `hypha_last_error` as it is, so a caller may log a failure before it reads the reason.
//
// # Safety
// `text` must be null, or point to `text_len` readable bytes.
HyphaStatus hypha_log_write(HyphaLogModule module,
                            uint32_t level,
                            const char *text,
                            size_t text_len);

// Write the name of `node` (`node.name` when the parameter file sets it) to `out`.
// `TooLarge` when `capacity` is too small; `out_len` then holds the length, and no
// byte is written.
//
// # Safety
// `node` is live. `out` is null or `capacity` writable bytes. `out_len` points to a
// writable `size_t`.
HyphaStatus hypha_node_name(const struct HyphaNode *node,
                            char *out,
                            size_t capacity,
                            size_t *out_len);

// Create a node called `name`: `[a-z][a-z0-9_]`, at most 64 bytes, that no live node of
// another process in the domain holds (`InvalidState`), or a CLI tool name `_hyphacli_`
// plus a node name (64 bytes in all), which any number of processes may hold. A
// non-null `config` (still owned by the caller) supplies the parameters; a zero
// `parameter_file_len` shares them, a nonzero one must name the file the configuration
// was loaded from (`InvalidArgument` otherwise, and the log names both files): a process
// reads one parameter file. A null `config` loads `parameter_file`, or none when the
// length is 0. `Backend`: the dead run of its own name cannot be reclaimed.
// # Safety
// `name` points to `name_len` bytes, `parameter_file` to `parameter_file_len` bytes when
// nonzero; `config` is null or live; `out` points to one writable pointer. The caller
// releases the node with `hypha_node_destroy`.
HyphaStatus hypha_node_create(const char *name,
                              size_t name_len,
                              const char *parameter_file,
                              size_t parameter_file_len,
                              const struct HyphaConfig *config,
                              struct HyphaNode **out);

// Release a node. Passing null is allowed and does nothing.
//
// # Safety
// `node` must come from `hypha_node_create` and must not be used afterwards.
// Every endpoint made from it must be released first.
void hypha_node_destroy(struct HyphaNode *node);

// Write 1 to `out` while the node has not been asked to stop, by `hypha_node_shutdown` or by
// SIGINT or SIGTERM, which stop every node of the process for good, else 0.
// `InvalidArgument`: a null `node` or `out`, and `out` is left unchanged.
//
// # Safety
// `node` must come from `hypha_node_create`, or be null. `out` is null or writable.
HyphaStatus hypha_node_ok(const struct HyphaNode *node,
                          uint8_t *out);

// Ask the node to stop: `hypha_node_ok` then writes 0 for it. Null does nothing.
//
// # Safety
// `node` must come from `hypha_node_create`, or be null.
void hypha_node_shutdown(struct HyphaNode *node);

// Report the checks of `owner` to `node`: named facts of the application (the device is
// connected, the fix is held), each with a level and a message, which `~/state` carries
// in `hypha_msgs/NodeState.checks`. A check at `ERROR` or `STALE` makes the state of the
// node `DEGRADED`, as a required input that is not ok does; `WARN` and `OK` show and
// change nothing else.
//
// The call replaces the whole set that `owner` reported before; `count` 0 removes it. An
// owner is any number its caller picks and keeps (`hypha::DiagnosticUpdater` uses its
// own address); owners do not see each other's checks, and a name may repeat. At most 64
// checks in all, each name 1 to 128 bytes and each message at most 256 bytes, a longer one
// cut and ended in `...`. `InvalidArgument`: a null `node`, a null `checks` with a count,
// a null text with a length, text that is not UTF-8, an empty or too long name or a level
// above 3. `TooLarge`: more than 64 checks in all. A refused call changes nothing and
// records its reason for `hypha_last_error`. The texts are copied; the caller keeps them.
//
// # Safety
// `node` is live. `checks` is null or `count` readable `HyphaNodeCheck`, each with its
// `name` and `message` pointing to as many readable bytes as their lengths say.
HyphaStatus hypha_node_set_checks(const struct HyphaNode *node,
                                  uint64_t owner,
                                  const struct HyphaNodeCheck *checks,
                                  size_t count);

// Judge the required inputs of `node` now and copy its state into `out` as a ROS 1
// serialized `hypha_msgs/NodeState`. It logs and changes nothing.
//
// `out_len` receives the length. When `capacity` is smaller, nothing is copied and
// `TooLarge` is returned. `out` may be null only when `capacity` is 0. The caller owns
// `out`.
//
// # Safety
// `node` is live. `out` is null or `capacity` writable bytes. `out_len` points to a
// writable `size_t`. Call it on the thread that runs the node, or while none does.
HyphaStatus hypha_node_state(const struct HyphaNode *node,
                             uint8_t *out,
                             size_t capacity,
                             size_t *out_len);

// Take one listing of the bus: every node the registry knows, and every stream of the
// domain with its publishers and subscribers outside `node`. A topic of two schemas is
// listed twice. The counts go to `node_count` and `topic_count`; read the entries with
// `hypha_graph_node` and `hypha_graph_topic`. The caller owns `*out` and releases it with
// `hypha_graph_destroy`. `*out` is set to null first, so it is null after any error.
// `InvalidArgument`: a null argument. `Backend`: the registry or the services cannot be
// read. `InvalidFrame`: a topic name could not be listed.
//
// # Safety
// `node` is live or null. `out`, `node_count` and `topic_count` are null or writable.
HyphaStatus hypha_graph_snapshot(const struct HyphaNode *node,
                                 struct HyphaGraph **out,
                                 size_t *node_count,
                                 size_t *topic_count);

// Take one listing of the nodes the registry knows, without a node of this process: it
// holds no stream. The count goes to `node_count`; read the entries with
// `hypha_graph_node`. The caller owns `*out` and releases it with `hypha_graph_destroy`.
// `*out` is set to null first, so it is null after any error. `InvalidArgument`: a null
// argument. `Backend`: the registry cannot be read.
//
// # Safety
// `out` and `node_count` are null or writable.
HyphaStatus hypha_graph_snapshot_nodes(struct HyphaGraph **out,
                                       size_t *node_count);

// Read node `index` of `graph` into `info`. Its strings stay valid until
// `hypha_graph_destroy`. `InvalidArgument`: a null argument, or `index` not below the
// count `hypha_graph_snapshot` gave.
//
// # Safety
// `graph` is null or comes from `hypha_graph_snapshot` and is not destroyed. `info` is
// null or writable.
HyphaStatus hypha_graph_node(const struct HyphaGraph *graph,
                             size_t index,
                             struct HyphaNodeInfo *info);

// Read stream `index` of `graph` into `info`. Its name stays valid until
// `hypha_graph_destroy`. `InvalidArgument`: a null argument, or `index` not below the
// count `hypha_graph_snapshot` gave.
//
// # Safety
// `graph` is null or comes from `hypha_graph_snapshot` and is not destroyed. `info` is
// null or writable.
HyphaStatus hypha_graph_topic(const struct HyphaGraph *graph,
                              size_t index,
                              struct HyphaTopicInfo *info);

// Release a listing and every string read from it. Passing null is allowed and does
// nothing.
//
// # Safety
// `graph` is null or comes from `hypha_graph_snapshot`, and is not used afterwards.
void hypha_graph_destroy(struct HyphaGraph *graph);

// Checks that `topic` is a canonical public topic name. `InvalidTopic`: a name the
// transport would refuse. `InvalidArgument`: a null or non-UTF-8 input.
//
// # Safety
// `topic` must point to `topic_len` readable bytes.
HyphaStatus hypha_topic_validate_public_name(const char *topic,
                                             size_t topic_len);

// Publish `topic` with the endpoint `options`.
//
// With `options.latch` 1, a late subscriber still receives the most recent samples; 0
// switches that off, and any other value is `InvalidArgument`. `InvalidTopic`: a `definition` that does not match `md5`, or a `~/` topic on
// a CLI tool node. `InvalidArgument`: a null `node`, `options` or `out`.
// # Safety
// `topic`, `data_type`, `md5` and `definition` point to their lengths of bytes.
// `options` points to an initialized [`HyphaPublisherOptions`]. `node` is null or a live
// node handle. `out` is null or writable. The caller releases the publisher with
// `hypha_publisher_destroy`.
HyphaStatus hypha_publish_with_qos(struct HyphaNode *node,
                                   const char *topic,
                                   size_t topic_len,
                                   const char *data_type,
                                   size_t data_type_len,
                                   const char *md5,
                                   size_t md5_len,
                                   const char *definition,
                                   size_t definition_len,
                                   const struct HyphaPublisherOptions *options,
                                   struct HyphaPublisher **out);

// Release a publisher. Passing null is allowed and does nothing.
//
// # Safety
// `publisher` must come from `hypha_publish_with_qos` and must not be used afterwards.
// Every loan taken from it must be released first.
void hypha_publisher_destroy(struct HyphaPublisher *publisher);

// Write the number of subscribers connected to the publisher's topic to `out`.
// `InvalidArgument`: a null `publisher` or `out`, and `out` is left unchanged.
// `NotAvailable`: the transport cannot count them.
//
// # Safety
// `publisher` must come from `hypha_publish_with_qos`, or be null. `out` is null or
// writable.
HyphaStatus hypha_publisher_subscriber_count(const struct HyphaPublisher *publisher,
                                             size_t *out);

// Create a headless cycle for a step test, with no node and no bus. `config` is null or a
// live configuration handle. `triggered` is 1 for a triggered cycle (which allows
// `setDeadline()`) and 0 for a rate cycle; any other value is `InvalidArgument`.
//
// `*out` (null on refusal) is owned by the caller and freed with `hypha_step_cycle_destroy`.
// `InvalidArgument`: null `out`, or a `triggered` that is not 0 or 1.
//
// # Safety
// `config` is null or live for the call. `out` is null or writable.
HyphaStatus hypha_step_cycle_create(const struct HyphaConfig *config,
                                    uint8_t triggered,
                                    struct HyphaStepCycle **out);

// Destroy `cycle` and all its fed inputs and outputs; a step it has open ends with it. Null
// does nothing. A destroy never fails. A library built without the `testing` feature hands out
// no handle, so a non-null `cycle` is never valid there.
//
// # Safety
// `cycle` is null or a live handle that no thread uses during the call.
void hypha_step_cycle_destroy(struct HyphaStepCycle *cycle);

// Bind an input port described by `spec` to `cycle`. `*out_index` receives its binding index;
// `*out_enabled` receives 1 when enabled and 0 when switched off by `optionalTopic`.
//
// `InvalidArgument`, `InvalidTopic`, or `InvalidSchema` for a malformed optional port table
// (with reason recorded in `hypha_last_error`). `InvalidArgument` also for a flag of `spec`,
// or its `options.optional`, that is not 0 or 1.
//
// # Safety
// `cycle` is live; `spec` is readable with its name bytes; `out_index` and `out_enabled` are
// writable.
HyphaStatus hypha_step_cycle_bind_input(struct HyphaStepCycle *cycle,
                                        const struct HyphaStepInputSpec *spec,
                                        uint32_t *out_index,
                                        uint8_t *out_enabled);

// Bind an output port described by `spec` to `cycle`. `*out_index` receives its output index;
// `*out_enabled` receives 1 when enabled and 0 when switched off by `optionalTopic`.
// `InvalidArgument` for a flag of `spec` that is not 0 or 1.
//
// # Safety
// `cycle` is live; `spec` is readable with its name bytes; `out_index` and `out_enabled` are
// writable.
HyphaStatus hypha_step_cycle_bind_output(struct HyphaStepCycle *cycle,
                                         const struct HyphaStepOutputSpec *spec,
                                         uint32_t *out_index,
                                         uint8_t *out_enabled);

// How many encoded payloads output `output` sent in the last step, to `*out` (zero first).
// `InvalidArgument`: a null `cycle` or `out`, or an unknown `output`.
//
// # Safety
// `cycle` is a live handle. `out` is null or writable.
HyphaStatus hypha_step_cycle_sent_count(const struct HyphaStepCycle *cycle,
                                        uint32_t output,
                                        size_t *out);

// The encoded payload number `index` that output `output` sent in the last step, in send
// order, as a `HyphaStepPayload` in `*out` (cleared first). The bytes belong to the harness
// and stay valid until the next `hypha_step_cycle_begin` or `hypha_step_cycle_destroy`; an
// empty payload has a null `data` and a zero `len`. `InvalidArgument`: a null `cycle` or
// `out`, an unknown `output`, or an `index` past the count.
//
// # Safety
// `cycle` is a live handle. `out` is null or writable.
HyphaStatus hypha_step_cycle_sent_message(const struct HyphaStepCycle *cycle,
                                          uint32_t output,
                                          size_t index,
                                          struct HyphaStepPayload *out);

// Read the armed wake-up deadline of `cycle`: `*out_armed` is 1 and `*out_nanos` holds the
// instant when armed, else `*out_armed` is 0 and `*out_nanos` is 0.
//
// # Safety
// `cycle` is live; `out_armed` and `out_nanos` are writable.
HyphaStatus hypha_step_cycle_deadline(const struct HyphaStepCycle *cycle,
                                      uint8_t *out_armed,
                                      int64_t *out_nanos);

// Resolve the `silence_ms` limit of input `binding` in nanoseconds (0 for untimed).
//
// `InvalidState` when the port reads a table and no configuration is loaded; `NotAvailable`
// when `silence_ms` is missing; `InvalidArgument` for an unknown binding or an invalid limit.
//
// # Safety
// `cycle` is live; `out_silence_nanos` is writable.
HyphaStatus hypha_step_cycle_input_silence(const struct HyphaStepCycle *cycle,
                                           uint32_t binding,
                                           int64_t *out_silence_nanos);

// Deliver `count` encoded `payloads` to input `binding`, sent at `sent_nanos`, judged on the
// next step by the port's `silence_ms`. When `out_silence_nanos` is non-null it receives the
// resolved silence limit in nanoseconds.
//
// `InvalidState`: disabled input or missing configuration. `NotAvailable` / `InvalidArgument`:
// missing or invalid `silence_ms`, null `cycle`, null `payloads` with `count > 0`.
//
// # Safety
// `cycle` is live; `payloads` holds `count` valid payload slices; `out_silence_nanos` is null
// or writable.
HyphaStatus hypha_step_cycle_deliver_input(struct HyphaStepCycle *cycle,
                                           uint32_t binding,
                                           const struct HyphaStepPayload *payloads,
                                           size_t count,
                                           int64_t sent_nanos,
                                           int64_t *out_silence_nanos);

// Apply one direct input state action (`HYPHA_STEP_SET_*`) to input `binding` and write the
// resulting state of the binding to `*out_state`, as `hypha_cycle_image_binding` writes it,
// when `out_state` is not null. The caller owns `*out_state` and sets its `size` to
// `sizeof(HyphaInputState)`; a wrong `size` is `InvalidArgument` and the action is not
// applied. `payloads` / `count` are read only for `HYPHA_STEP_SET_USABLE`.
//
// # Safety
// `cycle` is live; `payloads` holds `count` valid entries for `HYPHA_STEP_SET_USABLE`;
// `out_state` is null or one writable `HyphaInputState` whose `size` is initialised.
HyphaStatus hypha_step_cycle_set_input(struct HyphaStepCycle *cycle,
                                       uint32_t binding,
                                       uint32_t action,
                                       const struct HyphaStepPayload *payloads,
                                       size_t count,
                                       struct HyphaInputState *out_state);

// Subscribe to `topic` with `options` and record `data_type` (length 0: empty) in the node
// introspection. A topic carries one stream for each schema: with `expected_md5` the
// subscriber reads that schema's stream alone, and without one (length 0) every stream of
// the topic that exists at creation, polled, creating none (`NotAvailable` when there is
// none). `definition` (length 0: none) is the definition of `expected_md5`
// (length 0: none); with one, a non-empty `data_type` and a valid `expected_md5` are
// required (`InvalidSchema` otherwise). `InvalidArgument`: a null `node`, `options` or
// `out`, and a null `data_type`, `expected_md5` or `definition` with a length above zero. `InvalidTopic`: a `~/` topic on a CLI tool node.
// # Safety
// `topic`, `data_type`, `expected_md5` and `definition` point to their lengths of bytes.
// `options` points to an initialized [`HyphaSubscriberOptions`]. `node` is null or a live
// node handle. `out` is null or writable. The caller releases the subscriber with
// `hypha_subscriber_destroy`.
HyphaStatus hypha_subscribe_typed(struct HyphaNode *node,
                                  const char *topic,
                                  size_t topic_len,
                                  const char *data_type,
                                  size_t data_type_len,
                                  const char *expected_md5,
                                  size_t expected_md5_len,
                                  const char *definition,
                                  size_t definition_len,
                                  const struct HyphaSubscriberOptions *options,
                                  struct HyphaSubscriber **out);

// Write the state of `subscriber` to `*out`: the frames it lost before it read them by
// cause (`loss`), the frames it refused and its loan budget (`transport`). It is a bare
// reader: `has_capture` is 0 and the age rejections are 0. Each counter is read
// atomically, the whole not at one instant. Any thread may call it. `*out` is caller
// storage of one `HyphaInputState`, with nothing to destroy; the caller sets
// `out->size` to `sizeof(HyphaInputState)` and nothing else. `InvalidArgument`, with
// `*out` unwritten, when `subscriber` or `out` is null or `out->size` is another value.
//
// # Safety
// `subscriber` is null or live for the call. `out` is null or one writable
// `HyphaInputState` whose `size` is initialised.
HyphaStatus hypha_subscriber_state(const struct HyphaSubscriber *subscriber,
                                   struct HyphaInputState *out);

// Write the topic `subscriber` resolved at creation, and its length to `out_len`.
// `TooLarge` when `capacity` is too small; `out_len` then holds the length.
//
// # Safety
// `subscriber` is null or live. `out` is null or `capacity` writable bytes. `out_len`
// points to a writable `size_t`.
HyphaStatus hypha_subscriber_topic(const struct HyphaSubscriber *subscriber,
                                   char *out,
                                   size_t capacity,
                                   size_t *out_len);

// Release the caller's subscriber handle; a `WaitSet` registration that shares it keeps
// it alive until the detach. Null does nothing.
//
// # Safety
// `subscriber` must come from `hypha_subscribe_typed` and must not be used afterwards.
void hypha_subscriber_destroy(struct HyphaSubscriber *subscriber);

// Return this node's `WaitSet`, creating it on first use.
//
// The node owns it and it stays valid as long as the node; `hypha_node_destroy`
// releases it with its cycles and registrations.
//
// # Safety
// `node` must be a live node handle. `out` must be writable.
HyphaStatus hypha_node_default_waitset(struct HyphaNode *node,
                                       struct HyphaWaitSet **out);

// Attach a subscription: each sample `subscriber` takes comes out of `hypha_waitset_next`
// as a `HYPHA_WORK_SAMPLE` item. The registration shares the subscriber until the detach or
// the node's destruction; the caller's `hypha_subscriber_destroy` frees only its own handle,
// and the caller keeps the handle whatever the result. Writes the registration's id to
// `out`, zero first so that a refusal leaves zero. During a run, from the thread that pulls
// it, the registration joins at the next `hypha_waitset_next`.
//
// `InvalidArgument`: a null `waitset`, `subscriber` or `out`. `InvalidState`: another thread
// inside a call or a run on the `WaitSet`, or a subscriber another registration dispatches. `InvalidOperation`: a subscriber an
// owning receive claimed. `ResourceLimit`: the registration limit.
//
// # Safety
// `waitset` is live. `subscriber` is a live handle from `hypha_subscribe_typed`. `out` is
// writable.
HyphaStatus hypha_waitset_attach_subscription(struct HyphaWaitSet *waitset,
                                              struct HyphaSubscriber *subscriber,
                                              HyphaAttachmentId *out);

// Attach a timer on framework time: each due period comes out of `hypha_waitset_next` as a
// `HYPHA_WORK_TIMER` item with the periods missed since the previous one (0 on time). Writes
// the registration's id to `out`, zero first so that a refusal leaves zero.
//
// Simulated time earlier than the timer has seen fires nothing and ends the run with
// `ClockRewound`. During a run, from the thread that pulls it, the timer joins at the next
// `hypha_waitset_next`, and its first period comes one period after the attach.
//
// `InvalidArgument`: a null `waitset` or `out`, a `period_nanos` of zero or above the largest
// framework duration. `InvalidState`: another thread inside a call or a run on the
// `WaitSet`. `ResourceLimit`: the registration limit.
//
// # Safety
// `waitset` is live. `out` is writable.
HyphaStatus hypha_waitset_attach_timer(struct HyphaWaitSet *waitset,
                                       uint64_t period_nanos,
                                       HyphaAttachmentId *out);

// Remove a registration and release what it owns.
//
// During a run, from the thread that pulls it, the registration is never handed out again;
// an item already handed out stays valid until its `hypha_waitset_done`. From another thread
// during a run: `InvalidState`. An unknown registration: `InvalidArgument`.
//
// # Safety
// `waitset` must be a live handle.
HyphaStatus hypha_waitset_detach(struct HyphaWaitSet *waitset,
                                 HyphaAttachmentId attachment);

// Hand out the next work item of a run, or its end, as plain data in `out`.
//
// The first call opens a run and claims the `WaitSet` for the calling thread until the run
// ends; `limit_nanos` is read only then, and a nonzero value ends the run after that much
// host time (`HYPHA_RUN_REASON_DEADLINE`, status `Ok`). Zero means no limit. `out` is zeroed
// first. On `Ok`, `out->kind` is `HYPHA_WORK_SAMPLE`, `HYPHA_WORK_TIMER` or `HYPHA_WORK_STEP`,
// an item to work on and then give to `hypha_waitset_done` on this thread before the next
// call (for a step, its `token` names it in the image and emission calls), or
// `HYPHA_WORK_END`, with `out->report` filling in how the run ended, also when it failed. The
// next call after an end opens a new run. A call with an item still open ends the run with
// `InvalidState` in its report.
//
// `InvalidArgument`: a null `waitset` or `out`. `InvalidState`: a run inside a run, another
// thread inside a call or a run on the `WaitSet`, or a call from inside a cycle step of this
// run (the run goes on).
//
// # Safety
// `waitset` is live. `out` points to one writable `HyphaWork`.
HyphaStatus hypha_waitset_next(struct HyphaWaitSet *waitset,
                               uint64_t limit_nanos,
                               struct HyphaWork *out);

// Give back the work item `token` named, which the caller worked on, and release its
// sample.
//
// `result` is a `HyphaStatus` value: `HYPHA_STATUS_OK` goes on with the run, and any other
// status ends it as failed with that status, reported against the item's registration. For a
// step, `OK` also sends the messages it staged, and any other status returns their loans
// unsent. A
// value that is no status ends the run with `InvalidArgument`, and the call returns
// `InvalidArgument`. To stop the run without failing it, call `hypha_waitset_request_stop`.
//
// `InvalidArgument`: a null `waitset`, a `token` that is not the open item's (the item
// stays open), or a `result` that is no status. `InvalidState`: no item is open on this
// thread for this `WaitSet`, or another thread is inside a call or a run on it.
//
// # Safety
// `waitset` is live.
HyphaStatus hypha_waitset_done(struct HyphaWaitSet *waitset,
                               uint64_t token,
                               int32_t result);

// Ask a `WaitSet` to stop. Idempotent. With no run in progress it returns
// `InvalidState` and still records the stop, so the next run returns at once. Null:
// `InvalidArgument`.
//
// # Safety
// `waitset` must be a live handle. Any thread may call it on a running `WaitSet`.
HyphaStatus hypha_waitset_request_stop(struct HyphaWaitSet *waitset);

// Ask the run of a `WaitSet` to end as failed with [`HyphaStatus::ApplicationFailed`].
//
// Requests the stop as [`hypha_waitset_request_stop`] does, with its return values.
// The run that ends while it is recorded reports `HYPHA_RUN_REASON_RUNTIME_FAILED` with
// this status and clears it; recorded before a run, that run fails at once. A cycle
// step that returns while it is recorded sends none of its staged messages; outputs
// sent before a request from another thread stay sent.
// # Safety
// `waitset` must be a live handle or null. Any thread may call it on a running
// `WaitSet`.
HyphaStatus hypha_waitset_request_failure(struct HyphaWaitSet *waitset);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* HYPHA_FFI_H */
