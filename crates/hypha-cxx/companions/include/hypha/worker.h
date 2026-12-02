#pragma once

/// @file
/// What a worker thread of an ApplicationNode uses where a ROS 1 driver used `ros::ok()` and
/// `ros::Duration::sleep()`: a sleep that ends when the node stops. The stop is the
/// `std::stop_token` of ApplicationNode::stopToken(). A companion: include it on its own.
///
///     void grabLoop(std::stop_token stop)
///     {
///         do {
///             grabAndPublish();
///         } while (hypha::sleepFor(stop, std::chrono::milliseconds(33)));  // false: stopped
///     }

#include "hypha_base/time.h"

#include <chrono>
#include <cmath>
#include <condition_variable>
#include <mutex>
#include <stdexcept>
#include <stop_token>
#include <type_traits>
#include <utility>

namespace hypha {

namespace detail {

/// The longest span a sleep waits: a sleep for more is a sleep for this. About 100 years,
/// which no steady clock reaches and its time points can still add.
inline constexpr std::chrono::hours kLongestSleep{24 * 365 * 100};

}  // namespace detail

/// @brief Sleep until @p deadline on the steady clock, or until @p stop is requested.
///
/// Time is host time, not framework time: under simulated time the sleep still takes
/// real time.
/// @return True when the deadline came and no stop was requested; false when the stop
///         ended the sleep, or was there before it. A stopped sleep returns at once every
///         time, so a loop that ignores the result spins: end the loop on false.
[[nodiscard]] inline bool
sleepUntil(std::stop_token stop, std::chrono::steady_clock::time_point deadline)
{
    std::mutex                   mutex;
    std::condition_variable_any  wake;
    std::unique_lock<std::mutex> lock(mutex);
    const auto                   never = [] {
        return false;
    };
    wake.wait_until(lock, stop, deadline, never);
    return !stop.stop_requested();
}

/// @brief Sleep for @p span on the steady clock, or until @p stop is requested.
///
/// A span of zero or less is over at once. A span beyond about a century waits a century.
/// @return As sleepUntil(): true when the whole span passed, false at the stop.
/// @throws std::invalid_argument for a NaN or infinite span of a floating-point duration.
template <typename Rep, typename Period>
[[nodiscard]] bool sleepFor(std::stop_token stop, std::chrono::duration<Rep, Period> span)
{
    if constexpr (std::is_floating_point_v<Rep>) {
        if (!std::isfinite(span.count())) {
            throw std::invalid_argument("hypha::sleepFor: the span is not finite");
        }
    }
    if (span <= span.zero()) {
        return !stop.stop_requested();
    }
    const std::chrono::steady_clock::time_point now = std::chrono::steady_clock::now();
    if (span >= detail::kLongestSleep) {
        return sleepUntil(std::move(stop), now + detail::kLongestSleep);
    }
    const auto whole = std::chrono::ceil<std::chrono::steady_clock::duration>(span);
    return sleepUntil(std::move(stop), now + whole);
}

/// @brief sleepFor() of a hypha::Duration, which `Duration::fromSeconds()` makes from a
///        ROS-style double.
[[nodiscard]] inline bool sleepFor(std::stop_token stop, Duration span)
{
    return sleepFor(std::move(stop), span.chrono());
}

}  // namespace hypha
