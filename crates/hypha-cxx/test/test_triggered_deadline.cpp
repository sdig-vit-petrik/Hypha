// A step of a triggered cycle asks for its next wake-up at an instant of its own (#465).
// Host time here; the simulated-time proof is crates/hypha_node/tests/runtime/trigger_steps.rs.

#include "hypha/hypha.h"
#include "hypha/node.h"
#include "hypha/testing.h"
#include "hypha/testing/bus.h"

#include "test_types.h"

#include <gtest/gtest.h>
#include <std_msgs/Float64.h>

#include <chrono>
#include <optional>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

using Float64 = std_msgs::Float64;
using namespace hypha::literals;

namespace {

struct Seen
{
    size_t samples{0};
    bool   stale{false};
    bool   atDeadline{false};
};

/// What the first step does with its wake-up.
enum class Ask { Set, SetThenClear };

/// A triggered cycle with an unsupervised trigger: no fallback runs, so a second step can
/// only come from the deadline.
class Asking final : public hypha::Node
{
  public:
    Asking(const std::string& topic, Ask ask)
        : trigger(*this, "trig", hypha::Topic{topic}, unsupervised), ask_(ask)
    {
        this->setTrigger(this->trigger);
    }

    hypha::Arrivals<Float64> trigger;
    std::vector<Seen>        seen;

    void step(const hypha::CycleTime& time) override
    {
        this->seen.push_back(
            Seen{this->trigger.samples().size(), this->trigger.stale(), time.atDeadline}
        );
        if (this->seen.size() != 1) {
            return;
        }
        this->setDeadline(time.now + 30_ms);
        if (this->ask_ == Ask::SetThenClear) {
            this->clearDeadline();
        }
    }

  private:
    Ask ask_;
};

template <typename Cycle>
bool runUntil(hypha::testing::Bus& node, const Cycle& cycle, size_t steps)
{
    const auto bound = std::chrono::steady_clock::now() + std::chrono::seconds(10);
    while (cycle.seen.size() < steps) {
        if (std::chrono::steady_clock::now() >= bound || !node.runFor(1_ms).ok()) {
            return false;
        }
    }
    return true;
}

/// A rate cycle, which has no samples to wake and so refuses a deadline.
class RateAsking final : public hypha::Node
{
  public:
    RateAsking()
    {
        this->setRate(hypha::Hz(100.0));
    }

    std::vector<std::string> refusals;

    void step(const hypha::CycleTime& time) override
    {
        try {
            this->setDeadline(time.now + 30_ms);
        } catch (const std::logic_error& error) {
            this->refusals.emplace_back(error.what());
        }
    }
};

/// A triggered cycle that its bell alone steps: no trigger, no rate.
class Ringing final : public hypha::Node
{
  public:
    Ringing() : bell(this->addBell())
    {
    }

    hypha::Bell       bell;
    std::vector<Seen> seen;

    void step(const hypha::CycleTime& time) override
    {
        this->seen.push_back(Seen{0, false, time.atDeadline});
        this->bellSteps += time.atBell ? 1 : 0;
    }

    size_t bellSteps{0};
};

}  // namespace

TEST(TriggeredBell, ARingFromAnotherThreadRunsOneBellStepAndRingsBeforeItMerge)
{
    hypha::testing::Bus node("triggered_bell_test");
    Ringing             cycle;
    ASSERT_TRUE(cycle.start());
    ASSERT_TRUE(node.runFor(30_ms).ok());
    EXPECT_EQ(cycle.seen.size(), 0U) << "no ring, no step";
    for (size_t rings = 1; rings <= 3; ++rings) {
        std::thread ringer([&cycle] {
            EXPECT_TRUE(cycle.bell.ring());
            EXPECT_TRUE(cycle.bell.ring());
        });
        ringer.join();
        ASSERT_TRUE(runUntil(node, cycle, rings));
    }
    ASSERT_TRUE(node.runFor(30_ms).ok());
    EXPECT_EQ(cycle.seen.size(), 3U) << "two rings before a turn are one step";
    EXPECT_EQ(cycle.bellSteps, 3U);
    for (const Seen& step : cycle.seen) {
        EXPECT_FALSE(step.atDeadline);
    }
}

TEST(TriggeredBell, ABellRefusesWhatItCannotServeBeforeAndAfterStart)
{
    hypha::testing::Bus node("triggered_bell_refuse_test");
    Ringing             cycle;
    EXPECT_TRUE(cycle.bell.ring().error() == hypha::Status::InvalidState) << "before start()";
    EXPECT_THROW(cycle.addBell(), std::logic_error) << "a second bell";
    ASSERT_TRUE(cycle.start());
    EXPECT_THROW(cycle.addBell(), std::logic_error) << "after start()";
    EXPECT_TRUE(hypha::Bell{}.ring().error() == hypha::Status::InvalidState) << "an empty bell";

    Asking quiet(hypha_test::testTopic("/bell_silence_in"), Ask::Set);
    EXPECT_THROW(quiet.addBell(hypha::Duration::fromNanos(1'500'000)), std::invalid_argument);
}

