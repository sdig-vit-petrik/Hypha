#pragma once

/// @file
/// ClockDriverOptions: the settings of a cycle that drives `/clock` (Cycle::setClockDriver).

#include "hypha/backend/cycle.h"
#include "hypha_base/time.h"

#include <cstdint>
#include <optional>
#include <string>
#include <vector>

namespace hypha {

/// @brief Settings of a cycle that drives `/clock` for a simulator (Cycle::setClockDriver).
struct ClockDriverOptions
{
    /// The first `/clock` value, sent with no step: the first step runs one period later.
    /// From zero up to, not including, 2^32 seconds: `/clock` carries seconds in 32 bits, and
    /// start() refuses a value outside it, naming the range.
    Time start{};
    /// A participant that acknowledges nothing for this long fails the run with Timeout.
    Duration timeout = Duration::fromSeconds(5.0);
    /// Simulated seconds per host second. Empty: as fast as the participants allow, or 1.0
    /// outside the lockstep (`HYPHA_OPEN_LOOP=1`), where no participant is waited for.
    std::optional<double> realTimeFactor{};
    /// Node names that must acknowledge the start value before the first step: at least one in
    /// the lockstep. Outside it they are ignored, so a simulator gives the same names in both.
    /// Any other node that reports on `/clock_progress` joins the participants.
    std::vector<std::string> participants{};
};

namespace detail {

/// @brief Hand @p options to an uncommitted cycle as its clock driver settings.
::HyphaStatus bindClockDriver(HyphaCycle* cycle, const ClockDriverOptions& options);

}  // namespace detail

}  // namespace hypha
