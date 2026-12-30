#pragma once

/// @file
/// testing::StepHarness: run the step of a cycle that was not started, with no node and
/// no bus. The library's step cycle (HyphaStepCycle) opens and ends each step on the node's own
/// path, and the C++ runner (detail::CycleRunner) runs the ports and the step as a started
/// cycle does.
///
///     Controller controller;
///     hypha::testing::StepHarness harness{controller};
///     harness.set(controller.speed, std_msgs::Float64{4.0});
///     harness.step(controller);
///     ASSERT_EQ(harness.sent(controller.command).size(), 1U);
///
/// Every capture rule (optional topic enablement, silence_ms parsing, age verdicts, held and
/// fresh transitions, received() counts, perStep() output bounds and triggered deadlines)
/// runs in the library below the C ABI.

#include "hypha/backend/handles.h"
#include "hypha/backend/ros1_codec.h"
#include "hypha/config.h"
#include "hypha/cycle_arrivals.h"
#include "hypha/cycle_latest.h"
#include "hypha/cycle_node.h"
#include "hypha/cycle_output.h"
#include "hypha/cycle_runtime.h"
#include "hypha/message_stamp.h"

#if !defined(HYPHA_FEATURE_TESTING)
#    error "hypha/testing.h: a vehicle build (HYPHA_VEHICLE) has no step harness"
#endif

#include <cstddef>
#include <cstdint>
#include <exception>
#include <functional>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <type_traits>
#include <utility>
#include <vector>

namespace hypha::testing {

template <typename M>
struct SentMessage;  // Defined below the class.

/// @brief Runs the step of a cycle that was not started: no node, no bus.
///
/// Cycle::start() throws while a harness lives. Every send() of a step appends to
/// sent(port); the next step() clears it. allSent(port) keeps every step's (#419).
class StepHarness final
{
  public:
    /// @throws std::logic_error when @p cycle has started or another harness holds it.
    /// @throws ConfigError when an optional port's table is a plain string, or its `topic`
    ///         is a name a start would refuse.
    /// @throws ParameterError when that `topic` is not text.
    /// @param nodeName The name of a CycleNode that has none yet, while the harness holds it
    ///        (a start would give it the node's): what a status reporter prefixes (#349).
    explicit StepHarness(Cycle& cycle, std::string nodeName = "step_harness");

    StepHarness(const StepHarness&) = delete;
    StepHarness& operator=(const StepHarness&) = delete;
    StepHarness(StepHarness&&) = delete;
    StepHarness& operator=(StepHarness&&) = delete;

    ~StepHarness();

    /// @brief The port receives @p value, sent at @p sentAt. Each later step() judges it as
    ///        a capture does: usable while (step time - sentAt) <= silence_ms, stale after.
    /// @throws std::logic_error when the port is disabled, or reads a table and no
    ///         configuration is loaded.
    /// @throws ParameterError when `silence_ms` is missing, or is neither 0 (no limit) nor
    ///         a whole number of milliseconds from 1 to 3600000 (one hour).
    template <typename M>
    void deliver(Latest<M>& port, const detail::MessageOf<M>& value, Time sentAt);

    /// @brief The port receives @p samples, oldest first, for the next step only; the newest
    ///        was sent at @p newestSentAt. The refusals are those of deliver(Latest&).
    template <typename M>
    void deliver(Arrivals<M>& port, std::vector<detail::MessageOf<M>> samples, Time newestSentAt);

    /// @brief The port holds @p value: usable, and fresh in the next step only.
    /// @throws std::logic_error when the port is disabled.
    template <typename M>
    void set(Latest<M>& port, detail::MessageOf<M> value);

    /// @brief The port is stale; lastKnown() keeps the value last set.
    /// @throws std::logic_error when the port is disabled.
    template <typename M>
    void setStale(Latest<M>& port);

    /// @brief The port has no value at all.
    template <typename M>
    void setNeverArrived(Latest<M>& port);

    /// @brief The port delivers @p samples, oldest first, to the next step only.
    /// @throws std::logic_error when the port is disabled.
    template <typename M>
    void set(Arrivals<M>& port, std::vector<detail::MessageOf<M>> samples);

    /// @brief The port has no sample and is stale.
    /// @throws std::logic_error when the port is disabled.
    template <typename M>
    void setStale(Arrivals<M>& port);

    /// @brief The port has no sample and never had one.
    template <typename M>
    void setNeverArrived(Arrivals<M>& port);

    /// @brief The port's alive value has (or has not) stopped changing.
    /// @throws std::logic_error when the port is disabled.
    template <typename M>
    void setStagnant(Input<M>& port, bool stagnant);

