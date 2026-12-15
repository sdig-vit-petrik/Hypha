// Subscriber::missingSequences() and Subscriber::state(), and the same on RawSubscriber.
// Host time, on the real bus.

#include "hypha/backend/cycle.h"
#include "hypha/testing/bus.h"
#include "hypha/testing/raw_api.h"

#include "test_types.h"

#include <gtest/gtest.h>

#include <cstdint>
#include <string>

using hypha_test::Reading;
using hypha_test::testTopic;
using namespace hypha::literals;

namespace {

/// The queue of a typed subscriber: a burst of more samples between two runs overflows it.
constexpr int DEFAULT_QUEUE = 32;

/// Counts the samples a run delivers.
struct CountSamples
{
    uint64_t* count;

    void operator()(const hypha::testing::MessagePtr<Reading>&) const
    {
        *this->count += 1U;
    }
};

struct CountRawSamples
{
    uint64_t* count;

    void operator()(const hypha::testing::RawSample&) const
    {
        *this->count += 1U;
    }
};

Reading reading(int value)
{
    Reading result;
    result.value = value;
    return result;
}

}  // namespace

TEST(SubscriberDiagnostics, AQueueOverflowRaisesTheMissingSequenceCount)
{
    hypha::testing::Bus node("diag_overflow");
    const auto          topic = hypha::Topic{testTopic("/readings")};
    uint64_t            delivered = 0;
    auto                publisher = node.advertise<Reading>(topic);
    auto                subscriber = node.subscribe<Reading>(topic, CountSamples{&delivered});

    // The first accepted frame starts the count: a loss before it is not counted.
    ASSERT_TRUE(publisher.publish(reading(0)));
    ASSERT_TRUE(hypha_test::runUntil(node, [&delivered] {
        return delivered >= 1U;
    }));
    ASSERT_EQ(subscriber.missingSequences(), 0U);

    constexpr int BURST = DEFAULT_QUEUE + 8;
    for (int index = 1; index <= BURST; ++index) {
        ASSERT_TRUE(publisher.publish(reading(index)));
    }
    ASSERT_TRUE(hypha_test::runUntil(node, [&delivered] {
        return delivered >= 1U + DEFAULT_QUEUE;
    }));
    EXPECT_EQ(subscriber.missingSequences(), 8U) << "40 sent, the queue held the last 32";
    EXPECT_EQ(subscriber.state().transport.notNewer, 0U) << "a lost frame is no refused frame";
}

TEST(SubscriberDiagnostics, AFreshSubscriberHasOnlyALoanBudget)
{
    hypha::testing::Bus node("diag_fresh");
    auto                subscriber = node.subscribe<Reading>(hypha::Topic{testTopic("/readings")});

    const hypha::InputState state = subscriber.state();
    EXPECT_GT(state.transport.loanBudget, 0U);
    hypha::InputState expected{};
    expected.transport.loanBudget = state.transport.loanBudget;
    EXPECT_EQ(state, expected);
    EXPECT_EQ(subscriber.missingSequences(), 0U);
}

TEST(SubscriberDiagnostics, TheStateCopiesEveryTransportFieldOfTheLibrary)
{
    HyphaInputState raw{};
    raw.size = sizeof(raw);
    raw.transport = {
        .not_newer = 1,
        .invalid_frame = 2,
        .corrupt_payload = 3,
        .schema_mismatch = 4,
        .loan_budget = 5,
        .loan_held = 6,
        .loan_refused = 7,
        .waiting_publishers = 8,
    };

    const hypha::InputState state = hypha::backend::toInputState(raw);

    EXPECT_EQ(state.transport, (hypha::InputTransport{1, 2, 3, 4, 5, 6, 7, 8}));
    EXPECT_EQ(state.transport.waitingPublishers, 8U) << "publishers that have not admitted it";
}

TEST(SubscriberDiagnostics, ADisabledSubscriberReadsZeroEverywhere)
{
    const hypha::testing::Subscriber<Reading> subscriber;
    EXPECT_FALSE(subscriber.enabled());
    EXPECT_EQ(subscriber.missingSequences(), 0U);
    EXPECT_EQ(subscriber.state(), hypha::InputState{});

    const hypha::testing::RawSubscriber raw;
    EXPECT_EQ(raw.missingSequences(), 0U);
    EXPECT_EQ(raw.state(), hypha::InputState{});
}

TEST(SubscriberDiagnostics, ARawSubscriberCountsAQueueOverflowToo)
{
    hypha::testing::Bus node("diag_raw_overflow");
    const std::string   topic = testTopic("/readings");
    uint64_t            delivered = 0;
    auto                publisher = node.advertise<Reading>(hypha::Topic{topic});
    std::expected<hypha::testing::RawSubscriber, hypha::Status> raw =
        hypha::testing::subscribeRawOfType(
            topic,
            {.dataType = hypha::codec::dataType<Reading>(), .md5 = hypha::codec::md5Sum<Reading>()},
            CountRawSamples{&delivered},
            2
        );
    ASSERT_TRUE(raw.has_value());

    ASSERT_TRUE(publisher.publish(reading(0)));
    ASSERT_TRUE(hypha_test::runUntil(node, [&delivered] {
        return delivered >= 1U;
    }));
    for (int index = 1; index <= 6; ++index) {
        ASSERT_TRUE(publisher.publish(reading(index)));
    }
    ASSERT_TRUE(hypha_test::runUntil(node, [&delivered] {
        return delivered >= 3U;
    }));
    EXPECT_EQ(raw->missingSequences(), 4U);
    EXPECT_GT(raw->state().transport.loanBudget, 0U);
}
