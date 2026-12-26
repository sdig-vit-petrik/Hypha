#pragma once

/// @file
/// Cycle: the registration of ports and start().

#include "hypha/backend/cycle.h"
#include "hypha/backend/session.h"
#include "hypha/cycle.h"
#include "hypha/cycle_clock_driver.h"
#include "hypha/cycle_port.h"
#include "hypha/node.h"

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <expected>
#include <functional>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <type_traits>
#include <utility>
#include <vector>

namespace hypha {

/// @brief A step of a cycle: a functor called with the CycleTime that returns the State.
template <typename Step>
concept StepOfCycle = std::is_invocable_r_v<State, Step&, const CycleTime&>;

/// @brief A periodic cycle built by composition: ports register with it.
class Cycle
{
  public:
    explicit Cycle(std::string name);
    Cycle(const Cycle&) = delete;
    Cycle& operator=(const Cycle&) = delete;
    Cycle(Cycle&&) = delete;
    Cycle& operator=(Cycle&&) = delete;
    virtual ~Cycle();

    /// @brief Set the period of the cycle. Call before start(); after it throws
    ///        std::logic_error, as a port built after start() does.
    void setRate(Hz rate);

    /// @brief Step once per sample of Arrivals @p port instead of a rate (before start(),
    ///        not with setRate()). Each call adds a trigger; a repeat adds nothing. Every
    ///        trigger needs its own silence limit; a fallback step with no sample runs
    ///        after the shortest of them without one. Throws for a port of another cycle.
    void setTrigger(const Port& port);

    /// @brief In a triggered step: ask for a step with no sample at @p at, whatever any
    ///        `silence_ms` says (CycleTime::atDeadline). Replaces the earlier request.
    void setDeadline(Time at);
    /// @brief Drop the request. Both throw std::logic_error outside a step or in a rate cycle.
    void clearDeadline();

#if defined(HYPHA_FEATURE_REPLAY)
    /// @brief Make this rate cycle drive `/clock` (before start(); needs setRate(), not
    ///        setTrigger(); the process must not be on simulated time yet).
    void setClockDriver(ClockDriverOptions options);
#endif

    /// @brief Bind every port, commit the cycle and call @p step on each tick.
    /// @p step is a named functor: State operator()(const CycleTime&), and what it returns is the
    /// state of the node; with several cycles the worst counts. A failure rolls the partial
    /// setup back.
    template <StepOfCycle Step>
    std::expected<void, std::string> start(Node& node, Step step);

    /// @brief The cumulative health of the cycle. InvalidState before start() and after release.
    [[nodiscard]] std::expected<CycleHealth, Status> health() const;

    /// @brief The name of the cycle. A CycleNode takes the node name at start().
    const std::string& name() const
    {
        return this->name_;
    }

  protected:
    /// @brief The CycleNode base: a cycle named after its node at start(), which reads
    ///        the `[cycle]` table.
    Cycle();

    /// @brief True when setRate() gave the cycle a rate.
    bool hasRate() const
    {
        return this->period_.nanos() != 0 || this->rateSet_;
    }

    /// @brief True when the last start() failed because the configuration of the cycle
    ///        was refused.
    bool startRefusedByConfiguration() const
    {
        return this->startRefusedByConfiguration_;
    }

  private:
    friend class Port;
    friend class testing::StepHarness;

    std::expected<void, std::string>
    startBound(Node& node, HyphaWaitSet* waitset, detail::StepFunction step);
    /// Idempotent.
    void release() noexcept;
    bool nodeOwnsCycle() const noexcept;
    void refuseAfterStart(const char* call) const;
    void requestDeadline(const char* call, Time at, bool armed);
    void addPort(Port* port);
    void removePort(Port* port) noexcept;

    using ClockDriverBinder = ::HyphaStatus (*)(HyphaCycle*, const ClockDriverOptions&);

    std::string              name_;
    bool                     classBased_{false};
    bool                     rateSet_{false};
    Duration                 period_{};
    std::vector<Port*>       ports_;
    std::vector<const Port*> triggers_;
#if defined(HYPHA_FEATURE_REPLAY)
    std::optional<ClockDriverOptions> clockDriver_{};
    ClockDriverBinder                 bindClockDriver_{nullptr};
#endif
    bool                               started_{false};
    bool                               startRefusedByConfiguration_{false};
    bool                               harnessLive_{false};
    HyphaCycle*                        cycle_{nullptr};
    uint64_t                           id_{0};
    uint64_t                           generation_{0};
    std::shared_ptr<detail::CycleLink> link_;
};

template <StepOfCycle Step>
std::expected<void, std::string> Cycle::start(Node& node, Step step)
{
    if (this->harnessLive_) {
        throw std::logic_error("hypha: cycle '" + this->name_ + "': a StepHarness holds it");
    }
    try {
        // A shared holder lets a step that cannot be copied through the type-erased call.
        auto held = std::make_shared<Step>(std::move(step));
        return this->startBound(node, backend::defaultWaitSet(), [held](const CycleTime& time) {
            return std::invoke(*held, time);
        });
    } catch (const std::bad_alloc&) {
        return std::unexpected(detail::cycleFailure(this->name_, "", HYPHA_STATUS_RESOURCE_LIMIT));
    } catch (...) {
        return std::unexpected(detail::cycleFailure(this->name_, "", HYPHA_STATUS_PANIC));
    }
}

}  // namespace hypha
