// A cycle that drives /clock for a simulator. Every case owns the process clock, so the
// node runs no other simulated-time work.

#include "hypha/hypha.h"
#include "hypha/node.h"
#include "hypha/testing/bus.h"

#include "test_types.h"

#include <gtest/gtest.h>
#include <rosgraph_msgs/Clock.h>
#include <std_msgs/Float64.h>

#include <cstdint>
#include <cstdlib>
#include <string>
#include <vector>

using namespace hypha::literals;

namespace {

constexpr int64_t kStart = 1'000'000'000;
constexpr int64_t kPeriod = 10'000'000;
/// The one participant the driver expects: a driver with none is refused.
constexpr const char* kPeer = "clock_driver_peer";

/// A driver cycle with no ports that records each step's deadline.
class Simulator final : public hypha::Node
{
  public:
    explicit Simulator(std::optional<double> factor = std::nullopt)
    {
        this->setRate(hypha::Hz(100.0));
        this->setClockDriver(
            hypha::ClockDriverOptions{
                .start = hypha::Time::fromNanos(kStart),
                .realTimeFactor = factor,
                .participants = {kPeer},
            }
        );
    }

    std::vector<int64_t> deadlines;

    void step(const hypha::CycleTime& time) override
    {
        this->deadlines.push_back(time.now.nanos());
    }
};

struct ReceiveClock
{
    std::vector<int64_t>* seen;

    void operator()(const hypha::testing::Subscriber<rosgraph_msgs::Clock>::ConstPtr& message) const
    {
        const auto& clock = message->clock;
        this->seen->push_back(static_cast<int64_t>(clock.secs) * 1'000'000'000 + clock.nsecs);
    }
};

class ClockDriverFixture : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        static_cast<void>(hypha::disableSimTime());
        // The lockstep is the default of the whole launch, read when a node or driver starts.
        ::unsetenv("HYPHA_OPEN_LOOP");
        this->node.emplace("clock_driver_test");
    }

    void TearDown() override
    {
        this->node.reset();
        static_cast<void>(hypha::disableSimTime());
        ::unsetenv("HYPHA_OPEN_LOOP");
    }

    std::optional<hypha::testing::Bus> node;
};

}  // namespace

TEST_F(ClockDriverFixture, OutsideTheLockstepItStepsWhileItsParticipantReportsNothing)
{
    ::setenv("HYPHA_OPEN_LOOP", "1", 1);
    // The driver expects kPeer, which never joins: outside the lockstep nobody reports.
    Simulator            simulator;
    std::vector<int64_t> seen;
    auto                 clock = hypha::testing::Bus().subscribe<rosgraph_msgs::Clock>(
        hypha::Topic{"/clock"}, ReceiveClock{&seen}
    );
    const auto started = simulator.start();
    ASSERT_TRUE(started.has_value()) << started.error();
    // The steps, not their speed: at 100 Hz they come 10 ms apart; at most 2 s.
    for (int run = 0; run < 40 && simulator.deadlines.size() < 3U; ++run) {
        ASSERT_TRUE(this->node->runFor(50_ms).ok());
    }
    ASSERT_GE(simulator.deadlines.size(), 3U);
    for (size_t index = 0; index < simulator.deadlines.size(); ++index) {
        EXPECT_EQ(simulator.deadlines[index], kStart + static_cast<int64_t>(index + 1) * kPeriod);
    }
    ASSERT_FALSE(seen.empty());
    EXPECT_EQ(seen.front(), kStart) << "the start value goes out once, then one value per step";
    for (size_t index = 1; index < seen.size(); ++index) {
        EXPECT_EQ(seen[index], simulator.deadlines[index - 1U]);
    }
}

class Alone final : public hypha::Node
{
  public:
    Alone()
    {
        this->setRate(hypha::Hz(100.0));
        this->setClockDriver({});
    }

    void step(const hypha::CycleTime&) override
    {
    }
};

TEST_F(ClockDriverFixture, WithoutAParticipantIsRefused)
{
    Alone      simulator;
    const auto started = simulator.start();
    ASSERT_FALSE(started.has_value()) << "it would step before any node joins";
}

class NoRate final : public hypha::Node
{
  public:
    NoRate()
    {
        this->setClockDriver({});
    }

    void step(const hypha::CycleTime&) override
    {
    }
};

TEST_F(ClockDriverFixture, WithoutARateIsRefused)
{
    NoRate     simulator;
    const auto started = simulator.start();
    ASSERT_FALSE(started.has_value());
    EXPECT_NE(started.error().find("cycle 'clock_driver_test'"), std::string::npos)
        << started.error();
}

class TriggeredDriver final : public hypha::Node
{
  public:
    TriggeredDriver()
    {
        this->setTrigger(this->input);
        this->setClockDriver({});
    }

    hypha::Arrivals<std_msgs::Float64> input{*this, "driver_in"};

    void step(const hypha::CycleTime&) override
    {
    }
};

TEST_F(ClockDriverFixture, WithATriggerIsRefused)
{
    TriggeredDriver simulator;
    const auto      started = simulator.start();
    ASSERT_FALSE(started.has_value());
    EXPECT_NE(started.error().find("cycle 'clock_driver_test'"), std::string::npos)
        << started.error();
}

/// A driver whose start value `/clock` cannot carry.
class LateStart final : public hypha::Node
{
  public:
    LateStart()
    {
        this->setRate(hypha::Hz(100.0));
        this->setClockDriver(
            hypha::ClockDriverOptions{
                .start = hypha::Time::fromNanos((int64_t{1} << 32) * 1'000'000'000),
                .participants = {kPeer},
            }
        );
    }

    void step(const hypha::CycleTime&) override
    {
    }
};

TEST_F(ClockDriverFixture, AStartBeyondTheClockMessageIsRefusedNamingTheRange)
{
    LateStart  simulator;
    const auto started = simulator.start();
    ASSERT_FALSE(started.has_value());
    EXPECT_NE(started.error().find("4294967296 s"), std::string::npos) << started.error();
}
