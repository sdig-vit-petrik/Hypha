#pragma once

/// @file
/// Cycle: the registration of ports and start().

#include "hypha/backend/cycle.h"
#include "hypha/backend/session.h"
#include "hypha/cycle.h"
#include "hypha/cycle_clock_driver.h"
#include "hypha/cycle_port.h"

#include <algorithm>
#include <atomic>
#include <concepts>
#include <cstddef>
#include <cstdint>
#include <expected>
#include <functional>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

namespace hypha {

namespace detail {

/// The C handle of a bell, opened by start() and shared by the Cycle and every Bell copy, so a
/// ring from another thread always finds a live handle.
struct BellLink
{
    backend::UniqueBell           owned;
    std::atomic<const HyphaBell*> ready{nullptr};
};

}  // namespace detail

/// @brief The bell of a triggered cycle (Cycle::addBell): ring() from any thread runs one step
///        of the cycle, which sees CycleTime::atBell. Copies share one bell.
class Bell
{
  public:
    /// @brief An empty bell: ring() answers InvalidState.
    Bell() = default;

    /// @brief Ask for a step; it never blocks. Rings before the step runs merge into one step.
    ///        A ring is not recorded: a playback replaces a node that a bell steps with its
    ///        recorded topics. InvalidState before the cycle's start(); Disconnected after the
    ///        cycle or its node is gone.
    [[nodiscard]] std::expected<void, Status> ring() const noexcept
    {
        const HyphaBell* raw =
            this->link_ ? this->link_->ready.load(std::memory_order_acquire) : nullptr;
        if (raw == nullptr) {
            return std::unexpected(Status(Status::InvalidState));
        }
        const Status status = ::hypha_bell_ring(raw);
        if (!status.ok()) {
            return std::unexpected(status);
        }
        return {};
    }

  private:
    friend class Cycle;

    explicit Bell(std::shared_ptr<detail::BellLink> link) : link_(std::move(link))
    {
    }

    std::shared_ptr<detail::BellLink> link_;
};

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

    /// @brief Give the cycle a bell (before start(); once; not with setRate()) and return it
    ///        for the node's own thread to ring. The cycle steps on each ring, beside its
    ///        triggers, and needs none. @p silence is the bell's silence limit as a trigger
    ///        port has one: after it without a ring or another trigger a fallback step runs;
    ///        zero is none, else a whole number of milliseconds from 1 ms to one hour.
    ///        Throws std::invalid_argument for another limit and std::logic_error for a
    ///        second bell or a call after start(). A bell serves one start().
    Bell addBell(Duration silence = Duration::fromNanos(0));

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

    /// @brief Bind every port, commit the cycle and call @p step on each tick. The session
    ///        must exist: runNode() joins it, and a testing::Bus does in a test.
    /// @p step is a named functor: void operator()(const CycleTime&). A failure rolls the
    /// partial setup back.
    template <typename Step>
        requires std::invocable<Step&, const CycleTime&>
    std::expected<void, std::string> start(Step step);

    /// @brief The cumulative health of the cycle. InvalidState before start() and after release.
    [[nodiscard]] std::expected<CycleHealth, Status> health() const;

    /// @brief The name of the cycle. A Node takes the node name at start().
    const std::string& name() const
    {
        return this->name_;
    }

  protected:
    /// @brief The Node base: a cycle named after its node at start(), which reads the
    ///        `[cycle]` table.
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
    startBound(bridge::WaitSet* waitset, detail::StepFunction step);
    /// Idempotent.
    void release() noexcept;
    bool nodeOwnsCycle() const noexcept;
    void refuseAfterStart(const char* call) const;
    void requestDeadline(const char* call, Time at, bool armed);
    void addPort(Port* port);
    void removePort(Port* port) noexcept;

    using ClockDriverBinder = ::HyphaStatus (*)(HyphaCycle*, const ClockDriverOptions&);

    std::string                       name_;
    bool                              classBased_{false};
    bool                              rateSet_{false};
    Duration                          period_{};
    std::vector<Port*>                ports_;
    std::vector<const Port*>          triggers_;
    std::shared_ptr<detail::BellLink> bell_;
    uint32_t                          bellSilenceMs_{0};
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

template <typename Step>
    requires std::invocable<Step&, const CycleTime&>
std::expected<void, std::string> Cycle::start(Step step)
{
    if (this->harnessLive_) {
        throw std::logic_error("hypha: cycle '" + this->name_ + "': a StepHarness holds it");
    }
    try {
        // A shared holder lets a step that cannot be copied through the type-erased call.
        auto held = std::make_shared<Step>(std::move(step));
        return this->startBound(backend::defaultWaitSet(), [held](const CycleTime& time) {
            std::invoke(*held, time);
        });
    } catch (const std::bad_alloc&) {
        return std::unexpected(detail::cycleFailure(this->name_, "", HYPHA_STATUS_RESOURCE_LIMIT));
    } catch (...) {
        return std::unexpected(detail::cycleFailure(this->name_, "", HYPHA_STATUS_PANIC));
    }
}

}  // namespace hypha