    /// @brief Run the step of @p node once, at `time.now`. The harness derives `time.stamp` from
    ///        it, as a started cycle does.
    /// @throws std::out_of_range for a `now` that a RosTime cannot hold (toRosTime()).
    void step(CycleNode& node, CycleTime time = {})
    {
        this->step(NodeStep{&node}, time);
    }

    /// @brief Run @p step once, as the cycle would: State operator()(const CycleTime&).
    template <StepOfCycle Step>
        requires(!std::is_base_of_v<CycleNode, std::remove_cvref_t<Step>>)
    void step(Step&& step, CycleTime time = {});

    /// @brief What the last step returned: the state of the node and its reason. A step that
    ///        threw leaves it.
    [[nodiscard]] const State& state() const noexcept
    {
        return this->state_;
    }

    /// @brief What the last step sent on @p port, in send order.
    template <typename M>
    const std::vector<M>& sent(const Output<M>& port) const;

    /// @brief What every step sent on @p port since the harness was made, in send order,
    ///        each with the time of its step (CycleTime::now).
    template <typename M>
    std::vector<SentMessage<M>> allSent(const Output<M>& port) const;

    /// @brief The wake-up the steps asked for (Cycle::setDeadline) and no step spent: a step
    ///        at or after it spends it and sees CycleTime::atDeadline, as a run's step does.
    std::optional<Time> deadline() const noexcept;

  private:
    HyphaStepCycle* stepCycle() noexcept
    {
        return this->stepCycle_.get();
    }

    const HyphaStepCycle* stepCycle() const noexcept
    {
        return this->stepCycle_.get();
    }

    struct DecodedCache
    {
        const Port* port;
        void*       decoded;
        void (*destroy)(void*);
    };

    struct RawMessage
    {
        Time                 step;
        std::vector<uint8_t> bytes;
    };

    struct NodeStep
    {
        CycleNode* node;

        State operator()(const CycleTime& time) const
        {
            return this->node->step(time);
        }
    };

    template <typename M>
    static void requireEnabled(const Input<M>& port, const char* call);
    template <typename M>
    static void applyView(Input<M>& port, const HyphaInputState& view);
    static void throwDeliverError(::HyphaStatus status, const char* fallback);
    void        collectOutputs(Time stepTime);
    void        clearDecodedCache() const noexcept;
    void        unbindAll() noexcept;

