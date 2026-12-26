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
    EXPECT_FALSE(relay.speed.has());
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

namespace {

using hypha::InputVerdict;
using hypha::Time;

constexpr int64_t kLimitNanos = 100'000'000;
constexpr int64_t kStartNanos = 5'000'000'000;

/// A cycle with one port for each way the table can set a limit, and a step that records
/// what the ports showed.
class Judged final : public hypha::CycleNode
{
  public:
    Latest<Float64> limited{*this, "limited"};
    Latest<Float64> loose{*this, "loose", advisory};
    Latest<Float64> open{*this, "open", unsupervised};

    hypha::State step(const hypha::CycleTime&) override
    {
        ++this->steps;
        this->sawFresh = this->limited.fresh();
        this->sawUsable = this->limited.usable();
        this->sawVerdict = this->limited.verdict();
        return hypha::ready();
    }

    int          steps{0};
    bool         sawFresh{false};
    bool         sawUsable{false};
    InputVerdict sawVerdict{InputVerdict::NeverArrived};
};

hypha::CycleTime stepAt(int64_t nanos)
{
    hypha::CycleTime time;
    time.now = Time::fromNanos(nanos);
    return time;
}

/// A parameter file with a 100 ms limit on `limited`, no limit on `loose`
/// (`silence_ms = 0`), and a table for `open`, which is unsupervised.
class DeliverFixture : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        this->path = std::filesystem::temp_directory_path() / "hypha_step_harness_deliver.toml";
        std::ofstream output(this->path);
        output << "[ports.inputs.limited]\n"
                  "silence_ms = 100\n"
                  "[ports.inputs.loose]\n"
                  "silence_ms = 0\n"
                  "[ports.inputs.open]\n"
                  "[ports.inputs.queue]\n"
                  "silence_ms = 100\n";
        output.close();
        this->context = std::make_unique<hypha::ConfigContext>(this->path.string());
    }

    void TearDown() override
    {
        this->context.reset();
        std::filesystem::remove(this->path);
    }

    std::unique_ptr<hypha::ConfigContext> context;
    std::filesystem::path                 path;
};

}  // namespace

TEST_F(DeliverFixture, AStaleVerdictReportsTheAgeAndTheLimitOfTheTable)
{
    Judged                      judged;
    hypha::testing::StepHarness harness{judged};
    harness.deliver(judged.limited, Float64{3.0}, Time::fromNanos(kStartNanos));
    harness.step(judged, stepAt(kStartNanos + 1));
    harness.step(judged, stepAt(kStartNanos + 250'000'000));
    try {
        static_cast<void>(*judged.limited);
        FAIL() << "a stale port must throw";
    } catch (const hypha::InputNotUsable& error) {
        const std::string text = error.what();
        EXPECT_NE(
            text.find("is stale: its newest sample is 250 ms old, silence_ms = 100"),
            std::string::npos
        ) << text;
    }
}

TEST(StepHarnessLimits, DeliverToAPortWithoutSilenceMsIsRefusedAsAStartRefusesIt)
{
    const std::filesystem::path path =
        std::filesystem::temp_directory_path() / "hypha_step_harness_no_limit.toml";
    std::ofstream(path) << "[ports.inputs.limited]\nsilence_ms = 100\n[ports.inputs.loose]\n"
                           "[ports.inputs.open]\n";
    {
        const hypha::ConfigContext  context(path.string());
        Judged                      judged;
        hypha::testing::StepHarness harness{judged};
        EXPECT_THROW(
            harness.deliver(judged.loose, Float64{1.0}, Time::fromNanos(kStartNanos)),
            hypha::ParameterError
        ) << "an advisory port states its limit too";
        EXPECT_THROW(static_cast<void>(judged.loose.untimed()), hypha::ParameterError);
    }
    std::filesystem::remove(path);
}

