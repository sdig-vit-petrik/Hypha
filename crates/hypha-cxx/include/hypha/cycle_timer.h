#pragma once

/// @file
/// CycleTimer: a second rate inside a step, the ros::Timer of a cycle.

#include "hypha/cycle.h"
#include "hypha_base/time.h"

#include <cstdint>
#include <stdexcept>

namespace hypha {

/// @brief A timer that a step polls with its own time: a grid of instants one period apart,
///        and the count of them that passed since the previous poll.
///
///     hypha::CycleTimer status{hypha::Hz(10.0)};            // a member, in a 100 Hz cycle
///
///     void step(const hypha::CycleTime& time) override {
///         if (this->status.poll(time)) {
///             publishStatus();                              // first: ROS ran a due timer
///         }                                                 // before the next callback
///         ...                                               // then read the ports
///     }
///
/// It is a value on the step's time, so it ticks the same on host time, under simulated
/// time, in a replay and in a StepHarness, and two replays give the same ticks. The runtime
/// knows nothing of it: it wakes nothing, a tick runs in the first step at or after its
/// instant, and it allocates nothing.
///
/// - The first poll anchors the grid at the step's time and gives no tick. The grid never
///   drifts.
/// - A poll gives the count of instants in (previous poll, now]: none when the step is
///   early, one on time, more after a long step. Run the body once (the rule of a hypha
///   timer) or once per period (what a ROS timer did over a slow callback).
/// - Time that goes back (a step of the host wall clock; simulated time ends the run instead)
///   anchors the grid at the new time: no tick, no burst, no wait.
class CycleTimer
{
  public:
    /// @brief What one poll found.
    struct Tick
    {
        /// The instants of the grid that passed since the previous poll; 0 is no tick.
        uint64_t periods{0};

        explicit operator bool() const
        {
            return this->periods != 0;
        }
    };

    /// @brief A timer, anchored at its first poll.
    /// @throws std::invalid_argument for a period that is not positive.
    explicit CycleTimer(Duration period) : period_(checked(period))
    {
    }

    /// @brief A timer at @p rate, anchored at its first poll.
    /// @throws std::invalid_argument for a rate that gives no positive period.
    explicit CycleTimer(Hz rate) : CycleTimer(detail::periodFromHz(rate))
    {
    }

    /// @brief The instants that passed by @p time, the step's time. Poll it first in the
    ///        step, before the step reads its ports, as ROS ran a due timer before the next
    ///        callback; and in every step, or the count spans the steps that did not poll.
    [[nodiscard]] Tick poll(const CycleTime& time)
    {
        const Time now = time.now;
        const bool wentBack = this->anchored_ && now < this->lastPoll_;
        this->lastPoll_ = now;
        if (!this->anchored_ || wentBack) {
            this->anchored_ = true;
            this->next_ = now + this->period_;
            return {};
        }
        if (now < this->next_) {
            return {};
        }
        const int64_t period = this->period_.nanos();
        const int64_t passed = (now - this->next_).nanos() / period + 1;
        this->next_ = this->next_ + Duration::fromNanos(detail::saturatingMul(passed, period));
        return Tick{static_cast<uint64_t>(passed)};
    }

  private:
    static Duration checked(Duration period)
    {
        if (period.nanos() <= 0) {
            throw std::invalid_argument("hypha: a CycleTimer period must be positive");
        }
        return period;
    }

    Duration period_;
    bool     anchored_{false};
    Time     next_{};
    Time     lastPoll_{};
};

}  // namespace hypha
