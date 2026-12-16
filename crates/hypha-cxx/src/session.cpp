#include "hypha/backend/session.h"

#include "hypha/backend/abi.h"
#include "hypha/backend/introspection.h"
#include "hypha/backend/text_readers.h"
#include "hypha/detail/report.h"
#include "hypha/hypha_ffi.h"
#include "hypha/run_result.h"
#include "hypha/status.h"
#include "hypha_base/clock.h"

#include "session_internal.h"

#include <atomic>
#include <cstddef>
#include <cstdint>
#include <expected>
#include <iostream>
#include <memory>
#include <mutex>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace hypha::backend {

namespace ffi {

Session& session()
{
    static Session state;
    return state;
}

Handlers& handlers()
{
    static Handlers state;
    return state;
}

namespace {

#if defined(HYPHA_FEATURE_TESTING)
/// One sample of the attachment `work.attachment`, served by its subscription's callback.
/// The status is what the item answers: `HYPHA_STATUS_OK` goes on, a throw fails the run.
::HyphaStatus serveSample(const bridge::Work& work) noexcept
{
    const SubscriptionPtr subscription =
        handlers().find<SubscriptionPtr>(bridge::WorkKind::Sample, work.attachment);
    if (!subscription) {
        return HYPHA_STATUS_OK;
    }
    const bool isActive = subscription->active.load(std::memory_order_acquire);
    const bool cannotDeliver = !isActive || !subscription->callback;
    if (cannotDeliver) {
        return HYPHA_STATUS_OK;
    }
    const HyphaDelivery& delivery = *bridge::sampleOf(work);
    if (delivery.payload == nullptr) {
        subscription->notAFrame.note(
            "dropping a sample on '" + subscription->pattern + "': payload is not an hypha frame"
        );
        return HYPHA_STATUS_OK;
    }
    try {
        hypha::testing::RawSample sample;
        sample.topic = std::string_view(delivery.identity.topic, delivery.identity.topic_len);
        sample.schemaHash = delivery.identity.schema_hash;
        sample.bytes = std::span<const uint8_t>(delivery.payload, delivery.payload_len);
        sample.transportSent =
            hypha::Time::fromNanos(static_cast<int64_t>(delivery.identity.transport_sent_nanos));
        sample.frameworkSent =
            hypha::Time::fromNanos(static_cast<int64_t>(delivery.identity.framework_sent_nanos));
        sample.transportAge =
            hypha::Duration::fromNanos(static_cast<int64_t>(delivery.transport_age_nanos));
        subscription->callback(sample);
    } catch (...) {
        subscription->callbackFailures.note(
            "a subscription callback on '" + subscription->pattern + "' threw; the run failed"
        );
        return HYPHA_STATUS_PANIC;
    }
    return HYPHA_STATUS_OK;
}
#endif

/// One due period of the attachment `work.attachment`, served by its timer's callback.
::HyphaStatus serveTimer(const bridge::Work& work) noexcept
{
    const TimerPtr timer = handlers().find<TimerPtr>(bridge::WorkKind::Timer, work.attachment);
    if (!timer || !timer->active.load(std::memory_order_acquire)) {
        return HYPHA_STATUS_OK;
    }
    timer->missed.fetch_add(work.missed_periods, std::memory_order_relaxed);
    if (!timer->callback) {
        return HYPHA_STATUS_OK;
    }
    try {
        timer->callback();
    } catch (...) {
        timer->callbackFailures.note("a timer callback threw; the run failed");
        return HYPHA_STATUS_PANIC;
    }
    return HYPHA_STATUS_OK;
}

/// One step of the cycle `work.cycle`, served by its runner. A cycle with no runner fails.
::HyphaStatus serveStep(const bridge::Work& work) noexcept
{
    const CycleStepRunner run =
        handlers().find<CycleStepRunner>(bridge::WorkKind::Step, work.cycle);
    if (!run) {
        return HYPHA_STATUS_INVALID_STATE;
    }
    try {
        return run(work.token, work.step_time);
    } catch (...) {
        return HYPHA_STATUS_PANIC;
    }
}

}  // namespace

hypha::RunResult pullRun(bridge::WaitSet& waitset, uint64_t limitNanos)
{
    for (;;) {
        const bridge::Work work = bridge::waitset_next(waitset, limitNanos);
        if (work.status != HYPHA_STATUS_OK) {
            return hypha::RunResult::apiFailure(static_cast<::HyphaStatus>(work.status));
        }
        ::HyphaStatus answer = HYPHA_STATUS_BACKEND;
        switch (work.kind) {
            case bridge::WorkKind::End:
                return hypha::RunResult::fromReport(work.report);
#if defined(HYPHA_FEATURE_TESTING)
            case bridge::WorkKind::Sample:
                answer = serveSample(work);
                break;
#endif
            case bridge::WorkKind::Timer:
                answer = serveTimer(work);
                break;
            case bridge::WorkKind::Step:
                answer = serveStep(work);
                break;
            default:
                break;
        }
        const int done = bridge::waitset_done(waitset, work.token, answer);
        if (done != HYPHA_STATUS_OK) {
            return hypha::RunResult::apiFailure(static_cast<::HyphaStatus>(done));
        }
    }
}

}  // namespace ffi