TEST_F(DeliverFixture, ADeliveredValueIsFreshInTheFirstStepOnlyAndAdvancesReceived)
{
    Judged                      judged;
    hypha::testing::StepHarness harness{judged};
    harness.deliver(judged.limited, Float64{3.0}, Time::fromNanos(kStartNanos));
    EXPECT_EQ(judged.limited.received(), 0U) << "a capture counts it, not the sender";

    harness.step(judged, stepAt(kStartNanos + 1));
    EXPECT_TRUE(judged.sawFresh);
    EXPECT_EQ(judged.limited.received(), 1U);
    harness.step(judged, stepAt(kStartNanos + 2));
    EXPECT_FALSE(judged.sawFresh);
    EXPECT_TRUE(judged.sawUsable);
    EXPECT_EQ(judged.limited.received(), 1U);

    harness.deliver(judged.limited, Float64{4.0}, Time::fromNanos(kStartNanos + 3));
    harness.step(judged, stepAt(kStartNanos + 4));
    EXPECT_TRUE(judged.sawFresh);
    EXPECT_DOUBLE_EQ(judged.limited->data, 4.0);
    EXPECT_EQ(judged.limited.received(), 2U);
    harness.step(judged, stepAt(kStartNanos + 5));
    EXPECT_FALSE(judged.sawFresh);
}

TEST_F(DeliverFixture, ADeliveredValueReadsItsSendTimeAndASetValueReadsZero)
{
    Judged                      judged;
    hypha::testing::StepHarness harness{judged};
    EXPECT_FALSE(judged.limited.sentAt().has_value());
    EXPECT_FALSE(judged.limited.sequence().has_value());

    harness.deliver(judged.limited, Float64{3.0}, Time::fromNanos(kStartNanos));
    harness.step(judged, stepAt(kStartNanos + 1));
    ASSERT_TRUE(judged.limited.sentAt().has_value());
    EXPECT_EQ(judged.limited.sentAt()->nanos(), kStartNanos);
    // A harness has no publisher: the sequence and the publisher read zero.
    EXPECT_EQ(judged.limited.sequence(), std::optional<uint64_t>{0U});
    EXPECT_EQ(judged.limited.publisherId(), std::optional<uint64_t>{0U});

    harness.set(judged.limited, Float64{4.0});
    ASSERT_TRUE(judged.limited.sentAt().has_value());
    EXPECT_EQ(judged.limited.sentAt()->nanos(), 0);
}

TEST_F(DeliverFixture, LastKnownKeepsTheValueOfAPortThatWentStale)
{
    Judged                      judged;
    hypha::testing::StepHarness harness{judged};
    harness.deliver(judged.limited, Float64{3.0}, Time::fromNanos(kStartNanos));
    harness.step(judged, stepAt(kStartNanos + 10));
    harness.step(judged, stepAt(kStartNanos + 2 * kLimitNanos));
    EXPECT_FALSE(judged.limited.usable());
    EXPECT_TRUE(judged.limited.has());
    EXPECT_DOUBLE_EQ(judged.limited.lastKnown().data, 3.0);
}

TEST_F(DeliverFixture, ADeliverAndSetReplaceEachOther)
{
    Judged                      judged;
    hypha::testing::StepHarness harness{judged};
    harness.set(judged.limited, Float64{1.0});
    harness.setStale(judged.limited);
    EXPECT_TRUE(judged.limited.stale());

    harness.deliver(judged.limited, Float64{2.0}, Time::fromNanos(kStartNanos));
    harness.step(judged, stepAt(kStartNanos + 1));
    EXPECT_TRUE(judged.limited.usable());
    EXPECT_FALSE(judged.limited.stale());
    EXPECT_DOUBLE_EQ(judged.limited->data, 2.0);

    harness.set(judged.limited, Float64{9.0});
    harness.step(judged, stepAt(kStartNanos + 10 * kLimitNanos));
    EXPECT_TRUE(judged.limited.usable()) << "set() states a verdict; no age follows";
    EXPECT_DOUBLE_EQ(judged.limited->data, 9.0);

    harness.deliver(judged.limited, Float64{2.0}, Time::fromNanos(kStartNanos));
    harness.setNeverArrived(judged.limited);
    harness.step(judged, stepAt(kStartNanos + 1));
    EXPECT_EQ(judged.limited.verdict(), InputVerdict::NeverArrived);
    EXPECT_FALSE(judged.limited.has());
}

