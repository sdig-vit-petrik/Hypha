// testing::McapReplay without a rate: the steps of a triggered cycle (#1065) on
// test/data/mcap_replay_fixture.mcap. Base B = 100 s; the samples used, in ms after B:
//
//   /golden   (Float64): 10 at 50, 20 at 100, 30 at 150, 30 at 200, 40 at 300
//   /position (Float64): 1.0 at 10, 2.0 at 60, 3.0 at 100, 4.0 at 260
//   /burst    (UInt32):  1 and 2 at 120, 3 at 130
//   /marks    (UInt32):  1 at 20, 2 at 70, 3 at 90, 4 at 210

#include "hypha/config.h"
#include "hypha/cycle_node.h"
#include "hypha/hypha.h"
#include "hypha/testing.h"
#include "hypha/testing/mcap_replay.h"

#include "test_types.h"

#include <geometry_msgs/PointStamped.h>
#include <gtest/gtest.h>
#include <std_msgs/Float64.h>
#include <std_msgs/UInt32.h>

#include <cstdint>
#include <functional>
#include <map>
#include <optional>
#include <stdexcept>
#include <string>
#include <vector>

using Float64 = std_msgs::Float64;
using UInt32 = std_msgs::UInt32;
using geometry_msgs::PointStamped;
using hypha::InputVerdict;
using hypha::Time;
using hypha::testing::McapReplay;
using hypha::testing::StepHarness;
using hypha_test::ParameterFile;
using namespace hypha::literals;