std::string lastError()
{
    return readSizedText(&hypha_last_error).value_or(std::string{});
}

std::expected<std::string, hypha::Status>
readUnreadKeys(const bridge::Config& config, std::string_view prefix)
{
    return textOf(bridge::config_unread_keys(config, bridge::bytes(prefix)));
}

std::expected<std::string, hypha::Status>
readKeyHint(const bridge::Config& config, std::string_view key)
{
    return textOf(bridge::config_key_hint(config, bridge::bytes(key)));
}

std::expected<std::string, hypha::Status> readParamTopic(
    const bridge::Node&   node,
    bridge::PortDirection direction,
    std::string_view      name,
    bridge::TopicRule     rule,
    std::string*          reason
)
{
    const bridge::Text topic = bridge::param_topic(node, direction, bridge::bytes(name), rule);
    if (topic.status.code != HYPHA_STATUS_OK && reason != nullptr) {
        *reason = static_cast<std::string>(topic.status.reason);
    }
    return textOf(topic);
}

std::optional<std::string>
parameterFileConflict(const std::string& requested, const std::string& held)
{
    if (requested.empty() || requested == held) {
        return std::nullopt;
    }
    const std::string cannot = "'" + requested + "' is refused: a process reads one parameter file";
    if (held.empty()) {
        return "the process runs without a parameter file, so " + cannot
             + "; name no file to share the process configuration";
    }
    return "the process already loaded '" + held + "', so " + cannot + "; name '" + held
         + "' or no file to share it";
}

SessionLease::SessionLease(const std::string& name, const std::string& parameterFile)
{
    std::string  refusal;
    const Status status = init(name, parameterFile, nullptr, &refusal);
    this->joined_ = status == Status::Ok;
    if (!status.ok()) {
        throw StatusError(
            status,
            hypha::detail::failureText("node '" + name + "' creation", status, refusal),
            refusal
        );
    }
}

SessionLease::~SessionLease()
{
    if (this->joined_) {
        leave();
    }
}

Status init(
    const std::string& nodeName,
    const std::string& parameterFile,
    bool*              created,
    std::string*       refusal
)
{
    std::string abiDiagnostic;
    if (!verifyAbi(&abiDiagnostic)) {
        std::cerr << abiDiagnostic << '\n';
        return Status::InvalidState;
    }
    ffi::Session&                     state = ffi::session();
    const std::lock_guard<std::mutex> lock(state.mutex);
    if (state.shuttingDown) {
        return Status::InvalidState;
    }
    if (state.node.has_value() || state.config.has_value()) {
        if (const auto conflict = parameterFileConflict(parameterFile, state.parameterFile)) {
            if (refusal != nullptr) {
                *refusal = *conflict;
            }
            return Status::InvalidState;
        }
    }
    if (state.node.has_value()) {
        ++state.joined;
        return Status::Ok;
    }
    const bridge::NodeCreated made =
        state.config ? bridge::node_create_from(
                           bridge::bytes(nodeName), **state.config, bridge::bytes(parameterFile)
                       )
                     : bridge::node_create(bridge::bytes(nodeName), bridge::bytes(parameterFile));
    std::optional<rust::Box<bridge::Node>> node = bridge::adopt(made.node);
    if (!node) {
        return Status(bridge::code(made.status));
    }
    const std::expected<std::string, Status> name = textOf(bridge::node_name(**node));
    if (!name) {
        return Status::Backend;
    }
    state.name = *name;
    if (!state.config) {
        state.parameterFile = parameterFile;
    }
    state.node = std::move(node);
    state.joined = 1;
    if (created != nullptr) {
        *created = true;
    }
    return Status::Ok;
}