TEST(StepHarnessDeliver, ADeliverWithoutALoadedConfigurationIsRefused)
{
    Judged                      judged;
    hypha::testing::StepHarness harness{judged};
    EXPECT_THROW(
        harness.deliver(judged.limited, Float64{1.0}, Time::fromNanos(kStartNanos)),
        std::logic_error
    );
    harness.deliver(judged.open, Float64{1.0}, Time::fromNanos(kStartNanos));
    harness.step(judged, stepAt(kStartNanos + 1));
    EXPECT_TRUE(judged.open.usable()) << "an unsupervised port reads no table";
}

/// #271: the counter of an input advances under the harness as it does on the bus. A
/// code that decides "a new sample arrived" from received() sees every sample in a step
/// test, not only the first.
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

TEST_F(DeliverFixture, TwoValuesDeliveredBeforeOneStepAreTwoReceivedAndTheNewestIsHeld)
{
    Judged                      judged;
    hypha::testing::StepHarness harness{judged};
    harness.deliver(judged.limited, Float64{1.0}, Time::fromNanos(kStartNanos));
    harness.deliver(judged.limited, Float64{2.0}, Time::fromNanos(kStartNanos + 5));
    harness.step(judged, stepAt(kStartNanos + 10));
    EXPECT_EQ(judged.limited.received(), 2U) << "the source accepted both";
    ASSERT_TRUE(judged.sawUsable);
    EXPECT_DOUBLE_EQ(judged.limited.lastKnown().data, 2.0) << "the step took the newest";
}

TEST_F(DeliverFixture, AValueThatIsStaleWhenCapturedIsReceivedAndNotHeld)
{
    Judged                      judged;
    hypha::testing::StepHarness harness{judged};
    harness.deliver(judged.limited, Float64{1.0}, Time::fromNanos(kStartNanos));
    harness.step(judged, stepAt(kStartNanos + 10 * kLimitNanos));
    EXPECT_EQ(judged.limited.received(), 1U);
    EXPECT_EQ(judged.limited.verdict(), InputVerdict::Stale);
    EXPECT_FALSE(judged.limited.has());
    EXPECT_FALSE(judged.sawUsable);
}

TEST_F(DeliverFixture, SetNeverArrivedStartsTheCountersOver)
{
    Judged                      judged;
    hypha::testing::StepHarness harness{judged};
    harness.set(judged.limited, Float64{1.0});
    harness.step(judged);
    ASSERT_EQ(judged.limited.received(), 1U);
    harness.setNeverArrived(judged.limited);
    EXPECT_EQ(judged.limited.received(), 0U);
}

namespace {

/// One Arrivals port with the 100 ms limit of the fixture; the step records what it showed.
class Queued final : public hypha::CycleNode
{
  public:
    Arrivals<Float64> queue{*this, "queue"};

    hypha::State step(const hypha::CycleTime&) override
    {
        this->seen.clear();
        for (const Float64& sample : this->queue.samples()) {
            this->seen.push_back(sample.data);
        }
        this->sawVerdict = this->queue.verdict();
        return hypha::ready();
    }

    std::vector<double> seen;
    InputVerdict        sawVerdict{InputVerdict::NeverArrived};
};

}  // namespace