namespace {

const std::string kFixture = std::string(HYPHA_TEST_DATA_DIR) + "/mcap_replay_fixture.mcap";

Time at(int64_t milliseconds)
{
    return Time::fromNanos(100'000'000'000 + milliseconds * 1'000'000);
}

/// What one step saw. `fired` names the step: the trigger with its value, or the wake-up.
struct Seen
{
    Time                           now;
    std::string                    fired;
    std::optional<hypha::Duration> dt;
    std::vector<uint32_t>          marks;
    std::optional<uint32_t>        lastMark;
    std::vector<InputVerdict>      verdicts;

    bool operator==(const Seen&) const = default;
};

/// Four triggers and two other inputs. The golden trigger sets the fallback, 60 ms. Each
/// position asks for a step 7 ms later. Each step sends one message.
class Fuser final : public hypha::CycleNode
{
  public:
    Arrivals<Float64>    golden{*this, "golden", hypha::Topic{"/golden"}};
    Arrivals<Float64>    position{*this, "position", hypha::Topic{"/position"}};
    Arrivals<UInt32>     every{*this, "every", hypha::Topic{"/burst"}};
    Arrivals<UInt32>     newest{*this, "newest", hypha::Topic{"/burst"}, hypha::newestOnly};
    Arrivals<UInt32>     marks{*this, "marks", hypha::Topic{"/marks"}};
    Latest<UInt32>       lastMark{*this, "last_mark", hypha::Topic{"/marks"}};
    Output<PointStamped> fused{*this, "fused"};
    std::vector<Seen>    steps;

    void setup(hypha::Node&) override
    {
        this->setTrigger(this->golden);
        this->setTrigger(this->position);
        this->setTrigger(this->every);
        this->setTrigger(this->newest);
    }

    hypha::State step(const hypha::CycleTime& time) override
    {
        Seen seen;
        seen.now = time.now;
        seen.fired = time.atDeadline ? "deadline" : "";
        seen.dt = time.dt;
        const auto note = [&seen](const char* name, const auto& port) {
            for (const auto& sample : port.samples()) {
                seen.fired += name + std::to_string(static_cast<int>(sample.data));
            }
            seen.verdicts.push_back(port.verdict());
        };
        note("golden ", this->golden);
        note("position ", this->position);
        note("every ", this->every);
        note("newest ", this->newest);
        for (const UInt32& mark : this->marks.samples()) {
            seen.marks.push_back(mark.data);
        }
        if (this->lastMark.usable()) {
            seen.lastMark = this->lastMark->data;
        }
        if (!this->position.samples().empty()) {
            this->setDeadline(time.now + 7_ms);
        }
        PointStamped message;
        message.header.stamp = time.stamp;
        message.header.frame_id = seen.fired;
        message.point.x = static_cast<double>(seen.marks.size());
        this->fused.send(message);
        this->steps.push_back(std::move(seen));
        return hypha::ready();
    }
};

const std::string kFuserParameters = "[ports.inputs.golden]\nsilence_ms = 60\n"
                                     "[ports.inputs.position]\nsilence_ms = 0\n"
                                     "[ports.inputs.every]\nsilence_ms = 0\n"
                                     "[ports.inputs.newest]\nsilence_ms = 300\n"
                                     "[ports.inputs.marks]\nsilence_ms = 100\n"
                                     "[ports.inputs.last_mark]\nsilence_ms = 100\n"
                                     "[ports.outputs.fused]\ntopic = '/fused'\n";

/// The time and the name of each step of a Fuser on the fixture, through B + 500 ms.
const std::vector<std::pair<int64_t, std::string>> kFuserSteps{
    {10, "position 1"},  {17, "deadline"},   {50, "golden 10"},  {60, "position 2"},
    {67, "deadline"},    {100, "golden 20"},  // of one time: the port constructed first
    {100, "position 3"}, {107, "deadline"},  {120, "every 1"},   {120, "every 2"},
    {120, "newest 2"},  // it passed 1
    {130, "every 3"},    {130, "newest 3"},  {150, "golden 30"}, {200, "golden 30"},
    {260, "position 4"},  // at the time of the fallback, in its place
    {267, "deadline"},   {300, "golden 40"}, {360, ""},  // the fallbacks
    {420, ""},           {480, ""},
};

/// A trigger, and a wake-up its step asks for `wait` later when that is set.
class Waiter final : public hypha::CycleNode
{
  public:
    Arrivals<Float64>              position{*this, "position", hypha::Topic{"/position"}};
    Arrivals<Float64>              absent{*this, "absent", hypha::Topic{"/absent"}};
    std::optional<hypha::Duration> wait;
    std::vector<std::string>       steps;

    hypha::State step(const hypha::CycleTime& time) override
    {
        const bool sampled = !this->position.samples().empty();
        this->steps.push_back(
            std::to_string((time.now - at(0)).nanos() / 1'000'000) + (sampled ? " sample" : "")
            + (time.atDeadline ? " deadline" : "")
        );
        if (sampled && this->wait.has_value()) {
            this->setDeadline(time.now + *this->wait);
        }
        return hypha::ready();
    }
};

std::string waiterParameters(int absentSilence)
{
    return "[ports.inputs.position]\nsilence_ms = 0\n[ports.inputs.absent]\nsilence_ms = "
         + std::to_string(absentSilence) + "\n";
}

std::vector<std::string> replayWaiter(std::optional<hypha::Duration> wait)
{
    Waiter waiter;
    waiter.wait = wait;
    StepHarness harness{waiter};
    McapReplay  replay{kFixture};
    replay.feed(waiter.position);
    EXPECT_FALSE(replay.feedIfPresent(waiter.absent));
    replay.setTrigger(waiter.position);
    replay.setTrigger(waiter.absent);
    while (replay.stepDue()) {
        harness.step(waiter, replay.next(harness));
    }
    return waiter.steps;
}

}  // namespace

/// Done when of #1065: the same file, through the replay and through a started cycle on the
/// bus, gives the same steps and the same messages, deadlines and fallbacks among them.
TEST(McapReplayTriggered, TheStepsAndMessagesAreThoseOfTheStartedCycleUnderSimulatedTime)
{
    const ParameterFile file("hypha_mcap_replay_triggered.toml", kFuserParameters);

    Fuser                     replayed;
    std::vector<PointStamped> replayedMessages;
    {
        const hypha::ConfigContext context(file.path());
        StepHarness                harness{replayed};
        McapReplay                 replay{kFixture};
        replay.feed(replayed.newest);
        replay.feed(replayed.every);
        replay.feed(replayed.position);
        replay.feed(replayed.golden);
        replay.feed(replayed.marks);
        replay.feed(replayed.lastMark);
        // In no order: the order of the ports is that of their construction.
        replay.setTrigger(replayed.newest);
        replay.setTrigger(replayed.position);
        replay.setTrigger(replayed.golden);
        replay.setTrigger(replayed.every);
        replay.setTrigger(replayed.every);
        replay.endAt(at(500));
        while (replay.stepDue()) {
            harness.step(replayed, replay.next(harness));
        }
        for (const hypha::testing::SentMessage<PointStamped>& sent :
             harness.allSent(replayed.fused)) {
            replayedMessages.push_back(sent.message);
        }
    }
    ASSERT_EQ(replayed.steps.size(), kFuserSteps.size());
    for (size_t index = 0; index < kFuserSteps.size(); ++index) {
        EXPECT_EQ(replayed.steps[index].now, at(kFuserSteps[index].first)) << "step " << index;
        EXPECT_EQ(replayed.steps[index].fired, kFuserSteps[index].second) << "step " << index;
    }

    ASSERT_TRUE(hypha::enableSimTime(at(10)));
    Fuser                             started;
    std::vector<std::vector<uint8_t>> frames;
    {
        hypha::Node                busNode("mcap_replay_triggered", file.path());
        auto                       golden = busNode.advertise<Float64>(hypha::Topic{"/golden"});
        auto                       position = busNode.advertise<Float64>(hypha::Topic{"/position"});
        auto                       burst = busNode.advertise<UInt32>(hypha::Topic{"/burst"});
        auto                       marks = busNode.advertise<UInt32>(hypha::Topic{"/marks"});
        const hypha::RawSubscriber fused = hypha_test::collectBytes<PointStamped>("/fused", frames);
        started.setup(busNode);
        ASSERT_TRUE(started.start(busNode).has_value());

        // As the player does: every sample of one time goes out before the clock moves on.
        std::map<Time, std::vector<std::function<bool()>>> sends;
        const McapReplay                                   recording{kFixture};
        const auto schedule = [&sends,
                               &recording]<typename M>(const std::string& topic, auto& out, M) {
            for (const hypha::testing::Recorded<M>& item : recording.read<M>(topic)) {
                sends[item.logTime].push_back([&out, message = item.message] {
                    return out.publish(message);
                });
            }
        };
        schedule("/golden", golden, Float64{});
        schedule("/position", position, Float64{});
        schedule("/burst", burst, UInt32{});
        schedule("/marks", marks, UInt32{});
        for (const auto& [time, publishes] : sends) {
            ASSERT_TRUE(hypha::setSimTime(time));
            for (const std::function<bool()>& publish : publishes) {
                ASSERT_TRUE(publish());
            }
            ASSERT_TRUE(busNode.runFor(1_ms).ok());
        }
        ASSERT_TRUE(hypha::setSimTime(at(500)));
        EXPECT_TRUE(hypha_test::runUntil(busNode, [&frames] {
            return frames.size() >= kFuserSteps.size();
        }));
    }
    ASSERT_TRUE(hypha::disableSimTime());

    ASSERT_EQ(started.steps.size(), replayed.steps.size());
    ASSERT_EQ(frames.size(), replayedMessages.size());
    for (size_t index = 0; index < started.steps.size(); ++index) {
        EXPECT_EQ(replayed.steps[index], started.steps[index])
            << "step " << index << ", " << started.steps[index].fired;
        PointStamped sent;
        ASSERT_TRUE(hypha::codec::decode(frames[index], sent));
        EXPECT_EQ(replayedMessages[index], sent) << "message " << index;
    }
}

TEST(McapReplayTriggered, ATriggerTheFileDoesNotHoldCountsForTheFallback)
{
    const ParameterFile            file("hypha_mcap_replay_absent.toml", waiterParameters(90));
    const hypha::ConfigContext     context(file.path());
    const std::vector<std::string> wanted{
        "10 sample", "60 sample", "100 sample", "190", "260 sample"
    };
    EXPECT_EQ(replayWaiter(std::nullopt), wanted);
}

/// The one difference to a started cycle, which runs the sample's step and then the deadline's.
TEST(McapReplayTriggered, ASampleAtTheInstantOfTheDeadlineIsOneStepWithBoth)
{
    const ParameterFile        file("hypha_mcap_replay_tie.toml", waiterParameters(0));
    const hypha::ConfigContext context(file.path());
    // The deadlines: 60, with a sample; 110; 150; and 310, after the last fed sample.
    const std::vector<std::string> wanted{
        "10 sample", "60 sample deadline", "100 sample", "150 deadline", "260 sample"
    };
    EXPECT_EQ(replayWaiter(50_ms), wanted);
}

TEST(McapReplayTriggered, AReplayWithARateStaysOnItsGridWhateverTheNodeAsksFor)
{
    const ParameterFile        file("hypha_mcap_replay_grid.toml", waiterParameters(0));
    const hypha::ConfigContext context(file.path());
    Waiter                     waiter;
    waiter.wait = 7_ms;
    StepHarness harness{waiter};
    McapReplay  replay{kFixture, hypha::Hz(20.0)};
    replay.feed(waiter.position);
    replay.endAt(at(350));
    while (replay.stepDue()) {
        harness.step(waiter, replay.next(harness));
    }
    // The deadline is spent by the first step of the grid after it.
    const std::vector<std::string> wanted{
        "50 sample",
        "100 sample deadline",
        "150 sample deadline",
        "200 deadline",
        "250",
        "300 sample",
        "350 deadline"
    };
    EXPECT_EQ(waiter.steps, wanted);
}

TEST(McapReplayTriggered, AReplayWithoutARateOrATriggerOnlyReads)
{
    McapReplay replay{kFixture};
    EXPECT_EQ(replay.read<Float64>("/golden").size(), 5U);

    const ParameterFile        file("hypha_mcap_replay_no_rate.toml", waiterParameters(0));
    const hypha::ConfigContext context(file.path());
    Waiter                     waiter;
    replay.feed(waiter.position);
    const std::string text = hypha_test::refusalOf<std::logic_error>([&replay] {
        static_cast<void>(replay.stepDue());
    });
    EXPECT_NE(text.find("neither a rate nor a trigger"), std::string::npos) << text;
}

TEST(McapReplayTriggered, ATriggerOutOfOrderIsRefused)
{
    const ParameterFile        file("hypha_mcap_replay_refusal.toml", waiterParameters(0));
    const hypha::ConfigContext context(file.path());
    Waiter                     waiter;
    McapReplay                 rated{kFixture, hypha::Hz(20.0)};
    McapReplay                 replay{kFixture};
    rated.feed(waiter.position);
    const auto refusal = [&waiter](McapReplay& of) {
        return hypha_test::refusalOf<std::logic_error>([&of, &waiter] {
            of.setTrigger(waiter.position);
        });
    };
    EXPECT_NE(refusal(rated).find("of a replay with a rate"), std::string::npos);
    EXPECT_NE(refusal(replay).find("was not fed"), std::string::npos);

    replay.feed(waiter.position);
    replay.setTrigger(waiter.position);
    const std::string early = hypha_test::refusalOf<std::logic_error>([&replay] {
        static_cast<void>(replay.stepDue());
    });
    EXPECT_NE(early.find("make the StepHarness"), std::string::npos) << early;
    EXPECT_NE(refusal(replay).find("after the replay started"), std::string::npos);
}