TEST(TriggeredBell, ARingAfterItsCycleIsGoneIsDisconnected)
{
    hypha::testing::Bus node("triggered_bell_gone_test");
    hypha::Bell         kept;
    {
        hypha::Cycle cycle("bell_gone");
        kept = cycle.addBell();
        ASSERT_TRUE(cycle.start([](const hypha::CycleTime&) {
        }));
        EXPECT_TRUE(kept.ring());
    }
    EXPECT_TRUE(kept.ring().error() == hypha::Status::Disconnected);
}

TEST(TriggeredBell, ARateCycleWithABellFailsToStart)
{
    hypha::testing::Bus node("triggered_bell_rate_test");
    RateAsking          cycle;
    static_cast<void>(cycle.addBell());
    const auto started = cycle.start();
    ASSERT_FALSE(started);
    EXPECT_NE(started.error().find("bell"), std::string::npos) << started.error();
}

TEST(TriggeredDeadline, AStepRunsAtItsInstantWithNoSampleAndNoStaleTrigger)
{
    hypha::testing::Bus node("triggered_deadline_test");
    const auto          topic = hypha_test::testTopic("/deadline_in");
    Asking              cycle(topic, Ask::Set);
    ASSERT_TRUE(cycle.start());
    auto publisher = node.advertise<Float64>(hypha::Topic{topic});
    ASSERT_TRUE(publisher.publish(Float64{1.0}));
    ASSERT_TRUE(runUntil(node, cycle, 2));

    EXPECT_EQ(cycle.seen[0].samples, 1U);
    EXPECT_FALSE(cycle.seen[0].atDeadline);
    EXPECT_EQ(cycle.seen[1].samples, 0U);
    EXPECT_TRUE(cycle.seen[1].atDeadline);
    EXPECT_FALSE(cycle.seen[1].stale);
    // The request is spent by its step: nothing wakes the cycle again.
    ASSERT_TRUE(node.runFor(60_ms).ok());
    EXPECT_EQ(cycle.seen.size(), 2U);
}

TEST(TriggeredDeadline, AClearedRequestRunsNoStep)
{
    hypha::testing::Bus node("triggered_deadline_clear_test");
    const auto          topic = hypha_test::testTopic("/deadline_clear_in");
    Asking              cycle(topic, Ask::SetThenClear);
    ASSERT_TRUE(cycle.start());
    auto publisher = node.advertise<Float64>(hypha::Topic{topic});
    ASSERT_TRUE(publisher.publish(Float64{1.0}));
    ASSERT_TRUE(runUntil(node, cycle, 1));
    ASSERT_TRUE(node.runFor(80_ms).ok());
    EXPECT_EQ(cycle.seen.size(), 1U);
}

TEST(TriggeredDeadline, ARateCycleRefusesADeadline)
{
    hypha::testing::Bus node("rate_deadline_test");
    RateAsking          cycle;
    ASSERT_TRUE(cycle.start());
    ASSERT_TRUE(node.runFor(30_ms).ok());
    ASSERT_FALSE(cycle.refusals.empty());
    EXPECT_NE(cycle.refusals.front().find("needs a triggered cycle"), std::string::npos)
        << cycle.refusals.front();
}

TEST(TriggeredDeadline, ADeadlineOutsideAStepIsRefused)
{
    hypha::testing::Bus node("outside_deadline_test");
    const auto          topic = hypha_test::testTopic("/deadline_outside_in");
    Asking              cycle(topic, Ask::Set);
    EXPECT_THROW(cycle.setDeadline(hypha::Time::fromNanos(1)), std::logic_error);
    ASSERT_TRUE(cycle.start());
    EXPECT_THROW(cycle.clearDeadline(), std::logic_error);
}

TEST(TriggeredDeadline, AStepHarnessKeepsTheRequestAndSpendsItAtTheInstant)
{
    Asking                      cycle("/deadline_harness_in", Ask::Set);
    hypha::testing::StepHarness harness(cycle);
    const hypha::Time           start = hypha::Time::fromNanos(1'000'000'000);
    harness.deliver(cycle.trigger, std::vector<Float64>{Float64{1.0}}, start);
    harness.step(cycle, hypha::CycleTime{.now = start});
    ASSERT_EQ(harness.deadline(), start + 30_ms);
    harness.step(cycle, hypha::CycleTime{.now = start + 10_ms});
    EXPECT_EQ(harness.deadline(), start + 30_ms) << "a step before the instant leaves it";
    harness.step(cycle, hypha::CycleTime{.now = start + 30_ms});
    ASSERT_EQ(cycle.seen.size(), 3U);
    EXPECT_FALSE(cycle.seen[1].atDeadline);
    EXPECT_TRUE(cycle.seen[2].atDeadline) << "the step at the instant spends it";
    EXPECT_FALSE(harness.deadline().has_value());
    EXPECT_THROW(cycle.setDeadline(start), std::logic_error) << "outside a step";
}