TEST_F(DeliverFixture, DeliveredArrivalsGoToOneStepAndThePortGoesStaleByItsNewestSample)
{
    Queued                      queued;
    hypha::testing::StepHarness harness{queued};
    const int64_t               newest = kStartNanos + 10;
    harness.deliver(queued.queue, {Float64{1.0}, Float64{2.0}}, Time::fromNanos(newest));

    harness.step(queued, stepAt(kStartNanos + 20));
    EXPECT_EQ(queued.seen, (std::vector<double>{1.0, 2.0}));
    EXPECT_EQ(queued.sawVerdict, InputVerdict::Usable);

    // No new sample: usable while the newest one is within the limit, inclusive.
    harness.step(queued, stepAt(newest + kLimitNanos));
    EXPECT_TRUE(queued.seen.empty());
    EXPECT_EQ(queued.sawVerdict, InputVerdict::Usable);
    EXPECT_FALSE(queued.queue.stale());

    harness.step(queued, stepAt(newest + kLimitNanos + 1));
    EXPECT_TRUE(queued.seen.empty());
    EXPECT_EQ(queued.sawVerdict, InputVerdict::Stale);
    EXPECT_TRUE(queued.queue.stale());

    // A new delivery ends the staleness.
    const int64_t later = kStartNanos + 500'000'000;
    harness.deliver(queued.queue, {Float64{3.0}}, Time::fromNanos(later));
    harness.step(queued, stepAt(later + 1));
    EXPECT_EQ(queued.seen, (std::vector<double>{3.0}));
    EXPECT_EQ(queued.sawVerdict, InputVerdict::Usable);
}

TEST_F(DeliverFixture, ArrivalsFirstJudgedStaleAreNotDeliveredAsACaptureRefusesThem)
{
    Queued                      queued;
    hypha::testing::StepHarness harness{queued};
    harness.deliver(queued.queue, {Float64{4.0}}, Time::fromNanos(kStartNanos));
    harness.step(queued, stepAt(kStartNanos + 10 * kLimitNanos));
    EXPECT_TRUE(queued.seen.empty());
    EXPECT_EQ(queued.sawVerdict, InputVerdict::Stale);
}

TEST_F(DeliverFixture, ASetAfterDeliveredArrivalsReplacesTheDeliveredState)
{
    Queued                      queued;
    hypha::testing::StepHarness harness{queued};
    harness.deliver(queued.queue, {Float64{1.0}}, Time::fromNanos(kStartNanos));
    harness.set(queued.queue, {Float64{7.0}});
    harness.step(queued, stepAt(kStartNanos + 50 * kLimitNanos));
    EXPECT_EQ(queued.seen, (std::vector<double>{7.0}));
    EXPECT_EQ(queued.sawVerdict, InputVerdict::Usable);
    harness.step(queued, stepAt(kStartNanos + 60 * kLimitNanos));
    EXPECT_EQ(queued.sawVerdict, InputVerdict::Usable);
}

TEST_F(DeliverFixture, DeliveredArrivalsAreCountedBySampleAndOnlyWhenUsable)
{
    Queued                      queued;
    hypha::testing::StepHarness harness{queued};
    harness.deliver(queued.queue, {Float64{1.0}, Float64{2.0}}, Time::fromNanos(kStartNanos));
    harness.step(queued, stepAt(kStartNanos + 1));
    EXPECT_EQ(queued.queue.received(), 2U);

    harness.step(queued, stepAt(kStartNanos + 2));
    EXPECT_EQ(queued.queue.received(), 2U);

    harness.deliver(queued.queue, {Float64{3.0}}, Time::fromNanos(kStartNanos + 3));
    harness.step(queued, stepAt(kStartNanos + 4));
    EXPECT_EQ(queued.queue.received(), 3U);

    harness.deliver(queued.queue, {Float64{4.0}}, Time::fromNanos(kStartNanos));
    harness.step(queued, stepAt(kStartNanos + 10 * kLimitNanos));
    EXPECT_EQ(queued.queue.received(), 4U) << "accepted";
}

TEST_F(DeliverFixture, SetArrivalsAreCountedBySample)
{
    Queued                      queued;
    hypha::testing::StepHarness harness{queued};
    harness.set(queued.queue, {Float64{1.0}, Float64{2.0}, Float64{3.0}});
    harness.step(queued);
    EXPECT_EQ(queued.queue.received(), 3U);
    harness.step(queued);
    EXPECT_EQ(queued.queue.received(), 3U);
}

