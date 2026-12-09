#include "hypha/backend/session.h"

#include "hypha/backend/abi.h"
#include "hypha/backend/introspection.h"
#include "hypha/backend/text_readers.h"
#include "hypha/detail/report.h"
#include "hypha/hypha_ffi.h"
#include "hypha/raw.h"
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

/// One sample of the attachment `work.attachment`, served by its subscription's callback.
/// The status is what the item answers: `HYPHA_STATUS_OK` goes on, a throw fails the run.
::HyphaStatus serveSample(const HyphaWork& work) noexcept
{
    SubscriptionPtr subscription;
    {
        Handlers&                         registry = handlers();
        const std::lock_guard<std::mutex> lock(registry.mutex);
        const auto                        found = registry.subscriptions.find(work.attachment);
        if (found != registry.subscriptions.end()) {
            subscription = found->second;
        }
    }
    if (!subscription) {
        return HYPHA_STATUS_OK;
    }
    const bool isActive = subscription->active.load(std::memory_order_acquire);
    const bool cannotDeliver = !isActive || !subscription->callback;
    if (cannotDeliver) {
        return HYPHA_STATUS_OK;
    }
    const HyphaDelivery& delivery = work.sample;
    if (delivery.payload == nullptr) {
        subscription->notAFrame.note(
            "dropping a sample on '" + subscription->pattern + "': payload is not an hypha frame"
        );
        return HYPHA_STATUS_OK;
    }
    try {
        hypha::RawSample sample;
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

/// One due period of the attachment `work.attachment`, served by its timer's callback.
::HyphaStatus serveTimer(const HyphaWork& work) noexcept
{
    TimerPtr timer;
    {
        Handlers&                         registry = handlers();
        const std::lock_guard<std::mutex> lock(registry.mutex);
        const auto                        found = registry.timers.find(work.attachment);
        if (found != registry.timers.end()) {
            timer = found->second;
        }
    }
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
::HyphaStatus serveStep(const HyphaWork& work) noexcept
{
    CycleStepRunner run;
    {
        Handlers&                         registry = handlers();
        const std::lock_guard<std::mutex> lock(registry.mutex);
        const auto                        found = registry.cycles.find(work.cycle);
        if (found != registry.cycles.end()) {
            run = found->second.run;
        }
    }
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

hypha::RunResult pullRun(HyphaWaitSet* waitset, uint64_t limitNanos)
{
    for (;;) {
        HyphaWork    work{};
        const Status status = hypha_waitset_next(waitset, limitNanos, &work);
        if (status != HYPHA_STATUS_OK) {
            return hypha::RunResult::apiFailure(status);
        }
        ::HyphaStatus answer = HYPHA_STATUS_BACKEND;
        switch (work.kind) {
            case HYPHA_WORK_END:
                return hypha::RunResult::fromReport(work.report);
            case HYPHA_WORK_SAMPLE:
                answer = serveSample(work);
                break;
            case HYPHA_WORK_TIMER:
                answer = serveTimer(work);
                break;
            case HYPHA_WORK_STEP:
                answer = serveStep(work);
                break;
            default:
                break;
        }
        const Status done = hypha_waitset_done(waitset, work.token, answer);
        if (done != HYPHA_STATUS_OK) {
            return hypha::RunResult::apiFailure(done);
        }
    }
}

}  // namespace ffi

std::string lastError()
{
    return readSizedText(&hypha_last_error).value_or(std::string{});
}

std::expected<std::string, hypha::Status> readNodeName(const HyphaNode* node)
{
    return readGrownText(::hypha_node_name, 64, node);
}

std::expected<std::string, hypha::Status>
readUnreadKeys(const HyphaConfig* config, std::string_view prefix)
{
    return readSizedText(::hypha_config_unread_keys, config, prefix.data(), prefix.size());
}

std::expected<std::string, hypha::Status>
readKeyHint(const HyphaConfig* config, std::string_view key)
{
    return readSizedText(::hypha_config_key_hint, config, key.data(), key.size());
}

std::expected<std::string, hypha::Status>
readParamTopic(const HyphaNode* node, uint32_t direction, std::string_view name, uint32_t rule)
{
    return readGrownText(::hypha_param_topic, 256, node, direction, name.data(), name.size(), rule);
}

std::expected<std::string, hypha::Status> readSubscriberTopic(const HyphaSubscriber* subscriber)
{
    return readGrownText(::hypha_subscriber_topic, 256, subscriber);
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
    if (state.node != nullptr || state.config != nullptr) {
        if (const auto conflict = parameterFileConflict(parameterFile, state.parameterFile)) {
            if (refusal != nullptr) {
                *refusal = *conflict;
            }
            return Status::InvalidState;
        }
    }
    if (state.node != nullptr) {
        ++state.joined;
        return Status::Ok;
    }
    HyphaNode*          node = nullptr;
    const ::HyphaStatus status = hypha_node_create(
        nodeName.data(),
        nodeName.size(),
        parameterFile.data(),
        parameterFile.size(),
        state.config,
        &node
    );
    if (status != HYPHA_STATUS_OK) {
        return Status(status);
    }
    const std::expected<std::string, Status> name = readNodeName(node);
    if (!name) {
        hypha_node_destroy(node);
        return Status::Backend;
    }
    state.name = *name;
    if (state.config == nullptr) {
        state.parameterFile = parameterFile;
    }
    state.node = node;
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
    const bool alreadyConfigured = state.node != nullptr || state.config != nullptr;
    if (alreadyConfigured) {
        const auto conflict = parameterFileConflict(parameterFile, state.parameterFile);
        if (conflict && refusal != nullptr) {
            *refusal = *conflict;
        }
        return conflict ? Status::InvalidState : Status::Ok;
    }
    HyphaConfig*        config = nullptr;
    const ::HyphaStatus status =
        hypha_config_create(parameterFile.data(), parameterFile.size(), &config);
    if (status != HYPHA_STATUS_OK) {
        return Status(status);
    }
    state.parameterFile = parameterFile;
    state.config = config;
    if (created != nullptr) {
        *created = true;
    }
    return Status::Ok;
}

void shutdownConfig()
{
    ffi::Session& state = ffi::session();
    HyphaConfig*  config = nullptr;
    {
        const std::lock_guard<std::mutex> lock(state.mutex);
        config = state.config;
        state.config = nullptr;
        if (state.node == nullptr) {
            state.parameterFile.clear();
        }
    }
    if (config != nullptr) {
        hypha_config_destroy(config);
    }
}

void shutdown()
{
    ffi::Session& state = ffi::session();
    HyphaNode*    node = nullptr;
    {
        const std::lock_guard<std::mutex> lock(state.mutex);
        if (state.shuttingDown) {
            return;
        }
        state.shuttingDown = true;
        node = state.node;
        state.node = nullptr;
        state.joined = 0;
        ++state.generation;
    }
    if (node != nullptr) {
        hypha_node_shutdown(node);
        hypha_node_destroy(node);
    }
    {
        // The ids of the destroyed WaitSet mean nothing to the next one.
        ffi::Handlers&                    registry = ffi::handlers();
        ffi::Handlers                     gone;
        const std::lock_guard<std::mutex> lock(registry.mutex);
        gone.subscriptions.swap(registry.subscriptions);
        gone.timers.swap(registry.timers);
        gone.cycles.swap(registry.cycles);
        // The WaitSet is gone with its cycles: this only frees the handles it refused to destroy.
        for (const auto& [id, entry] : gone.cycles) {
            if (entry.undestroyed != nullptr) {
                hypha_cycle_destroy(entry.undestroyed);
            }
        }
    }
    {
        const std::lock_guard<std::mutex> lock(state.mutex);
        state.name.clear();
        if (state.config == nullptr) {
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
    registry.cycles[id] = ffi::CycleEntry{std::move(run), nullptr};
}

void unregisterCycle(uint64_t id, HyphaCycle* refused)
{
    ffi::Handlers&                    registry = ffi::handlers();
    const std::lock_guard<std::mutex> lock(registry.mutex);
    if (refused == nullptr) {
        registry.cycles.erase(id);
        return;
    }
    // A runner that stays fails its steps: the cycle is released.
    registry.cycles[id].undestroyed = refused;
}

bool ok()
{
    ffi::Session&                     state = ffi::session();
    const std::lock_guard<std::mutex> lock(state.mutex);
    return state.node != nullptr && hypha_node_ok(state.node) != 0;
}

std::string nodeName()
{
    ffi::Session&                     state = ffi::session();
    const std::lock_guard<std::mutex> lock(state.mutex);
    return state.name;
}

HyphaNode* nodeHandle()
{
    ffi::Session&                     state = ffi::session();
    const std::lock_guard<std::mutex> lock(state.mutex);
    return state.node;
}

const HyphaConfig* configHandle()
{
    ffi::Session&                     state = ffi::session();
    const std::lock_guard<std::mutex> lock(state.mutex);
    if (state.node != nullptr) {
        return hypha_node_config(state.node);
    }
    return state.config;
}

HyphaWaitSet* defaultWaitSet()
{
    HyphaNode* node = nodeHandle();
    if (node == nullptr) {
        return nullptr;
    }
    HyphaWaitSet* waitset = nullptr;
    if (hypha_node_default_waitset(node, &waitset) != HYPHA_STATUS_OK) {
        return nullptr;
    }
    return waitset;
}

RunResult run()
{
    HyphaWaitSet* waitset = defaultWaitSet();
    if (waitset == nullptr) {
        return RunResult::apiFailure(HYPHA_STATUS_INVALID_STATE);
    }
    return ffi::pullRun(waitset, 0);
}

RunResult runWaitSetFor(HyphaWaitSet* waitset, Duration limit)
{
    if (waitset == nullptr) {
        return RunResult::apiFailure(HYPHA_STATUS_INVALID_STATE);
    }
    if (limit.nanos() <= 0) {
        return RunResult::apiFailure(HYPHA_STATUS_INVALID_ARGUMENT);
    }
    return ffi::pullRun(waitset, static_cast<uint64_t>(limit.nanos()));
}

RunResult runFor(Duration limit)
{
    return runWaitSetFor(defaultWaitSet(), limit);
}

void runStop()
{
    HyphaWaitSet* waitset = defaultWaitSet();
    if (waitset == nullptr) {
        return;
    }
    hypha_waitset_request_stop(waitset);
}

void runFail()
{
    HyphaWaitSet* waitset = defaultWaitSet();
    if (waitset == nullptr) {
        return;
    }
    hypha_waitset_request_failure(waitset);
}

namespace {

/// One listing of the bus, released when it goes out of scope.
struct GraphSnapshot
{
    HyphaGraph* graph{nullptr};
    size_t      nodes{0};
    size_t      topics{0};
    Status      status{Status::Ok};

    /// Every node the registry knows, without streams.
    GraphSnapshot() : status(::hypha_graph_snapshot_nodes(&graph, &nodes))
    {
    }

    /// Every node, and every stream seen from `node`.
    explicit GraphSnapshot(const HyphaNode* node)
        : status(::hypha_graph_snapshot(node, &graph, &nodes, &topics))
    {
    }

    GraphSnapshot(const GraphSnapshot&) = delete;
    GraphSnapshot& operator=(const GraphSnapshot&) = delete;

    ~GraphSnapshot()
    {
        ::hypha_graph_destroy(graph);
    }
};

template <typename Call>
std::expected<std::vector<uint8_t>, Status> readEncoded(Call call, HyphaNode* node)
{
    constexpr size_t     FIRST_CAPACITY = 4096;
    std::vector<uint8_t> bytes(FIRST_CAPACITY);
    for (int attempt = 0; attempt < READ_ATTEMPTS; ++attempt) {
        size_t              length = 0;
        const ::HyphaStatus status = call(node, bytes.data(), bytes.size(), &length);
        if (status != HYPHA_STATUS_TOO_LARGE) {
            if (status != HYPHA_STATUS_OK) {
                return std::unexpected(Status(status));
            }
            bytes.resize(length);
            return bytes;
        }
        bytes.resize(length);
    }
    return std::unexpected(Status::TooLarge);
}

}  // namespace

std::vector<hypha::NodeInfo> listNodes()
{
    const GraphSnapshot          snapshot;
    std::vector<hypha::NodeInfo> out;
    if (snapshot.status != Status::Ok) {
        return out;
    }
    out.reserve(snapshot.nodes);
    for (size_t index = 0; index < snapshot.nodes; ++index) {
        HyphaNodeInfo info{};
        if (::hypha_graph_node(snapshot.graph, index, &info) != HYPHA_STATUS_OK) {
            continue;
        }
        out.push_back(
            hypha::NodeInfo{
                .name = std::string(info.name, info.name_len),
                .executable = std::string(info.executable, info.executable_len),
                .pid = info.pid,
                .alive = info.alive != 0,
            }
        );
    }
    return out;
}

std::expected<std::vector<hypha::TopicInfo>, Status> listTopics(HyphaNode* node)
{
    const GraphSnapshot snapshot(node);
    if (snapshot.status != Status::Ok) {
        return std::unexpected(snapshot.status);
    }
    std::vector<hypha::TopicInfo> out;
    out.reserve(snapshot.topics);
    for (size_t index = 0; index < snapshot.topics; ++index) {
        HyphaTopicInfo info{};
        if (::hypha_graph_topic(snapshot.graph, index, &info) != HYPHA_STATUS_OK) {
            continue;
        }
        out.push_back(
            hypha::TopicInfo{
                .name = std::string(info.name, info.name_len),
                .schemaHash = info.schema_hash,
                .publishers = info.publishers,
                .subscribers = info.subscribers,
            }
        );
    }
    return out;
}

std::expected<std::vector<uint8_t>, Status> readNodeState(HyphaNode* node)
{
    return readEncoded(&hypha_node_state, node);
}

Status setChecks(HyphaNode* node, uint64_t owner, const std::vector<CheckText>& checks)
{
    std::vector<::HyphaNodeCheck> rows;
    rows.reserve(checks.size());
    for (const CheckText& check : checks) {
        rows.push_back(
            ::HyphaNodeCheck{
                .name = check.name.data(),
                .name_len = check.name.size(),
                .level = check.level,
                .message = check.message.data(),
                .message_len = check.message.size()
            }
        );
    }
    return Status(::hypha_node_set_checks(node, owner, rows.data(), rows.size()));
}

}  // namespace hypha::backend
