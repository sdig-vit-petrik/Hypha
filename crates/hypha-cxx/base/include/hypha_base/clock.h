#pragma once

#include "hypha/hypha_ffi.h"
#include "hypha_base/bridge.h"
#include "hypha_base/time.h"

namespace hypha {

/// @brief Framework time in UTC since the Unix epoch: simulated while simulated time is
///        enabled, else UTC wall time. Inside a cycle step it returns CycleTime::now.
inline Time now()
{
    return Time::fromNanos(bridge::clock_now_nanos());
}

/// @brief True while simulated time is enabled (HYPHA_USE_SIM_TIME).
inline bool isSimTime()
{
    return bridge::clock_is_sim_time();
}

/// @brief Real elapsed time (CLOCK_MONOTONIC), never simulated; it agrees with every
///        other process on the same host. Its type, SteadyTime, does not mix with Time.
inline SteadyTime steadyNow()
{
    return SteadyTime::fromNanos(bridge::clock_steady_now_nanos());
}

#if defined(HYPHA_FEATURE_REPLAY)
/// @brief Start simulated framework time reading @p initial. Simulated time
///        that is already enabled is replaced.
/// @return false, and no change, when @p initial is negative.
[[nodiscard]] inline bool enableSimTime(Time initial)
{
    return bridge::clock_enable_sim_time(initial.nanos()).code == HYPHA_STATUS_OK;
}

/// @brief Return framework time to the UTC wall clock.
/// @return true: the library has no reason to refuse the change.
[[nodiscard]] inline bool disableSimTime()
{
    bridge::clock_disable_sim_time();
    return true;
}

/// @brief Set simulated framework time to @p target, forward or backward.
/// @return false, and no change, while simulated time is disabled or when
///         @p target is negative.
[[nodiscard]] inline bool setSimTime(Time target)
{
    return bridge::clock_set_sim_time(target.nanos()).code == HYPHA_STATUS_OK;
}

/// @brief Move simulated framework time forward by @p by.
/// @return false, and no change, while simulated time is disabled or when
///         @p by is negative.
[[nodiscard]] inline bool advanceSimTime(Duration by)
{
    return bridge::clock_advance_sim_time(by.nanos()).code == HYPHA_STATUS_OK;
}
#endif

}  // namespace hypha
