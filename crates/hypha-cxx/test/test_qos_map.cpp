// The policies of a map and a compressed frame (issue 451): two ports of one topic name none
// and agree.

#include "hypha/hypha.h"

#include "test_types.h"

#include <gtest/gtest.h>
#include <nav_msgs/OccupancyGrid.h>
#include <sensor_msgs/CompressedImage.h>

#include <optional>
#include <string>

using hypha_test::refusalOf;
using hypha_test::testTopic;

namespace {

class MapQosFixture : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(1000000000)));
        this->node.emplace("map_qos_test");
    }

    void TearDown() override
    {
        this->node.reset();
        static_cast<void>(hypha::disableSimTime());
    }

    std::optional<hypha::Node> node;
};

static_assert(hypha::QosOf<nav_msgs::OccupancyGrid>::value.name == hypha::mapQos.name);
static_assert(hypha::QosOf<hypha::View<nav_msgs::OccupancyGrid>>::value.name == hypha::mapQos.name);
static_assert(hypha::QosOf<sensor_msgs::CompressedImage>::value.name == hypha::imageQos.name);

TEST_F(MapQosFixture, TheEndsOfAMapTopicNameNoPolicyAndAgreeOnMapQos)
{
    const std::string topic = testTopic("/map_agree");
    auto              publisher = this->node->advertise<nav_msgs::OccupancyGrid>(
        hypha::Topic{topic}, hypha::maxPayloadDynamic(1 << 20)
    );
    ASSERT_TRUE(publisher.enabled());
    // A planner and a viewer: neither declares a policy, and neither is refused.
    EXPECT_NO_THROW(
        static_cast<void>(this->node->subscribe<nav_msgs::OccupancyGrid>(hypha::Topic{topic}))
    );
    EXPECT_NO_THROW(
        static_cast<void>(this->node->subscribe<nav_msgs::OccupancyGrid>(hypha::Topic{topic}))
    );
    // A port that declares the default for the topic is refused.
    const std::string refusal = refusalOf([&topic, this] {
        static_cast<void>(this->node->subscribe<nav_msgs::OccupancyGrid>(
            hypha::Topic{topic}, {}, hypha::defaultQos
        ));
    });
    EXPECT_NE(refusal.find("QosMismatch"), std::string::npos) << refusal;
}

}  // namespace