namespace {

/// A step that reads the framework clock instead of its CycleTime, as ported code may.
class ReadsTheClock final : public hypha::CycleNode
{
  public:
    hypha::State step(const hypha::CycleTime&) override
    {
        this->clock = hypha::now().nanos();
        return hypha::ready();
    }

    int64_t clock{0};
};

}  // namespace

// A step reads its own time: hypha::now() is the step's CycleTime::now, with or without
// simulated time in the process.
TEST(StepHarness, NowInAStepIsTheStepTime)
{
    ReadsTheClock               node;
    hypha::testing::StepHarness harness{node};
    const hypha::CycleTime      first = stepAt(kStartNanos);
    const hypha::CycleTime      second = stepAt(kStartNanos + kLimitNanos);

    harness.step(node, first);
    EXPECT_EQ(node.clock, first.now.nanos());

    ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(kStartNanos + 7 * kLimitNanos)));
    harness.step(node, second);
    EXPECT_EQ(node.clock, second.now.nanos()) << "the process's simulated time does not reach it";
    EXPECT_EQ(hypha::now().nanos(), kStartNanos + 7 * kLimitNanos) << "and is back after it";
    ASSERT_TRUE(hypha::disableSimTime());
}

namespace {

/// A magnetometer-like node: every port is optional, and each has its own state in the
/// parameter file of OptionalPortsFixture.
///   mag    wired, 100 ms limit        debug  wired
///   aux    `topic = ""`               tf     no table
///   absent no table
class Optionals final : public hypha::CycleNode
{
  public:
    Arrivals<Float64> mag{*this, "mag", optionalTopic};
    Latest<Float64>   tilt{*this, "tilt", optionalTopic};
    Arrivals<Float64> aux{*this, "aux", optionalTopic};
    Latest<Float64>   absent{*this, "absent", optionalTopic};
    Output<Float64>   debug{*this, "debug", optionalTopic};
    Output<Float64>   tf{*this, "tf", optionalTopic};

    /// Reads an input only behind its enabled(), as a step with an optional input does, and
    /// sends on both outputs, which a disabled output accepts and drops.
    hypha::State step(const hypha::CycleTime&) override
    {
        if (this->mag.enabled()) {
            this->sawMag.assign(this->mag.samples().begin(), this->mag.samples().end());
            this->sawMagVerdict = this->mag.verdict();
        }
        if (this->tilt.enabled()) {
            this->sawTiltVerdict = this->tilt.verdict();
        }
        this->debug.send(Float64{1.0});
        this->tf.send(Float64{2.0});
        return hypha::ready();
    }

    std::vector<bool> enabledPorts() const
    {
        return {
            this->mag.enabled(),
            this->tilt.enabled(),
            this->aux.enabled(),
            this->absent.enabled(),
            this->debug.enabled(),
            this->tf.enabled(),
        };
    }

    /// What the step read; no verdict when it skipped the port because it is disabled.
    std::vector<Float64>        sawMag;
    std::optional<InputVerdict> sawMagVerdict;
    std::optional<InputVerdict> sawTiltVerdict;
};

/// The tables of Optionals, with `topic` set for `mag`, `tilt` and `debug` only.
std::string optionalPortsFile(const std::string& topicPrefix)
{
    std::string text;
    for (const std::string input : {"mag", "tilt"}) {
        text += "[ports.inputs." + input + "]\ntopic = '" + topicPrefix + "/" + input + "'\n";
        text += "silence_ms = 100\n";
    }
    text += "[ports.inputs.aux]\ntopic = ''\n";
    text += "[ports.outputs.debug]\ntopic = '" + topicPrefix + "/debug'\n";
    return text;
}

/// A parameter file that is removed when the test ends, also when an assertion failed.
class TempToml
{
  public:
    TempToml(const std::string& name, const std::string& text)
        : path_(std::filesystem::temp_directory_path() / name)
    {
        std::ofstream(this->path_) << text;
    }

    TempToml(const TempToml&) = delete;
    TempToml& operator=(const TempToml&) = delete;

    ~TempToml()
    {
        std::error_code ignored;
        std::filesystem::remove(this->path_, ignored);
    }

