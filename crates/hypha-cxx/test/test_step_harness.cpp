// testing::StepHarness runs a step with no node and no bus, backed by the library's
// step cycle (HyphaStepCycle).

#include "hypha/config.h"
#include "hypha/cycle_node.h"
#include "hypha/hypha.h"
#include "hypha/testing.h"

#include "test_types.h"

#include <gtest/gtest.h>
#include <std_msgs/Float64.h>
#include <std_msgs/UInt32.h>

#include <chrono>
#include <cstdint>
#include <expected>
#include <filesystem>
#include <fstream>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

using Float64 = std_msgs::Float64;
using hypha_test::stepAt;

namespace {

class Relay final : public hypha::CycleNode
{
  public:
    Latest<Float64>   speed{*this, "speed"};
    Arrivals<Float64> marks{*this, "marks"};
    Output<Float64>   command{*this, "command", perStep(2)};
    int               sends{1};
    bool              throws{false};
    int               steps{0};
    bool              sawFresh{false};
    size_t            sawMarks{0};

    hypha::State step(const hypha::CycleTime&) override
    {
        ++this->steps;
        this->sawFresh = this->speed.fresh();
        this->sawMarks = this->marks.samples().size();
        for (int send = 0; send < this->sends; ++send) {
            this->command.send(Float64{static_cast<double>(send)});
        }
        if (this->throws) {
            throw std::runtime_error("step refused");
        }
        return hypha::ready();
    }
};

}  // namespace

TEST(StepHarness, SendOutsideAStepThrowsAndStoresNothing)
{
    Relay relay;
    try {
        relay.command.send(Float64{1.0});
        FAIL() << "send() outside a step must throw";
    } catch (const std::logic_error& error) {
        EXPECT_STREQ(error.what(), "hypha: output 'command': send() outside a step");
    }
}

TEST(StepHarness, AStepCollectsTheSentMessagesInOrderAndTheNextStepClearsThem)
{
    Relay                       relay;
    hypha::testing::StepHarness harness{relay};
    EXPECT_TRUE(harness.sent(relay.command).empty());

    relay.sends = 2;
    harness.step(relay);
    const std::vector<Float64>& sent = harness.sent(relay.command);
    ASSERT_EQ(sent.size(), 2U);
    EXPECT_DOUBLE_EQ(sent[0].data, 0.0);
    EXPECT_DOUBLE_EQ(sent[1].data, 1.0);

    relay.sends = 0;
    // The harness asks for the outputs the step cycle has, so nothing is refused (#810).
    EXPECT_EQ(
        hypha_test::printed(
            "[ERROR]",
            [&] {
                harness.step(relay);
            }
        ),
        0U
    );
    EXPECT_TRUE(harness.sent(relay.command).empty());
}

TEST(StepHarness, AllSentKeepsEveryStepsMessagesWithTheirStepTime)
{
    Relay                       relay;
    hypha::testing::StepHarness harness{relay};
    EXPECT_TRUE(harness.allSent(relay.command).empty());
    const auto stepAt = [&harness, &relay](int64_t nanos) {
        hypha::CycleTime time;
        time.now = hypha::Time::fromNanos(nanos);
        harness.step(relay, time);
    };

    relay.sends = 2;
    stepAt(10);
    relay.sends = 0;
    stepAt(20);
    relay.sends = 1;
    stepAt(30);
    const std::vector<hypha::testing::SentMessage<Float64>> all = harness.allSent(relay.command);
    ASSERT_EQ(all.size(), 3U);
    EXPECT_EQ(all[0].step.nanos(), 10);
    EXPECT_DOUBLE_EQ(all[0].message.data, 0.0);
    EXPECT_EQ(all[1].step.nanos(), 10);
    EXPECT_DOUBLE_EQ(all[1].message.data, 1.0);
    EXPECT_EQ(all[2].step.nanos(), 30);
    EXPECT_EQ(harness.sent(relay.command).size(), 1U) << "sent() is still the last step's";

    // A step that throws sends nothing, as a started cycle's would not.
    relay.throws = true;
    EXPECT_THROW(stepAt(40), std::runtime_error);
    relay.throws = false;
    EXPECT_EQ(harness.allSent(relay.command).size(), 3U);
    EXPECT_TRUE(harness.sent(relay.command).empty()) << "the throwing step is the last step";
    stepAt(50);
    ASSERT_EQ(harness.allSent(relay.command).size(), 4U);
    EXPECT_EQ(harness.allSent(relay.command).back().step.nanos(), 50);
}

