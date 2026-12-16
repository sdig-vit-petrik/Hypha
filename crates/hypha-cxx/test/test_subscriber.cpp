#include "hypha/testing/bus.h"

#include "test_types.h"

#include <gtest/gtest.h>

#include <chrono>
#include <optional>
#include <thread>
#include <vector>

using hypha_test::Reading;
using hypha_test::testTopic;
using namespace hypha::literals;

namespace {

/// Run in short steps until the callback received a message. One short run
/// can end before a loaded machine delivers the sample.
void runUntilReceived(hypha::testing::Bus& node, const hypha_test::Received<Reading>& received)
{
    constexpr int MAX_STEPS = 500;
    for (int step = 0; step < MAX_STEPS; ++step) {
        (void)node.runFor(hypha::Duration::fromMillis(1));
        if (received.count() > 0U) {
            return;
        }
    }
}

class SubscriberFixture : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(1000000000)));
        this->node.emplace("subscriber_test");
    }

    std::optional<hypha::testing::Bus> node;
};

}  // namespace

TEST_F(SubscriberFixture, EmptyTopicIsRefused)
{
    const std::string refusal = hypha_test::refusalOf([] {
        static_cast<void>(hypha::testing::Bus().subscribe<Reading>(hypha::Topic{""}));
    });
    EXPECT_NE(refusal.find("InvalidArgument"), std::string::npos) << refusal;
}

TEST_F(SubscriberFixture, DefaultSubscriberIsDisabled)
{
    const hypha::testing::Subscriber<Reading> sub;

    EXPECT_FALSE(sub.enabled());
}

TEST_F(SubscriberFixture, TypedWildcardSubscriberReceivesFromAMatchingTopic)
{
    const std::string topic = testTopic("/wild_typed/x");
    auto              pub = hypha::testing::Bus().advertise<Reading>(hypha::Topic{topic});
    ASSERT_TRUE(pub.enabled());

    // A wildcard follows the topics that exist when it is created, so the
    // publisher is created first. The subscriber gets the same typed callback
    // a literal topic gets.
    const hypha_test::Receiver<Reading> received{testTopic("/wild_typed/*")};
    ASSERT_TRUE(received.enabled());

    ASSERT_TRUE(pub.publish(Reading{7, "seven"}));
    runUntilReceived(*node, received);
    const auto value = received.newest();
    ASSERT_TRUE(value);
    EXPECT_EQ(value->value, 7);
    EXPECT_EQ(value->label, "seven");
}

TEST_F(SubscriberFixture, TypedWildcardWithAStarInsideASegmentIsRefused)
{
    // A star that is not a whole segment matches nothing, so the pattern is
    // refused as an invalid topic instead of subscribing to nothing.
    ::testing::internal::CaptureStderr();
    const std::string refusal = hypha_test::refusalOf([] {
        static_cast<void>(
            hypha::testing::Bus().subscribe<Reading>(hypha::Topic{testTopic("/wild_typed/b*")})
        );
    });
    (void)::testing::internal::GetCapturedStderr();
    EXPECT_NE(refusal.find("InvalidTopic"), std::string::npos) << refusal;
}

TEST_F(SubscriberFixture, AnArrivalReachesTheCallbackOnce)
{
    auto pub = hypha::testing::Bus().advertise<Reading>(hypha::Topic{testTopic("/readings")});
    const hypha_test::Receiver<Reading> received{testTopic("/readings")};

    ASSERT_TRUE(pub.publish(Reading{5, "five"}));
    runUntilReceived(*node, received);

    const auto value = received.newest();
    ASSERT_TRUE(value);
    EXPECT_EQ(value->value, 5);
    EXPECT_EQ(received.count(), 1U);
}

TEST_F(SubscriberFixture, NodeSubscribeAndAdvertise)
{
    const std::string topic = testTopic("/node_pub_sub");
    auto              pub = hypha::testing::Bus().advertise<Reading>(hypha::Topic{topic});

    const hypha_test::Receiver<Reading> received{topic};
    ASSERT_TRUE(received.enabled());
    EXPECT_TRUE(pub.publish(Reading{42, "forty-two"}));
    EXPECT_EQ(pub.lastPublishStatus(), hypha::Status::Ok);
    runUntilReceived(*node, received);
    ASSERT_TRUE(received.newest());
    EXPECT_EQ(received.newest()->value, 42);
}

TEST(SubscriberNoPublisherWarning, TheDefaultDelayIsFiveSeconds)
{
    constexpr uint64_t FIVE_SECONDS = 5'000'000'000ULL;

    EXPECT_EQ(hypha::backend::subscriberOptions(8).no_publisher_warning_after_nanos, FIVE_SECONDS);
}