Status initConfig(const std::string& parameterFile, bool* created, std::string* refusal)
{
    std::string abiDiagnostic;
    if (!verifyAbi(&abiDiagnostic)) {
        std::cerr << abiDiagnostic << '\n';
        return Status::InvalidState;
    }
    ffi::Session&                     state = ffi::session();
    const std::lock_guard<std::mutex> lock(state.mutex);
    if (state.shuttingDown) {
        return Status::InvalidState;
    }
    const bool alreadyConfigured = state.node.has_value() || state.config.has_value();
    if (alreadyConfigured) {
        const auto conflict = parameterFileConflict(parameterFile, state.parameterFile);
        if (conflict && refusal != nullptr) {
            *refusal = *conflict;
        }
        return conflict ? Status::InvalidState : Status::Ok;
    }
    bridge::ConfigCreated made = bridge::config_create(bridge::bytes(parameterFile));
    std::optional<rust::Box<bridge::Config>> config = bridge::adopt(made.config);
    if (!config) {
        return Status(bridge::code(made.status));
    }
    state.parameterFile = parameterFile;
    state.config = std::move(config);
    if (created != nullptr) {
        *created = true;
    }
    return Status::Ok;
}

void shutdownConfig()
{
    ffi::Session&                            state = ffi::session();
    std::optional<rust::Box<bridge::Config>> config;
    {
        const std::lock_guard<std::mutex> lock(state.mutex);
        config.swap(state.config);
        if (!state.node.has_value()) {
            state.parameterFile.clear();
        }
    }
}

void shutdown()
{
    ffi::Session&                          state = ffi::session();
    std::optional<rust::Box<bridge::Node>> node;
    {
        const std::lock_guard<std::mutex> lock(state.mutex);
        if (state.shuttingDown) {
            return;
        }
        state.shuttingDown = true;
        node.swap(state.node);
        state.joined = 0;
        ++state.generation;
    }
    if (node) {
        bridge::node_shutdown(**node);
        // Dropping the box leaves the bus.
        node.reset();
    }
    {
        // The ids of the destroyed WaitSet mean nothing to the next one.
        ffi::Handlers&                    registry = ffi::handlers();
        ffi::Handlers                     gone;
        const std::lock_guard<std::mutex> lock(registry.mutex);
        gone.byItem.swap(registry.byItem);
    }
    {
        const std::lock_guard<std::mutex> lock(state.mutex);
        state.name.clear();
        if (!state.config) {
            state.parameterFile.clear();
        }
        state.shuttingDown = false;
    }
}

void leave()
{
    ffi::Session& state = ffi::session();
    bool          last = false;
    {
        const std::lock_guard<std::mutex> lock(state.mutex);
        if (state.joined == 0) {
            return;
        }
        --state.joined;
        last = state.joined == 0;
    }
    if (last) {
        shutdown();
    }
}

uint64_t sessionGeneration()
{
    ffi::Session&                     state = ffi::session();
    const std::lock_guard<std::mutex> lock(state.mutex);
    return state.generation;
}

void registerCycle(uint64_t id, CycleStepRunner run)
{
    ffi::Handlers&                    registry = ffi::handlers();
    const std::lock_guard<std::mutex> lock(registry.mutex);
    registry.byItem[{bridge::WorkKind::Step, id}] = std::move(run);
}

