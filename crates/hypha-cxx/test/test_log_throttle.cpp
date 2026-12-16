// A throttled line writes on the first call, then at most once per period.
// An invalid period suppresses the line (and counts a rejected line, the unit tests of
// crates/hypha_ffi/src/log.rs).

#include <hypha_log/hypha_log.h>

#include "test_types.h"

#include <gtest/gtest.h>

#include <chrono>
#include <cmath>
#include <limits>
#include <string>
#include <thread>

HYPHA_LOG_MODULE_INIT("test/log_throttle")

namespace {

void throttledOnce(double periodSeconds)
{
    HYPHA_LOG_ERROR_THROTTLE(periodSeconds, "throttled line");
}

}  // namespace

TEST(LogThrottle, firstCallWritesAndTheSecondCallInsidePeriodDoesNot)
{
    EXPECT_EQ(
        hypha_test::printed(
            "throttled line",
            [] {
                for (int call = 0; call < 5; ++call) {
                    throttledOnce(3600.0);
                }
            }
        ),
        1U
    );
}

TEST(LogThrottle, aCallAfterThePeriodWritesAgain)
{
    EXPECT_EQ(
        hypha_test::printed(
            "slow loop",
            [] {
                const double periodSeconds = 0.05;
                for (int call = 0; call < 3; ++call) {
                    HYPHA_LOG_ERROR_THROTTLE(periodSeconds, "slow loop {}", call);
                    std::this_thread::sleep_for(std::chrono::milliseconds(80));
                }
            }
        ),
        3U
    );
}

TEST(LogThrottle, eachCallSiteHasItsOwnThrottle)
{
    EXPECT_EQ(
        hypha_test::printed(
            "site ",
            [] {
                HYPHA_LOG_ERROR_THROTTLE(3600.0, "site one");
                HYPHA_LOG_ERROR_THROTTLE(3600.0, "site two");
            }
        ),
        2U
    );
}

TEST(LogThrottle, anInvalidPeriodSuppressesTheLine)
{
    const double invalidPeriods[] = {
        0.0, -1.0, std::numeric_limits<double>::quiet_NaN(), std::numeric_limits<double>::infinity()
    };
    for (const double period : invalidPeriods) {
        EXPECT_EQ(
            hypha_test::printed(
                "throttled line",
                [period] {
                    throttledOnce(period);
                }
            ),
            0U
        ) << "period "
          << period;
    }
}

TEST(LogThrottle, anInvalidPeriodDoesNotRemoveTheThrottle)
{
    EXPECT_EQ(
        hypha_test::printed(
            "same call site",
            [] {
                const double periods[] = {0.0, 3600.0, 3600.0};
                for (const double period : periods) {
                    HYPHA_LOG_ERROR_THROTTLE(period, "same call site");
                }
            }
        ),
        1U
    );
}
