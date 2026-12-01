// A cycle that drives /clock for a simulator. Every case owns the process clock, so the
// node runs no other simulated-time work.

#include "hypha/cycle_node.h"
#include "hypha/hypha.h"
#include "hypha/testing/clock_participant.h"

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
/// The one participant every driver expects: a driver with none is refused.
constexpr const char* kPeer = "clock_driver_peer";

/// A driver cycle with no ports that records each step's deadline.
class Simulator final : public hypha::CycleNode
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

    void operator()(const hypha::Subscriber<rosgraph_msgs::Clock>::ConstPtr& message) const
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
        // The lockstep is a switch of the whole launch, read when a node or driver starts.
        ::setenv("HYPHA_ENABLE_LOCKSTEP", "1", 1);
        this->node.emplace("clock_driver_test");
    }

    void TearDown() override
    {
        this->node.reset();
        static_cast<void>(hypha::disableSimTime());
        ::unsetenv("HYPHA_ENABLE_LOCKSTEP");
    }

    std::optional<hypha::Node> node;
};

}  // namespace

TEST_F(ClockDriverFixture, StepsAtMultiplesOfThePeriodAfterTheStart)
{
    hypha::testing::ClockParticipant peer{kPeer};
    ASSERT_TRUE(peer.ok());
    Simulator  simulator;
    const auto started = simulator.start(*this->node);
    ASSERT_TRUE(started.has_value()) << started.error();
    // The steps, not their speed: a lockstep driver steps as fast as the peer answers,
    // which a sanitizer or a loaded host slows several times. At most 2 s.
    for (int run = 0; run < 40 && simulator.deadlines.size() < 3U; ++run) {
        ASSERT_TRUE(this->node->runFor(50_ms).ok());
    }
    ASSERT_GE(simulator.deadlines.size(), 3U);
    // The start value is the start barrier, with no step: the first step is one period later.
    for (size_t index = 0; index < simulator.deadlines.size(); ++index) {
        EXPECT_EQ(simulator.deadlines[index], kStart + static_cast<int64_t>(index + 1) * kPeriod);
    }
}

TEST_F(ClockDriverFixture, TheParticipantAnswersEachValueAfterItsCallback)
{
    std::vector<int64_t>             called;
    hypha::testing::ClockParticipant peer{kPeer, [&called](hypha::Time value) {
                                              called.push_back(value.nanos());
                                          }};
    ASSERT_TRUE(peer.ok());
    Simulator  simulator;
    const auto started = simulator.start(*this->node);
    ASSERT_TRUE(started.has_value()) << started.error();
    for (int run = 0; run < 40 && simulator.deadlines.size() < 3U; ++run) {
        ASSERT_TRUE(this->node->runFor(50_ms).ok());
    }
    ASSERT_GE(simulator.deadlines.size(), 3U);
    // The start value first (resent until acknowledged), then each step's deadline once.
    std::vector<int64_t> seen;
    for (const hypha::Time value : peer.clocks()) {
        seen.push_back(value.nanos());
    }
    EXPECT_EQ(seen, called) << "the callback runs once per value it answers";
    ASSERT_FALSE(seen.empty());
    EXPECT_EQ(seen.front(), kStart);
    std::vector<int64_t> steps;
    for (const int64_t value : seen) {
        if (value != kStart) {
            steps.push_back(value);
        }
    }
    ASSERT_GE(steps.size(), simulator.deadlines.size() - 1U);
    for (size_t index = 0; index + 1U < simulator.deadlines.size(); ++index) {
        EXPECT_EQ(steps[index], simulator.deadlines[index]);
    }
    EXPECT_EQ(peer.undecodable(), 0U);
}

TEST_F(ClockDriverFixture, PublishesTheStartThenClockAfterEachStep)
{
    hypha::testing::ClockParticipant peer{kPeer};
    ASSERT_TRUE(peer.ok());
    Simulator            simulator;
    std::vector<int64_t> seen;
    auto                 clock =
        hypha::Node().subscribe<rosgraph_msgs::Clock>(hypha::Topic{"/clock"}, ReceiveClock{&seen});
    const auto started = simulator.start(*this->node);
    ASSERT_TRUE(started.has_value()) << started.error();
    ASSERT_TRUE(this->node->runFor(50_ms).ok());
    ASSERT_FALSE(seen.empty());
    ASSERT_LE(seen.size(), simulator.deadlines.size() + 1U);
    std::vector<int64_t> expected{kStart};
    expected.insert(
        expected.end(),
        simulator.deadlines.begin(),
        simulator.deadlines.begin() + static_cast<long>(seen.size() - 1U)
    );
    EXPECT_EQ(seen, expected);
}

TEST_F(ClockDriverFixture, PacesToTheRealTimeFactor)
{
    hypha::testing::ClockParticipant peer{kPeer};
    ASSERT_TRUE(peer.ok());
    Simulator  simulator(1.0);
    const auto started = simulator.start(*this->node);
    ASSERT_TRUE(started.has_value()) << started.error();
    ASSERT_TRUE(this->node->runFor(200_ms).ok());
    // The start value runs no step: at 100 Hz the steps due within 200 ms are those at
    // 10 ms .. 200 ms after the acknowledged start, at most 20.
    EXPECT_GE(simulator.deadlines.size(), 17U);
    EXPECT_LE(simulator.deadlines.size(), 22U);
}

TEST_F(ClockDriverFixture, OutsideTheLockstepItStepsWhileItsParticipantReportsNothing)
{
    ::unsetenv("HYPHA_ENABLE_LOCKSTEP");
    // The peer is on simulated time but, outside the lockstep, opens no progress publisher.
    hypha::testing::ClockParticipant peer{kPeer};
    ASSERT_TRUE(peer.ok());
    Simulator            simulator;
    std::vector<int64_t> seen;
    auto                 clock =
        hypha::Node().subscribe<rosgraph_msgs::Clock>(hypha::Topic{"/clock"}, ReceiveClock{&seen});
    const auto started = simulator.start(*this->node);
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

class Alone final : public hypha::CycleNode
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
    const auto started = simulator.start(*this->node);
    ASSERT_FALSE(started.has_value()) << "it would step before any node joins";
}

class NoRate final : public hypha::CycleNode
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
    const auto started = simulator.start(*this->node);
    ASSERT_FALSE(started.has_value());
    EXPECT_NE(started.error().find("cycle 'clock_driver_test'"), std::string::npos)
        << started.error();
}

class TriggeredDriver final : public hypha::CycleNode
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
    const auto      started = simulator.start(*this->node);
    ASSERT_FALSE(started.has_value());
    EXPECT_NE(started.error().find("cycle 'clock_driver_test'"), std::string::npos)
        << started.error();
}

/// A driver whose start value `/clock` cannot carry.
class LateStart final : public hypha::CycleNode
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
    const auto started = simulator.start(*this->node);
    ASSERT_FALSE(started.has_value());
    EXPECT_NE(started.error().find("4294967296 s"), std::string::npos) << started.error();
}
