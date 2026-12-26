// The options of a typed endpoint: the queue depth a reader asks for and the payload bound
// of a publisher. Every topic has one fixed shape below the C ABI; these tests hold the C++
// wiring of the options to it.

#include "hypha/cycle_node.h"
#include "hypha/hypha.h"
#include "hypha/raw_api.h"
#include "hypha/raw_publisher.h"

#include "test_types.h"

#include <geometry_msgs/Pose.h>
#include <gtest/gtest.h>
#include <sensor_msgs/Image.h>
#include <sensor_msgs/PointCloud2.h>
#include <std_msgs/ColorRGBA.h>
#include <std_msgs/Float32MultiArray.h>
#include <std_msgs/Float64.h>
#include <std_msgs/String.h>
#include <std_msgs/UInt8MultiArray.h>

#include <cstdint>
#include <cstring>
#include <optional>
#include <stdexcept>
#include <string>
#include <vector>

using Float64 = std_msgs::Float64;
using hypha_test::testTopic;

namespace {

struct NoStep
{
    hypha::State operator()(const hypha::CycleTime&) const
    {
        return hypha::ready();
    }
};

/// Keeps the size of each text it receives.
struct TextSizes
{
    std::vector<size_t>* sizes;

    void operator()(const hypha::MessagePtr<std_msgs::String>& message) const
    {
        this->sizes->push_back(message->data.size());
    }
};

/// Keeps the value of each Float64 it receives.
struct Values
{
    std::vector<double>* values;

    void operator()(const hypha::MessagePtr<Float64>& message) const
    {
        this->values->push_back(message->data);
    }
};

std_msgs::UInt8MultiArray bytesOfSize(size_t size)
{
    std_msgs::UInt8MultiArray message{};
    message.data.assign(size, 0x5A);
    return message;
}

class EndpointOptionsFixture : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(1000000000)));
        this->node.emplace("endpoint_options_test");
    }

    void TearDown() override
    {
        this->node.reset();
        static_cast<void>(hypha::disableSimTime());
    }

    std::optional<hypha::Node> node;
};

// A subscriber may open a topic before any publisher: the topic has no configured service,
// so the reader that comes first receives what a later publisher sends.
TEST_F(EndpointOptionsFixture, ASubscriberOpensATopicBeforeItsPublisher)
{
    const std::string   topic = testTopic("/subscriber_first");
    std::vector<double> values;
    auto subscriber = this->node->subscribe<Float64>(hypha::Topic{topic}, Values{&values});
    ASSERT_TRUE(subscriber.enabled());

    auto    publisher = this->node->advertise<Float64>(hypha::Topic{topic});
    Float64 message{};
    message.data = 4.5;
    ASSERT_TRUE(publisher.publish(message)) << publisher.lastPublishStatus().name();
    ASSERT_TRUE(hypha_test::runUntil(*this->node, [&values] {
        return !values.empty();
    }));
    EXPECT_EQ(values.front(), 4.5);
}

TEST_F(EndpointOptionsFixture, ARawSubscriberOpensATopicBeforeItsPublisher)
{
    const std::string    topic = testTopic("/raw_subscriber_first");
    const hypha::RawType type{
        .dataType = hypha::codec::dataType<std_msgs::ColorRGBA>(),
        .md5 = hypha::codec::md5Sum<std_msgs::ColorRGBA>(),
        .definition = hypha::codec::definition<std_msgs::ColorRGBA>()
    };
    auto early = hypha::subscribeRawOfType(topic, type, [](const hypha::RawSample&) {
    });
    EXPECT_TRUE(early.has_value()) << early.error().name();
    EXPECT_TRUE(hypha::rawPublisher(topic, type).has_value());
}

// The deepest queue a subscriber may ask for is 256 samples: a deeper one is refused below
// the C ABI, and the status names it.
TEST_F(EndpointOptionsFixture, ARawSubscriberDepthAbove256IsInvalidArgument)
{
    const std::string    topic = testTopic("/raw_depth");
    const hypha::RawType type{
        .dataType = hypha::codec::dataType<Float64>(), .md5 = hypha::codec::md5Sum<Float64>()
    };
    auto deepest = hypha::subscribeRawOfType(
        topic,
        type,
        [](const hypha::RawSample&) {
        },
        256
    );
    EXPECT_TRUE(deepest.has_value()) << deepest.error().name();
    auto tooDeep = hypha::subscribeRawOfType(
        topic,
        type,
        [](const hypha::RawSample&) {
        },
        257
    );
    ASSERT_FALSE(tooDeep.has_value());
    EXPECT_EQ(tooDeep.error(), hypha::Status::InvalidArgument);
}