    backend::UniqueStepCycle                       stepCycle_;
    uint32_t                                       outputCount_{0};
    Cycle&                                         cycle_;
    bool                                           namedCycle_{false};
    std::vector<std::vector<std::vector<uint8_t>>> lastSentRaw_;
    std::vector<std::vector<RawMessage>>           historyRaw_;
    mutable std::vector<DecodedCache>              decodedCache_;
    State                                          state_ = waiting("not stepped yet");
};

/// @brief One message an output sent in a StepHarness step, and the time of that step.
template <typename M>
struct SentMessage
{
    Time step;
    M    message;
};

template <typename M>
void StepHarness::requireEnabled(const Input<M>& port, const char* call)
{
    if (port.enabled()) {
        return;
    }
    const std::string table = port.topic_.describe();
    throw std::logic_error(
        "hypha: " + std::string(call) + " on input " + table
        + ", which is disabled: the parameter file gives [" + table
        + "] no non-empty `topic`, so a started cycle would give it no sample; set `topic` "
          "there, in the file that a Node or a ConfigContext holds before the harness is built"
    );
}

template <typename M>
void StepHarness::applyView(Input<M>& port, const HyphaInputState& view)
{
    port.facts_ = view;
    const auto mapped = detail::verdictFromRaw(view.capture.verdict);
    if (mapped.has_value()) {
        port.verdict_ = *mapped;
    }
}

template <typename M>
void StepHarness::deliver(Latest<M>& port, const detail::MessageOf<M>& value, Time sentAt)
{
    StepHarness::requireEnabled(port, "deliver()");
    const std::vector<uint8_t> encoded = codec::encode(value);
    const HyphaStepPayload     payload{encoded.data(), encoded.size()};
    int64_t                    silenceNanos = 0;
    const ::HyphaStatus        status = hypha_step_cycle_deliver_input(
        this->stepCycle(), port.index_, &payload, 1, sentAt.nanos(), &silenceNanos
    );
    if (status != HYPHA_STATUS_OK) {
        StepHarness::throwDeliverError(status, "hypha: deliver() failed");
    }
    port.supervision_.silenceNanos_ = silenceNanos;
}

template <typename M>
void StepHarness::deliver(
    Arrivals<M>& port, std::vector<detail::MessageOf<M>> samples, Time newestSentAt
)
{
    StepHarness::requireEnabled(port, "deliver()");
    std::vector<std::vector<uint8_t>> encoded;
    std::vector<HyphaStepPayload>     payloads;
    encoded.reserve(samples.size());
    payloads.reserve(samples.size());
    for (const auto& msg : samples) {
        encoded.push_back(codec::encode(msg));
        const auto& bytes = encoded.back();
        payloads.push_back(HyphaStepPayload{bytes.data(), bytes.size()});
    }
    int64_t             silenceNanos = 0;
    const ::HyphaStatus status = hypha_step_cycle_deliver_input(
        this->stepCycle(),
        port.index_,
        payloads.empty() ? nullptr : payloads.data(),
        payloads.size(),
        newestSentAt.nanos(),
        &silenceNanos
    );
    if (status != HYPHA_STATUS_OK) {
        StepHarness::throwDeliverError(status, "hypha: deliver() failed");
    }
    port.supervision_.silenceNanos_ = silenceNanos;
    // Keep the staged batch visible to helpers (e.g. hypha::testing::deliver(Transforms)) that
    // accumulate multiple deliveries before step().
    port.sampleCount_ = samples.size();
    port.samples_ = detail::samplesOf<M>(std::move(samples));
}

template <typename M>
void StepHarness::set(Latest<M>& port, detail::MessageOf<M> value)
{
    StepHarness::requireEnabled(port, "set()");
    const std::vector<uint8_t> encoded = codec::encode(value);
    const HyphaStepPayload     payload{encoded.data(), encoded.size()};
    HyphaInputState            view = detail::emptyInputState();
    const ::HyphaStatus        status = hypha_step_cycle_set_input(
        this->stepCycle(), port.index_, HYPHA_STEP_SET_USABLE, &payload, 1, &view
    );
    hypha::require(Status(status), "StepHarness::set()");
    port.held_ = detail::sampleOf<M>(std::move(value));
    port.heldStamp_ = detail::SampleStamp{};
    port.hasHeld_ = true;
    port.decodedHeld_ = false;
    port.ageNanos_ = 0;
    port.supervision_.silenceNanos_ = 0;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::setStale(Latest<M>& port)
{
    StepHarness::requireEnabled(port, "setStale()");
    HyphaInputState     view = detail::emptyInputState();
    const ::HyphaStatus status = hypha_step_cycle_set_input(
        this->stepCycle(), port.index_, HYPHA_STEP_SET_STALE, nullptr, 0, &view
    );
    hypha::require(Status(status), "StepHarness::setStale()");
    port.fresh_ = false;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::setNeverArrived(Latest<M>& port)
{
    HyphaInputState     view = detail::emptyInputState();
    const ::HyphaStatus status = hypha_step_cycle_set_input(
        this->stepCycle(), port.index_, HYPHA_STEP_SET_NEVER_ARRIVED, nullptr, 0, &view
    );
    hypha::require(Status(status), "StepHarness::setNeverArrived()");
    port.hasHeld_ = false;
    port.decodedHeld_ = false;
    port.fresh_ = false;
    port.heldReport_ = view.capture;
    port.supervision_.silenceNanos_ = 0;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::set(Arrivals<M>& port, std::vector<detail::MessageOf<M>> samples)
{
    StepHarness::requireEnabled(port, "set()");
    std::vector<std::vector<uint8_t>> encoded;
    std::vector<HyphaStepPayload>     payloads;
    encoded.reserve(samples.size());
    payloads.reserve(samples.size());
    for (const auto& msg : samples) {
        encoded.push_back(codec::encode(msg));
        const auto& bytes = encoded.back();
        payloads.push_back(HyphaStepPayload{bytes.data(), bytes.size()});
    }
    HyphaInputState     view = detail::emptyInputState();
    const ::HyphaStatus status = hypha_step_cycle_set_input(
        this->stepCycle(),
        port.index_,
        HYPHA_STEP_SET_USABLE,
        payloads.empty() ? nullptr : payloads.data(),
        payloads.size(),
        &view
    );
    hypha::require(Status(status), "StepHarness::set()");
    port.sampleCount_ = samples.size();
    port.samples_ = detail::samplesOf<M>(std::move(samples));
    port.supervision_.silenceNanos_ = 0;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::setStale(Arrivals<M>& port)
{
    StepHarness::requireEnabled(port, "setStale()");
    HyphaInputState     view = detail::emptyInputState();
    const ::HyphaStatus status = hypha_step_cycle_set_input(
        this->stepCycle(), port.index_, HYPHA_STEP_SET_STALE, nullptr, 0, &view
    );
    hypha::require(Status(status), "StepHarness::setStale()");
    port.sampleCount_ = 0;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::setNeverArrived(Arrivals<M>& port)
{
    HyphaInputState     view = detail::emptyInputState();
    const ::HyphaStatus status = hypha_step_cycle_set_input(
        this->stepCycle(), port.index_, HYPHA_STEP_SET_NEVER_ARRIVED, nullptr, 0, &view
    );
    hypha::require(Status(status), "StepHarness::setNeverArrived()");
    port.sampleCount_ = 0;
    port.heldReport_ = view.capture;
    port.supervision_.silenceNanos_ = 0;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::setStagnant(Input<M>& port, bool stagnant)
{
    StepHarness::requireEnabled(port, "setStagnant()");
    HyphaInputState     view = detail::emptyInputState();
    const uint32_t      action = stagnant ? HYPHA_STEP_SET_STAGNANT : HYPHA_STEP_SET_NOT_STAGNANT;
    const ::HyphaStatus status =
        hypha_step_cycle_set_input(this->stepCycle(), port.index_, action, nullptr, 0, &view);
    hypha::require(Status(status), "StepHarness::setStagnant()");
    StepHarness::applyView(port, view);
}

template <StepOfCycle Step>
    requires(!std::is_base_of_v<CycleNode, std::remove_cvref_t<Step>>)
void StepHarness::step(Step&& step, CycleTime time)
{
    this->clearDecodedCache();
    time.stamp = toRosTime(time.now);
    // A step that cannot begin ran no work: its status is the step's.
    HyphaStep     token = 0;
    uint8_t       atDeadline = 0;
    ::HyphaStatus status =
        hypha_step_cycle_begin(this->stepCycle(), time.now.nanos(), &token, &atDeadline);
    std::exception_ptr error;
    if (status == HYPHA_STATUS_OK) {
        // A failure an earlier, thrown step latched must not fail this one.
        for (Port* port : this->cycle_.ports_) {
            static_cast<void>(port->takeStepFailure());
        }
        time.atDeadline = time.atDeadline || atDeadline != 0;
        detail::CycleRunner runner{std::ref(step), this->cycle_.link_};
        ::HyphaStatus       answer = HYPHA_STATUS_PANIC;
        try {
            answer = runner.invokeWith(token, time);
            this->state_ = runner.state();
        } catch (...) {
            error = std::current_exception();
        }
        status = hypha_step_cycle_end(this->stepCycle(), token, answer);
    }
    this->collectOutputs(time.now);
    if (error) {
        std::rethrow_exception(error);
    }
    if (status != HYPHA_STATUS_OK) {
        throw detail::StepFailure(
            status, "hypha: the step latched a failure: " + std::string(Status(status).name())
        );
    }
}

template <typename M>
const std::vector<M>& StepHarness::sent(const Output<M>& port) const
{
    for (const DecodedCache& entry : this->decodedCache_) {
        if (entry.port == &port) {
            return *static_cast<const std::vector<M>*>(entry.decoded);
        }
    }
    auto* decoded = new std::vector<M>();
    if (port.index_ < this->lastSentRaw_.size()) {
        decoded->reserve(this->lastSentRaw_[port.index_].size());
        for (const std::vector<uint8_t>& raw : this->lastSentRaw_[port.index_]) {
            M message{};
            if (!codec::decode(raw.data(), raw.size(), message)) {
                delete decoded;
                throw std::logic_error("hypha: StepHarness::sent() failed to decode output");
            }
            decoded->push_back(std::move(message));
        }
    }
    this->decodedCache_.push_back(DecodedCache{&port, decoded, [](void* ptr) {
                                                   delete static_cast<std::vector<M>*>(ptr);
                                               }});
    return *decoded;
}

template <typename M>
std::vector<SentMessage<M>> StepHarness::allSent(const Output<M>& port) const
{
    std::vector<SentMessage<M>> all;
    if (port.index_ >= this->historyRaw_.size()) {
        return all;
    }
    all.reserve(this->historyRaw_[port.index_].size());
    for (const RawMessage& raw : this->historyRaw_[port.index_]) {
        M message{};
        if (!codec::decode(raw.bytes.data(), raw.bytes.size(), message)) {
            throw std::logic_error("hypha: StepHarness::allSent() failed to decode output");
        }
        all.push_back(SentMessage<M>{raw.step, std::move(message)});
    }
    return all;
}

}  // namespace hypha::testing