    std::string path() const
    {
        return this->path_.string();
    }

  private:
    std::filesystem::path path_;
};

class OptionalPortsFixture : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        this->path =
            std::filesystem::temp_directory_path() / "hypha_step_harness_optional_ports.toml";
        std::ofstream(this->path) << optionalPortsFile("/harness");
        this->context = std::make_unique<hypha::ConfigContext>(this->path.string());
    }

    void TearDown() override
    {
        this->context.reset();
        std::filesystem::remove(this->path);
    }

    std::unique_ptr<hypha::ConfigContext> context;
    std::filesystem::path                 path;
};

}  // namespace

TEST_F(OptionalPortsFixture, APortThatTheFileWiresIsEnabledAndOneItLeavesOutIsNot)
{
    Optionals                   node;
    hypha::testing::StepHarness harness{node};
    EXPECT_EQ(node.enabledPorts(), (std::vector<bool>{true, true, false, false, true, false}));
}

TEST_F(OptionalPortsFixture, AWiredOptionalArrivalsPortGivesEachOfTheThreeVerdicts)
{
    Optionals                   node;
    hypha::testing::StepHarness harness{node};

    harness.step(node, stepAt(kStartNanos));
    EXPECT_EQ(node.sawMagVerdict, InputVerdict::NeverArrived);
    EXPECT_TRUE(node.sawMag.empty());

    harness.deliver(node.mag, {Float64{1.0}, Float64{2.0}}, Time::fromNanos(kStartNanos));
    harness.step(node, stepAt(kStartNanos + kLimitNanos));
    EXPECT_EQ(node.sawMagVerdict, InputVerdict::Usable);
    ASSERT_EQ(node.sawMag.size(), 2U);
    EXPECT_DOUBLE_EQ(node.sawMag[1].data, 2.0);

    harness.step(node, stepAt(kStartNanos + kLimitNanos + 1));
    EXPECT_EQ(node.sawMagVerdict, InputVerdict::Stale);
    EXPECT_TRUE(node.sawMag.empty());
    EXPECT_TRUE(node.mag.stale());
}

TEST_F(OptionalPortsFixture, AWiredOptionalLatestPortGivesEachOfTheThreeVerdicts)
{
    Optionals                   node;
    hypha::testing::StepHarness harness{node};

    harness.step(node, stepAt(kStartNanos));
    EXPECT_EQ(node.sawTiltVerdict, InputVerdict::NeverArrived);

    harness.deliver(node.tilt, Float64{0.5}, Time::fromNanos(kStartNanos));
    harness.step(node, stepAt(kStartNanos + kLimitNanos));
    EXPECT_EQ(node.sawTiltVerdict, InputVerdict::Usable);
    EXPECT_DOUBLE_EQ(node.tilt->data, 0.5);

    harness.step(node, stepAt(kStartNanos + kLimitNanos + 1));
    EXPECT_EQ(node.sawTiltVerdict, InputVerdict::Stale);
    EXPECT_DOUBLE_EQ(node.tilt.lastKnown().data, 0.5);
}

TEST_F(OptionalPortsFixture, ADeliverToADisabledPortIsRefusedWithTheReason)
{
    Optionals                   node;
    hypha::testing::StepHarness harness{node};
    const auto                  reasonOf = [](const auto& deliver) {
        try {
            deliver();
        } catch (const std::logic_error& error) {
            return std::string(error.what());
        }
        return std::string{};
    };

    const std::string noTable = reasonOf([&]() {
        harness.deliver(node.absent, Float64{1.0}, Time::fromNanos(kStartNanos));
    });
    EXPECT_NE(noTable.find("deliver()"), std::string::npos) << noTable;
    EXPECT_NE(noTable.find("ports.inputs.absent"), std::string::npos) << noTable;
    EXPECT_NE(noTable.find("disabled"), std::string::npos) << noTable;
    EXPECT_NE(noTable.find("`topic`"), std::string::npos) << noTable;

    const std::string emptyTopic = reasonOf([&]() {
        harness.deliver(node.aux, {Float64{1.0}}, Time::fromNanos(kStartNanos));
    });
    EXPECT_NE(emptyTopic.find("ports.inputs.aux"), std::string::npos) << emptyTopic;

    harness.step(node, stepAt(kStartNanos + 1));
    EXPECT_EQ(node.absent.verdict(), InputVerdict::NeverArrived);
    EXPECT_FALSE(node.absent.has());
    EXPECT_TRUE(node.aux.samples().empty());
}