TEST_F(EndpointOptionsFixture, AnArrivalsPerStepAbove256FailsStartWithInvalidArgument)
{
    const std::string topic = testTopic("/per_step_depth");

    hypha::Cycle             fits("per_step_fits_cycle");
    hypha::Arrivals<Float64> deepest{
        fits, hypha::Topic{topic}, hypha::perStep(256), hypha::unsupervised
    };
    fits.setRate(hypha::Hz(100.0));
    const auto started = fits.start(*this->node, NoStep{});
    EXPECT_TRUE(started.has_value()) << started.error();

    hypha::Cycle             deep("per_step_deep_cycle");
    hypha::Arrivals<Float64> tooDeep{
        deep, hypha::Topic{topic}, hypha::perStep(257), hypha::unsupervised
    };
    deep.setRate(hypha::Hz(100.0));
    const auto refused = deep.start(*this->node, NoStep{});
    ASSERT_FALSE(refused.has_value());
    EXPECT_NE(refused.error().find("InvalidArgument"), std::string::npos) << refused.error();
}

// queueSize() sets the depth of a typed subscriber's queue: 1 to 256, refused above.
TEST_F(EndpointOptionsFixture, ASubscriberQueueSizeAbove256IsInvalidArgument)
{
    const std::string topic = testTopic("/queue_size");
    EXPECT_NO_THROW(
        static_cast<void>(
            this->node->subscribe<Float64>(hypha::Topic{topic}, {}, hypha::queueSize(200))
        )
    );
    try {
        static_cast<void>(
            this->node->subscribe<Float64>(hypha::Topic{topic}, {}, hypha::queueSize(257))
        );
        FAIL() << "a queue of 257 samples was accepted";
    } catch (const hypha::StatusError& refused) {
        EXPECT_EQ(refused.status(), hypha::Status::InvalidArgument) << refused.what();
    }
}

TEST_F(EndpointOptionsFixture, ALatestQueueSizeAbove256FailsStartWithInvalidArgument)
{
    const std::string topic = testTopic("/latest_queue_depth");

    hypha::Cycle           fits("latest_fits_cycle");
    hypha::Latest<Float64> deepest{
        fits, hypha::Topic{topic}, hypha::queueSize(256), hypha::unsupervised
    };
    fits.setRate(hypha::Hz(100.0));
    const auto started = fits.start(*this->node, NoStep{});
    EXPECT_TRUE(started.has_value()) << started.error();

    // The second depth is 1 above 32 bits: a depth is never cut down to one that fits.
    for (const std::size_t samples : {std::size_t{257}, (std::size_t{1} << 32U) + 1U}) {
        hypha::Cycle           deep("latest_deep_cycle");
        hypha::Latest<Float64> tooDeep{
            deep, hypha::Topic{topic}, hypha::queueSize(samples), hypha::unsupervised
        };
        deep.setRate(hypha::Hz(100.0));
        const auto refused = deep.start(*this->node, NoStep{});
        ASSERT_FALSE(refused.has_value()) << samples;
        EXPECT_NE(refused.error().find("InvalidArgument"), std::string::npos) << refused.error();
    }
}

// On host time a queue of one is ROS's `queue_size` 1: a Latest reads the newest sample, and the
// ones it replaced are superseded, not lost.
TEST(LatestQueue, AQueueOfOneKeepsTheNewestValueAndLosesNothing)
{
    struct Keep
    {
        const hypha::Latest<Float64>* port;
        std::vector<double>*          values;

        hypha::State operator()(const hypha::CycleTime&) const
        {
            if (this->port->usable()) {
                this->values->push_back((*this->port)->data);
            }
            return hypha::ready();
        }
    };

    hypha::Node            node("latest_queue_test");
    const std::string      topic = testTopic("/latest_queue");
    hypha::Cycle           cycle("latest_queue_cycle");
    hypha::Latest<Float64> port{
        cycle, hypha::Topic{topic}, hypha::queueSize(1), hypha::unsupervised
    };
    cycle.setRate(hypha::Hz(1000.0));
    std::vector<double> values;
    const auto          started = cycle.start(node, Keep{&port, &values});
    ASSERT_TRUE(started.has_value()) << started.error();

    // The node does not run yet, so all five are sent before one step.
    auto publisher = node.advertise<Float64>(hypha::Topic{topic});
    for (int value = 1; value <= 5; ++value) {
        ASSERT_TRUE(publisher.publish(Float64{static_cast<double>(value)}));
    }
    ASSERT_TRUE(hypha_test::runUntil(node, [&values] {
        return !values.empty();
    }));
    EXPECT_EQ(values.front(), 5.0);
    const auto state = port.state();
    ASSERT_TRUE(state.has_value());
    EXPECT_EQ(state->loss.sequence + state->loss.overflow, 0U);
}

