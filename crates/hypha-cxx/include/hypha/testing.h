#pragma once

/// @file
/// testing::StepHarness: run the step of a cycle that was not started, with no node and
/// no bus, backed by the library's headless cycle (HyphaStepCycle).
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

#include <cstddef>
#include <cstdint>
#include <exception>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <type_traits>
#include <utility>
#include <vector>

namespace hypha::testing {

template <typename M>
struct SentMessage;  // Defined in hypha/testing/step_harness_impl.h.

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

    /// @brief Run the step of @p node once.
    void step(CycleNode& node, CycleTime time = {})
    {
        this->step(NodeStep{&node}, time);
    }

    /// @brief Run @p step once, as the cycle would: void operator()(const CycleTime&).
    template <typename Step>
        requires(!std::is_base_of_v<CycleNode, std::remove_cvref_t<Step>>)
    void step(Step&& step, CycleTime time = {});

    /// @brief What the last step sent on @p port, in send order.
    template <typename M>
    const std::vector<M>& sent(const Output<M>& port) const;

    /// @brief What every step sent on @p port since the harness was made or clearSent(),
    ///        in send order, each with the time of its step (CycleTime::now).
    template <typename M>
    std::vector<SentMessage<M>> allSent(const Output<M>& port) const;

    /// @brief Forget what the steps sent: sent() and allSent() are empty until a step sends.
    void clearSent() noexcept;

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

        void operator()(const CycleTime& time) const
        {
            this->node->step(time);
        }
    };

    template <typename Step>
    struct RunContext
    {
        Cycle*             cycle{nullptr};
        Step*              step{nullptr};
        CycleTime          time;
        std::exception_ptr error;
        ::HyphaStatus      captureError{HYPHA_STATUS_OK};

        static uint8_t
        run(const HyphaCycleImage* image,
            HyphaCycleEmission*    emission,
            uint8_t                atDeadline,
            void*                  raw);
    };

    template <typename M>
    static void requireEnabled(const Input<M>& port, const char* call);
    template <typename M>
    static void applyView(Input<M>& port, const HyphaCycleBindingView& view);
    static void throwDeliverError(::HyphaStatus status, const char* fallback);
    void        collectOutputs(Time stepTime);
    void        clearDecodedCache() const noexcept;
    void        unbindAll() noexcept;

    backend::UniqueStepCycle                       stepCycle_;
    Cycle&                                         cycle_;
    bool                                           namedCycle_{false};
    std::vector<std::vector<std::vector<uint8_t>>> lastSentRaw_;
    std::vector<std::vector<RawMessage>>           historyRaw_;
    mutable std::vector<DecodedCache>              decodedCache_;
};

}  // namespace hypha::testing

#include "hypha/testing/step_harness_impl.h"