TEST_F(OptionalPortsFixture, AnOutputTheFileWiresKeepsItsSendsAndOneItLeavesOutDropsThem)
{
    Optionals                   node;
    hypha::testing::StepHarness harness{node};
    harness.step(node, stepAt(kStartNanos));

    ASSERT_EQ(harness.sent(node.debug).size(), 1U);
    EXPECT_DOUBLE_EQ(harness.sent(node.debug)[0].data, 1.0);
    EXPECT_TRUE(harness.sent(node.tf).empty()) << "a disabled output sends nothing";
}

TEST(StepHarnessOptionalPorts, WithoutAParameterFileEveryOptionalPortIsDisabled)
{
    Optionals                   node;
    hypha::testing::StepHarness harness{node};
    EXPECT_EQ(node.enabledPorts(), std::vector<bool>(6, false));
    EXPECT_THROW(
        harness.deliver(node.mag, {Float64{1.0}}, Time::fromNanos(kStartNanos)), std::logic_error
    );
}

TEST(StepHarnessOptionalPorts, APortThatRequiresItsTopicIsEnabledWithOrWithoutAFile)
{
    Relay                       relay;
    hypha::testing::StepHarness harness{relay};
    EXPECT_TRUE(relay.speed.enabled());
    EXPECT_TRUE(relay.marks.enabled());
    EXPECT_TRUE(relay.command.enabled());
}

TEST_F(OptionalPortsFixture, TheHarnessLeavesThePortsAsItFoundThemWhenItIsGone)
{
    Optionals node;
    {
        hypha::testing::StepHarness harness{node};
        ASSERT_TRUE(node.mag.enabled());
    }
    EXPECT_EQ(node.enabledPorts(), std::vector<bool>(6, false));
}

TEST(StepHarnessOptionalPorts, ATopicNameAStartWouldRefuseIsRefusedAndTheCycleStaysFree)
{
    const TempToml file(
        "hypha_step_harness_bad_topic.toml", "[ports.inputs.mag]\ntopic = 'no slash'\n"
    );
    const hypha::ConfigContext context(file.path());
    Optionals                  node;
    EXPECT_THROW(hypha::testing::StepHarness{node}, hypha::ConfigError);
    EXPECT_THROW(hypha::testing::StepHarness{node}, hypha::ConfigError)
        << "the refusal left no harness holding the cycle";
}

TEST(StepHarnessOptionalPorts, AnEntryThatIsAPlainStringIsRefusedAsAStartRefusesIt)
{
    const TempToml file(
        "hypha_step_harness_plain_entry.toml", "[ports.inputs]\nmag = '/plain/mag'\n"
    );
    const hypha::ConfigContext context(file.path());
    Optionals                  node;
    try {
        hypha::testing::StepHarness harness{node};
        FAIL() << "a plain string entry must be refused";
    } catch (const hypha::ConfigError& error) {
        EXPECT_NE(std::string(error.what()).find("ports.inputs.mag"), std::string::npos)
            << error.what();
    }
}