// A topic name carries one stream for each message type (topic name overloading, #209).
TEST_F(EndpointOptionsFixture, TwoTypesOfOneNameShareTheTopic)
{
    const std::string topic = testTopic("/overload");
    auto              first = this->node->advertise<Float64>(hypha::Topic{topic});
    auto              second = this->node->advertise<std_msgs::String>(hypha::Topic{topic});
    EXPECT_TRUE(first.enabled());
    EXPECT_TRUE(second.enabled());
}

TEST_F(EndpointOptionsFixture, AnArrivalsPortQueuesItsPerStepSamples)
{
    const std::string topic = testTopic("/queued_per_step");
    auto              publisher = this->node->advertise<std_msgs::ColorRGBA>(hypha::Topic{topic});

    struct Count
    {
        hypha::Arrivals<std_msgs::ColorRGBA>* port;
        size_t*                               most;

        hypha::State operator()(const hypha::CycleTime&) const
        {
            if (this->port->samples().size() > *this->most) {
                *this->most = this->port->samples().size();
            }
            return hypha::ready();
        }
    };

    hypha::Cycle                         cycle("queue_cycle");
    hypha::Arrivals<std_msgs::ColorRGBA> port{
        cycle, hypha::Topic{topic}, hypha::perStep(4), hypha::unsupervised
    };
    cycle.setRate(hypha::Hz(100.0));
    size_t     most = 0;
    const auto started = cycle.start(*this->node, Count{&port, &most});
    ASSERT_TRUE(started.has_value()) << started.error();

    for (int index = 0; index < 4; ++index) {
        ASSERT_TRUE(publisher.publish(std_msgs::ColorRGBA{}));
    }
    for (int round = 0; round < 10 && most == 0; ++round) {
        hypha_test::advance(hypha::Duration::fromMillis(10));
        ASSERT_TRUE(this->node->runFor(hypha::Duration::fromMillis(20)).ok());
    }
    EXPECT_EQ(most, 4U);
}

TEST_F(EndpointOptionsFixture, WithoutABoundAVariableSizeMessageIsGrowable)
{
    const std::string   topic = testTopic("/growable_text");
    std::vector<size_t> sizes;
    auto                subscriber =
        this->node->subscribe<std_msgs::String>(hypha::Topic{topic}, TextSizes{&sizes});
    auto publisher = this->node->advertise<std_msgs::String>(hypha::Topic{topic});

    // Far above the first slots. The grown pool is reserved whole, so the size leaves room
    // for every slot of the topic in /dev/shm.
    constexpr size_t LARGE = 1024U * 1024U;
    std_msgs::String message{};
    message.data.assign(LARGE, 'x');
    ASSERT_TRUE(publisher.publish(message)) << publisher.lastPublishStatus().name();
    ASSERT_TRUE(hypha_test::runUntil(*this->node, [&sizes] {
        return !sizes.empty();
    }));
    EXPECT_EQ(sizes.front(), LARGE);
}

TEST_F(EndpointOptionsFixture, TheMaxPayloadDynamicOptionBoundsAMessage)
{
    static_assert(!ros::message_traits::IsFixedSize<std_msgs::UInt8MultiArray>::value);
    const std::string topic = testTopic("/option_bound");
    auto              bounded = this->node->advertise<std_msgs::UInt8MultiArray>(
        hypha::Topic{topic}, hypha::maxPayloadDynamic(4096)
    );
    EXPECT_TRUE(bounded.publish(bytesOfSize(1000)));
    EXPECT_FALSE(bounded.publish(bytesOfSize(5000)));
    EXPECT_EQ(bounded.lastPublishStatus(), hypha::Status::TooLarge);

    // Zero is growable. The bound belongs to one publisher, so a second publisher of the
    // topic may differ in it.
    auto growable = this->node->advertise<std_msgs::UInt8MultiArray>(
        hypha::Topic{topic}, hypha::maxPayloadDynamic(0)
    );
    EXPECT_TRUE(growable.publish(bytesOfSize(100000)));
}

