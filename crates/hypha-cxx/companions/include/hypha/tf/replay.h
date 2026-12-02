#pragma once

/// @file
/// A testing::McapReplay feeds a Transforms port from a recording (#364): `/tf` and, when
/// the file holds it, `/tf_static`, by the rule of every other fed port (what was sent
/// strictly before the step's deadline). Not part of hypha/hypha.h; needs the testing MCAP
/// component (HYPHA_BUILD_TESTING_MCAP).
///
///     hypha::testing::McapReplay replay{"mission.mcap", rate};
///     hypha::testing::feed(replay, planner.tf);
///     replay.feed(planner.odometry);
///     while (replay.stepDue()) { harness.step(planner, replay.next(harness)); }

#include "hypha/testing/mcap_replay.h"
#include "hypha/tf/transforms.h"

namespace hypha::testing {

/// @brief Replay the `/tf` and `/tf_static` topics of @p port into it; the rules of
///        McapReplay::feed(Arrivals&). A file without `/tf_static` leaves that input unfed.
/// @throws as McapReplay::feed(), for `/tf`.
inline void feed(McapReplay& replay, Transforms& port)
{
    if (port.dynamic_) {
        replay.feed(*port.dynamic_);
    }
    static_cast<void>(replay.feedIfPresent(port.fixed_));
}

}  // namespace hypha::testing