TEST_F(OptionalPortsFixture, ASetOrAStaleVerdictOnADisabledInputIsRefusedAndNeverArrivedIsNot)
{
    Optionals                   node;
    hypha::testing::StepHarness harness{node};
    EXPECT_THROW(harness.set(node.absent, Float64{1.0}), std::logic_error);
    EXPECT_THROW(harness.setStale(node.absent), std::logic_error);
    EXPECT_THROW(harness.setStagnant(node.absent, true), std::logic_error);
    EXPECT_THROW(harness.set(node.aux, {Float64{1.0}}), std::logic_error);
    EXPECT_THROW(harness.setStale(node.aux), std::logic_error);
    try {
        harness.set(node.absent, Float64{1.0});
    } catch (const std::logic_error& error) {
        EXPECT_NE(
            std::string(error.what()).find("set() on input ports.inputs.absent"), std::string::npos
        ) << error.what();
    }

    harness.setNeverArrived(node.absent);
    harness.setNeverArrived(node.aux);
    harness.step(node, stepAt(kStartNanos));
    EXPECT_EQ(node.absent.verdict(), InputVerdict::NeverArrived);
    EXPECT_FALSE(node.absent.has());

    harness.set(node.tilt, Float64{1.0});
    EXPECT_TRUE(node.tilt.usable()) << "a wired port takes a verdict";
}

TEST_F(OptionalPortsFixture, AnEnabledOutputReportsASubscriberAndADisabledOneDoesNot)
{
    Optionals node;
    EXPECT_FALSE(node.debug.hasSubscribers());
    hypha::testing::StepHarness harness{node};
    EXPECT_TRUE(node.debug.hasSubscribers());
    EXPECT_FALSE(node.tf.hasSubscribers());
    EXPECT_FALSE(node.debug.subscriberCount().has_value()) << "no transport counts one";
}

/// A harness leaves no enablement behind: a later start reads the node's own file.
TEST(StepHarnessOptionalPorts, ANodeStartedAfterAHarnessEnablesWhatItsOwnFileSays)
{
    Optionals node;
    {
        const TempToml file("hypha_step_harness_before_start.toml", optionalPortsFile("/before"));
        const hypha::ConfigContext  context(file.path());
        hypha::testing::StepHarness harness{node};
        ASSERT_TRUE(node.mag.enabled());
    }
    const std::string topic = hypha_test::testTopic("/after_harness");
    const TempToml    file(
        "hypha_step_harness_after_harness.toml",
        "[ports.inputs.tilt]\ntopic = '" + topic
            + "/tilt'\nsilence_ms = 100\n"
              "[ports.outputs.tf]\ntopic = '"
            + topic + "/tf'\n"
    );
    hypha::Node node2("harness_after", file.path());
    node.setRate(hypha::Hz(100.0));
    const std::expected<void, std::string> started = node.start(node2);
    ASSERT_TRUE(started.has_value()) << started.error();
    EXPECT_EQ(node.enabledPorts(), (std::vector<bool>{false, true, false, false, false, true}));
}

TEST(StepHarnessOptionalPorts, TwoHarnessesOneAfterTheOtherEachReadTheirOwnFile)
{
    Optionals node;
    {
        const TempToml file(
            "hypha_step_harness_first.toml",
            "[ports.inputs.mag]\ntopic = '/first/mag'\nsilence_ms = 100\n"
        );
        const hypha::ConfigContext  context(file.path());
        hypha::testing::StepHarness harness{node};
        EXPECT_EQ(
            node.enabledPorts(), (std::vector<bool>{true, false, false, false, false, false})
        );
    }
    EXPECT_EQ(node.enabledPorts(), std::vector<bool>(6, false));
    {
        const TempToml file(
            "hypha_step_harness_second.toml",
            "[ports.inputs.tilt]\ntopic = '/second/tilt'\nsilence_ms = 100\n"
        );
        const hypha::ConfigContext  context(file.path());
        hypha::testing::StepHarness harness{node};
        EXPECT_EQ(
            node.enabledPorts(), (std::vector<bool>{false, true, false, false, false, false})
        );
    }
}

TEST_F(DeliverFixture, APortThatRequiresItsTopicIsEnabledEvenWhenItsTableLacksOne)
{
    Judged                      judged;
    hypha::testing::StepHarness harness{judged};
    EXPECT_TRUE(judged.limited.enabled())
        << "a start would refuse the table; the harness does not check it";
    EXPECT_TRUE(judged.open.enabled());
}