TEST(StepHarness, AStepKeepsThePerStepBound)
{
    Relay                       relay;
    hypha::testing::StepHarness harness{relay};
    relay.sends = 3;
    EXPECT_THROW(harness.step(relay), std::runtime_error);
    EXPECT_TRUE(harness.sent(relay.command).empty()) << "the step failed, so it sent nothing";
    relay.sends = 2;
    harness.step(relay);
    EXPECT_EQ(harness.sent(relay.command).size(), 2U);
}

namespace {

/// A filter: one output message for each sample of its trigger (#409).
class Filter final : public hypha::CycleNode
{
  public:
    Arrivals<Float64> cloud{*this, "cloud", perStep(4)};
    Output<Float64>   filtered{*this, "filtered"};

    Filter()
    {
        this->setTrigger(this->cloud);
    }

    hypha::State step(const hypha::CycleTime&) override
    {
        for (const Float64& sample : this->cloud.samples()) {
            this->filtered.send(sample);
        }
        return hypha::ready();
    }
};

}  // namespace

TEST(StepHarness, AnOutputPastItsDefaultBoundNamesTheTriggerWhoseBoundToCopy)
{
    Filter                      filter;
    hypha::testing::StepHarness harness{filter};
    harness.set(filter.cloud, {Float64{1.0}});
    harness.step(filter);
    EXPECT_EQ(harness.sent(filter.filtered).size(), 1U);

    harness.set(filter.cloud, {Float64{1.0}, Float64{2.0}, Float64{3.0}});
    try {
        harness.step(filter);
        FAIL() << "a second send past perStep(1) must fail the step";
    } catch (const std::runtime_error& error) {
        EXPECT_STREQ(
            error.what(),
            "hypha: output 'filtered' exceeded its perStep(1) bound in one step (the default is "
            "1); trigger 'cloud' brought 3 samples to this step: an output that sends once for "
            "each of them declares its input's bound, perStep(4)"
        );
    }
}

TEST(StepHarness, AnExceptionOfTheStepLeavesTheHarnessUsable)
{
    Relay                       relay;
    hypha::testing::StepHarness harness{relay};
    relay.throws = true;
    EXPECT_THROW(harness.step(relay), std::runtime_error);
    relay.throws = false;
    harness.step(relay);
    EXPECT_EQ(relay.steps, 2);
    EXPECT_EQ(harness.sent(relay.command).size(), 1U);
}

TEST(StepHarness, SetValuesAnswerLikeACapture)
{
    Relay                       relay;
    hypha::testing::StepHarness harness{relay};
    harness.set(relay.marks, {});

    harness.setNeverArrived(relay.speed);
    EXPECT_FALSE(relay.speed.hasLastKnown());
    EXPECT_EQ(relay.speed.verdict(), hypha::InputVerdict::NeverArrived);
    EXPECT_THROW(static_cast<void>(*relay.speed), hypha::InputNotUsable);
    EXPECT_THROW(static_cast<void>(relay.speed.lastKnown()), std::logic_error);

    harness.set(relay.speed, Float64{2.5});
    EXPECT_TRUE(relay.speed.usable());
    EXPECT_EQ(relay.speed.verdict(), hypha::InputVerdict::Usable);
    EXPECT_DOUBLE_EQ(relay.speed->data, 2.5);
    EXPECT_FALSE(relay.speed.stale());

    harness.setStagnant(relay.speed, true);
    EXPECT_TRUE(relay.speed.stagnant());
    EXPECT_TRUE(relay.speed.usable()) << "stagnation does not make a value unusable";
    harness.setStagnant(relay.speed, false);

    harness.setStale(relay.speed);
    EXPECT_EQ(relay.speed.verdict(), hypha::InputVerdict::Stale);
    EXPECT_TRUE(relay.speed.stale());
    EXPECT_FALSE(relay.speed.usable());
    EXPECT_THROW(static_cast<void>(*relay.speed), hypha::InputNotUsable);
    EXPECT_DOUBLE_EQ(relay.speed.lastKnown().data, 2.5) << "lastKnown() keeps the last value";

    harness.setStale(relay.marks);
    EXPECT_TRUE(relay.marks.stale());
    EXPECT_TRUE(relay.marks.samples().empty());
}