TEST_F(EndpointOptionsFixture, ABoundHasNoEffectOnAFixedSizeMessage)
{
    static_assert(ros::message_traits::IsFixedSize<geometry_msgs::Pose>::value);
    // A Pose is 56 bytes. A smaller bound has no effect.
    auto publisher = this->node->advertise<geometry_msgs::Pose>(
        hypha::Topic{testTopic("/fixed_size")}, hypha::maxPayloadDynamic(7)
    );
    EXPECT_TRUE(publisher.publish(geometry_msgs::Pose{}));
}

}  // namespace

// The sizing of a large message (issue 241): serializedSize gives the bound a payload makes.

namespace {

sensor_msgs::Image cameraHead(const char* encoding)
{
    sensor_msgs::Image head{};
    head.header.frame_id = "camera";
    head.encoding = encoding;
    head.height = 4;
    head.width = 8;
    head.step = 8;
    return head;
}

}  // namespace

TEST(MessageSize, AnImageIsItsFieldsAndItsBytes)
{
    // 4 seq, 8 stamp, 4 + 6 frame_id, 4 height, 4 width, 4 + 5 encoding, 1 is_bigendian,
    // 4 step, 4 length of data: 48 bytes around the pixels.
    const sensor_msgs::Image head = cameraHead("mono8");
    EXPECT_EQ(hypha::serializedSize(head), 48U);
    EXPECT_EQ(hypha::serializedSize(head, 0), 48U);
    // The 5 MP camera of the sizing rule: 2592 x 1944 mono8.
    EXPECT_EQ(hypha::serializedSize(head, 2592U * 1944U), 5'038'896U);
    // The field is replaced, not added to: a head that already holds bytes gives the same size.
    sensor_msgs::Image full = head;
    full.data.assign(32, 0);
    EXPECT_EQ(hypha::serializedSize(full), 48U + 32U);
    EXPECT_EQ(hypha::serializedSize(full, 100), 48U + 100U);
    // The number is the encoding of a message that holds the bytes.
    sensor_msgs::Image real = head;
    real.data.assign(1000, 0);
    EXPECT_EQ(hypha::serializedSize(head, 1000), hypha::codec::encodedLength(real));
}

TEST(MessageSize, ACloudCountsItsFieldsDescriptionsAndPoints)
{
    sensor_msgs::PointCloud2 head{};
    head.header.frame_id = "lidar";
    head.fields.resize(4);
    const size_t             points = 64'000;
    sensor_msgs::PointCloud2 real = head;
    real.data.assign(points * 26, 0);
    EXPECT_EQ(hypha::serializedSize(head, points * 26), hypha::codec::encodedLength(real));
}

TEST(MessageSize, BytesThatAreNotWholeElementsAreRefused)
{
    std_msgs::Float32MultiArray head{};
    EXPECT_THROW(static_cast<void>(hypha::serializedSize(head, 6)), std::invalid_argument);
    EXPECT_NO_THROW(static_cast<void>(hypha::serializedSize(head, 8)));
}

TEST_F(EndpointOptionsFixture, ALargeImageIsBoundedByItsSerializedSize)
{
    const std::string topic = testTopic("/camera_image");
    const size_t      bound = hypha::serializedSize(cameraHead("mono8"), 4096);
    auto              publisher = this->node->advertise<sensor_msgs::Image>(
        hypha::Topic{topic}, hypha::maxPayloadDynamic(bound)
    );
    ASSERT_TRUE(publisher.enabled());

    auto loan = publisher.loan(cameraHead("mono8"), 4096);
    ASSERT_TRUE(loan.has_value()) << loan.error().name();
    std::memset(loan->data().data(), 0x11, loan->data().size());
    EXPECT_TRUE(publisher.publish(std::move(*loan)));

    auto larger = publisher.loan(cameraHead("mono8"), 4097);
    ASSERT_FALSE(larger.has_value());
    EXPECT_EQ(larger.error(), hypha::Status::TooLarge);
}
