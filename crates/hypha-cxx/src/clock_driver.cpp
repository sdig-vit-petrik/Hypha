#include "hypha/cycle_clock_driver.h"
#include "hypha/cycle_runtime.h"

#include <cstdint>
#include <string>
#include <utility>

namespace hypha {

namespace detail {

::HyphaStatus bindClockDriver(HyphaCycle* cycle, const ClockDriverOptions& options)
{
    HyphaClockDriverOptions raw{};
    raw.start_nanos = options.start.nanos();
    const int64_t timeout = options.timeout.nanos();
    raw.timeout_nanos = timeout > 0 ? static_cast<uint64_t>(timeout) : 0;
    raw.real_time_factor = options.realTimeFactor.value_or(0.0);
    const bool zeroFactor = options.realTimeFactor.has_value() && *options.realTimeFactor == 0.0;
    if (zeroFactor) {
        return HYPHA_STATUS_INVALID_ARGUMENT;
    }
    ::HyphaStatus status = hypha_cycle_set_clock_driver(cycle, &raw);
    for (const std::string& name : options.participants) {
        if (status != HYPHA_STATUS_OK) {
            break;
        }
        status = hypha_cycle_expect_participant(cycle, name.data(), name.size());
    }
    return status;
}

}  // namespace detail

void Cycle::setClockDriver(ClockDriverOptions options)
{
    this->refuseAfterStart("setClockDriver()");
    this->clockDriver_ = std::move(options);
    this->bindClockDriver_ = &detail::bindClockDriver;
}

}  // namespace hypha