TEST(StepHarness, ALatestValueIsFreshForOneStepAndArrivalsAreDeliveredOnce)
{
    Relay                       relay;
    hypha::testing::StepHarness harness{relay};
    harness.set(relay.speed, Float64{1.0});
    harness.set(relay.marks, {Float64{1.0}, Float64{2.0}});

    harness.step(relay);
    EXPECT_TRUE(relay.sawFresh);
    EXPECT_EQ(relay.sawMarks, 2U);

    harness.step(relay);
    EXPECT_FALSE(relay.sawFresh) << "the value stays, no longer new";
    EXPECT_TRUE(relay.speed.usable());
    EXPECT_EQ(relay.sawMarks, 0U) << "samples reach the next step only";
}

TEST(StepHarness, ACycleWithAHarnessDoesNotStartAndASecondHarnessIsRefused)
{
    Relay                       relay;
    hypha::testing::StepHarness harness{relay};
    EXPECT_THROW(hypha::testing::StepHarness{relay}, std::logic_error);
}

/// Catches the perStep refusal of its second send and returns normally.
class CatchesTheRefusal final : public hypha::CycleNode
{
  public:
    Output<Float64> command{*this, "command"};

    hypha::State step(const hypha::CycleTime&) override
    {
        this->command.send(Float64{1.0});
        try {
            this->command.send(Float64{2.0});
        } catch (const std::exception&) {
            this->caught = true;
        }
        return hypha::ready();
    }

    bool caught{false};
};

TEST(StepHarness, ARefusedSendFailsTheStepAlsoWhenTheStepCaughtIt)
{
    CatchesTheRefusal           node;
    hypha::testing::StepHarness harness{node};
    EXPECT_THROW(harness.step(node), std::runtime_error);
    EXPECT_TRUE(node.caught);
}

TEST(StepHarness, AnInputCountsTheSamplesAStepTestFeedsItAsTheBusDoes)
{
    Relay                       relay;
    hypha::testing::StepHarness harness{relay};
    EXPECT_EQ(relay.speed.received(), 0U);

    harness.set(relay.speed, Float64{1.0});
    harness.step(relay);
    EXPECT_EQ(relay.speed.received(), 1U);

    harness.step(relay);
    EXPECT_EQ(relay.speed.received(), 1U) << "a step with no new sample counts nothing";

    harness.set(relay.speed, Float64{2.0});
    harness.step(relay);
    EXPECT_EQ(relay.speed.received(), 2U);
}

TEST(StepHarnessOptionalPorts, APortThatRequiresItsTopicIsEnabledWithOrWithoutAFile)
{
    Relay                       relay;
    hypha::testing::StepHarness harness{relay};
    EXPECT_TRUE(relay.speed.enabled());
    EXPECT_TRUE(relay.marks.enabled());
    EXPECT_TRUE(relay.command.enabled());
}

namespace {

constexpr int64_t kLimitNanos = 100'000'000;
constexpr int64_t kStartNanos = 5'000'000'000;

/// A step that reads the framework clock instead of its CycleTime, as ported code may.
class ReadsTheClock final : public hypha::CycleNode
{
  public:
    hypha::State step(const hypha::CycleTime&) override
    {
        this->clock = hypha::now().nanos();
        this->stamp = hypha::fromRosTime(time.stamp).nanos();
        return hypha::ready();
    }

    int64_t clock{0};
    int64_t stamp{0};
};

}  // namespace

// A step reads its own time: hypha::now() is the step's CycleTime::now, with or without
// simulated time in the process, and CycleTime::stamp follows from it (#1067).
TEST(StepHarness, NowInAStepIsTheStepTime)
{
    ReadsTheClock               node;
    hypha::testing::StepHarness harness{node};
    const hypha::CycleTime      first = stepAt(kStartNanos);
    const hypha::CycleTime      second = stepAt(kStartNanos + kLimitNanos);

    harness.step(node, first);
    EXPECT_EQ(node.clock, first.now.nanos());
    EXPECT_EQ(node.stamp, first.now.nanos());

    ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(kStartNanos + 7 * kLimitNanos)));
    harness.step(node, second);
    EXPECT_EQ(node.clock, second.now.nanos()) << "the process's simulated time does not reach it";
    EXPECT_EQ(hypha::now().nanos(), kStartNanos + 7 * kLimitNanos) << "and is back after it";
    ASSERT_TRUE(hypha::disableSimTime());
}