void unregisterCycle(uint64_t id)
{
    ffi::Handlers&                    registry = ffi::handlers();
    const std::lock_guard<std::mutex> lock(registry.mutex);
    registry.byItem.erase({bridge::WorkKind::Step, id});
}

bool ok()
{
    ffi::Session&                     state = ffi::session();
    const std::lock_guard<std::mutex> lock(state.mutex);
    return state.node.has_value() && bridge::node_ok(**state.node);
}

std::string nodeName()
{
    ffi::Session&                     state = ffi::session();
    const std::lock_guard<std::mutex> lock(state.mutex);
    return state.name;
}

bridge::Node* sessionNode()
{
    ffi::Session&                     state = ffi::session();
    const std::lock_guard<std::mutex> lock(state.mutex);
    return state.node ? &**state.node : nullptr;
}

HyphaNode* nodeHandle()
{
    const bridge::Node* node = sessionNode();
    return node != nullptr ? bridge::toC(*node) : nullptr;
}

const bridge::Config* configHandle()
{
    ffi::Session&                     state = ffi::session();
    const std::lock_guard<std::mutex> lock(state.mutex);
    if (state.node.has_value()) {
        return &bridge::node_config(**state.node);
    }
    return state.config ? &**state.config : nullptr;
}

bridge::WaitSet* defaultWaitSet()
{
    bridge::Node* node = sessionNode();
    if (node == nullptr) {
        return nullptr;
    }
    const bridge::DefaultWaitSet made = bridge::node_default_waitset(*node);
    return made.status.code == HYPHA_STATUS_OK ? made.waitset : nullptr;
}

RunResult run()
{
    bridge::WaitSet* waitset = defaultWaitSet();
    if (waitset == nullptr) {
        return RunResult::apiFailure(HYPHA_STATUS_INVALID_STATE);
    }
    return ffi::pullRun(*waitset, 0);
}

RunResult runWaitSetFor(bridge::WaitSet* waitset, Duration limit)
{
    if (waitset == nullptr) {
        return RunResult::apiFailure(HYPHA_STATUS_INVALID_STATE);
    }
    if (limit.nanos() <= 0) {
        return RunResult::apiFailure(HYPHA_STATUS_INVALID_ARGUMENT);
    }
    return ffi::pullRun(*waitset, static_cast<uint64_t>(limit.nanos()));
}

RunResult runFor(Duration limit)
{
    return runWaitSetFor(defaultWaitSet(), limit);
}

void runStop()
{
    bridge::WaitSet* waitset = defaultWaitSet();
    if (waitset == nullptr) {
        return;
    }
    static_cast<void>(bridge::waitset_request_stop(*waitset));
}

void runFail()
{
    bridge::WaitSet* waitset = defaultWaitSet();
    if (waitset == nullptr) {
        return;
    }
    static_cast<void>(bridge::waitset_request_failure(*waitset));
}

std::expected<std::vector<uint8_t>, Status> readNodeState(const bridge::Node& node)
{
    const bridge::NodeStateBytes state = bridge::node_state(node);
    if (state.status.code != HYPHA_STATUS_OK) {
        return std::unexpected(Status(bridge::code(state.status)));
    }
    return std::vector<uint8_t>(state.bytes.begin(), state.bytes.end());
}

Status setChecks(const bridge::Node& node, uint64_t owner, const std::vector<CheckText>& checks)
{
    std::vector<bridge::NodeCheck> rows;
    rows.reserve(checks.size());
    for (const CheckText& check : checks) {
        bridge::NodeCheck row{.name = {}, .level = check.level, .message = {}};
        for (const char byte : check.name) {
            row.name.push_back(static_cast<uint8_t>(byte));
        }
        for (const char byte : check.message) {
            row.message.push_back(static_cast<uint8_t>(byte));
        }
        rows.push_back(std::move(row));
    }
    return Status(
        bridge::code(
            bridge::node_set_checks(
                node, owner, rust::Slice<const bridge::NodeCheck>(rows.data(), rows.size())
            )
        )
    );
}

}  // namespace hypha::backend
