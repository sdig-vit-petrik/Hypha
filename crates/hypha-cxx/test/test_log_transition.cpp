// _WHEN writes on a false to true change. _WHEN_THROTTLE writes on the change,
// then at most once per period while the state stays true.

#include <hypha_log/hypha_log.h>

#include "test_types.h"

#include <gtest/gtest.h>

#include <chrono>
#include <string>
#include <thread>

HYPHA_LOG_MODULE_INIT("test/log_transition")

namespace {

void whenFromFalse(bool state)
{
    HYPHA_LOG_ERROR_WHEN(state, false, "state is true");
}

void whenFromTrue(bool state)
{
    HYPHA_LOG_ERROR_WHEN(state, true, "state is true");
}

void whenThrottleFromFalse(bool state, double periodSeconds)
{
    HYPHA_LOG_ERROR_WHEN_THROTTLE(state, false, periodSeconds, "state is true");
}

void whenThrottleFromTrue(bool state, double periodSeconds)
{
    HYPHA_LOG_ERROR_WHEN_THROTTLE(state, true, periodSeconds, "state is true");
}

}  // namespace

TEST(LogTransition, whenWritesOnceOnTheRisingEdgeFromInitialFalse)
{
    const std::string line = "state is true";
    EXPECT_EQ(
        hypha_test::printed(
            line,
            [] {
                whenFromFalse(false);
                whenFromFalse(false);
            }
        ),
        0U
    );
    EXPECT_EQ(
        hypha_test::printed(
            line,
            [] {
                whenFromFalse(true);
                whenFromFalse(true);
            }
        ),
        1U
    );
    EXPECT_EQ(
        hypha_test::printed(
            line,
            [] {
                whenFromFalse(false);
                whenFromFalse(true);
            }
        ),
        1U
    );
}

TEST(LogTransition, whenWithInitialFalseWritesOnTheFirstCallThatIsTrue)
{
    EXPECT_EQ(
        hypha_test::printed(
            "first call is true",
            [] {
                HYPHA_LOG_ERROR_WHEN(true, false, "first call is true");
            }
        ),
        1U
    );
}

TEST(LogTransition, whenWithInitialTrueDoesNotWriteWhileTheStateStaysTrue)
{
    const std::string line = "state is true";
    EXPECT_EQ(
        hypha_test::printed(
            line,
            [] {
                whenFromTrue(true);
                whenFromTrue(true);
            }
        ),
        0U
    );
    EXPECT_EQ(
        hypha_test::printed(
            line,
            [] {
                whenFromTrue(false);
                whenFromTrue(true);
            }
        ),
        1U
    );
}

TEST(LogTransition, whenThrottleWritesOnTheEdgeAndThenOncePerPeriod)
{
    const std::string line = "state is true";
    EXPECT_EQ(
        hypha_test::printed(
            line,
            [] {
                whenThrottleFromFalse(false, 0.05);
            }
        ),
        0U
    );
    EXPECT_EQ(
        hypha_test::printed(
            line,
            [] {
                whenThrottleFromFalse(true, 0.05);
                whenThrottleFromFalse(true, 0.05);
            }
        ),
        1U
    );
    std::this_thread::sleep_for(std::chrono::milliseconds(80));
    EXPECT_EQ(
        hypha_test::printed(
            line,
            [] {
                whenThrottleFromFalse(true, 0.05);
            }
        ),
        1U
    );
}

TEST(LogTransition, whenThrottleWritesAgainOnANewEdgeInsideThePeriod)
{
    EXPECT_EQ(
        hypha_test::printed(
            "edge",
            [] {
                const bool states[] = {true, false, true};
                for (const bool state : states) {
                    HYPHA_LOG_ERROR_WHEN_THROTTLE(state, false, 3600.0, "edge");
                }
            }
        ),
        2U
    );
}

TEST(LogTransition, whenThrottleWithInitialTrueWaitsOnePeriodBeforeTheFirstLine)
{
    const std::string line = "state is true";
    EXPECT_EQ(
        hypha_test::printed(
            line,
            [] {
                whenThrottleFromTrue(true, 0.05);
            }
        ),
        0U
    );
    std::this_thread::sleep_for(std::chrono::milliseconds(80));
    EXPECT_EQ(
        hypha_test::printed(
            line,
            [] {
                whenThrottleFromTrue(true, 0.05);
            }
        ),
        1U
    );
}

TEST(LogTransition, whenThrottleWithAnInvalidPeriodSuppressesTheLine)
{
    // The rejected line is counted in log.rejected_lines (the unit tests of
    // crates/hypha_ffi/src/log.rs).
    EXPECT_EQ(
        hypha_test::printed(
            "invalid period",
            [] {
                HYPHA_LOG_ERROR_WHEN_THROTTLE(true, false, -1.0, "invalid period");
            }
        ),
        0U
    );
}
