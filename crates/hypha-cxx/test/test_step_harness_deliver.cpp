// testing::StepHarness::deliver(): an input judged by its own send time and the limits of the
// port table, as a started cycle judges it.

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
    EXPECT_THROW(static_cast<void>(*judged.limited), hypha::InputNotUsable);
    EXPECT_TRUE(judged.limited.hasLastKnown());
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
    EXPECT_FALSE(judged.limited.hasLastKnown());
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
    EXPECT_FALSE(judged.limited.hasLastKnown());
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

TEST_F(DeliverFixture, APortThatRequiresItsTopicIsEnabledEvenWhenItsTableLacksOne)
{
    Judged                      judged;
    hypha::testing::StepHarness harness{judged};
    EXPECT_TRUE(judged.limited.enabled())
        << "a start would refuse the table; the harness does not check it";
    EXPECT_TRUE(judged.open.enabled());
}
