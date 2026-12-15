#include "hypha/testing/bus.h"
// The standard services of ROS 1 that the SDK ships beside the messages of their package
// (nav_msgs/GetMap, sensor_msgs/SetCameraInfo, ...): each under its ROS name and with the
// MD5 of ROS (the values of ROS 1's genmsg, also pinned in hypha_msgdef's golden_srv_md5.txt).
// A half of a service is a plain message: a request and a reply travel on topics. The
// application's own service added to the package sensor_msgs works beside the SDK's messages.

#include "test_types.h"

#include <diagnostic_msgs/AddDiagnostics.h>
#include <diagnostic_msgs/SelfTest.h>
#include <gtest/gtest.h>
#include <nav_msgs/GetMap.h>
#include <nav_msgs/GetPlan.h>
#include <nav_msgs/LoadMap.h>
#include <nav_msgs/SetMap.h>
#include <sensor_msgs/FocusState.h>
#include <sensor_msgs/SetCameraInfo.h>
#include <sensor_msgs/SetRegion.h>
#include <std_srvs/SetBool.h>
#include <std_srvs/Trigger.h>
#include <tf2_msgs/FrameGraph.h>

#include <chrono>
#include <cstdint>
#include <functional>
#include <optional>
#include <string>
#include <string_view>

namespace {

using hypha_test::testTopic;

struct Expected
{
    std::string_view typeName;
    std::string_view actualTypeName;
    std::string_view md5;
    std::string_view actualMd5;
};

TEST(StandardServices, EachShippedServiceHasTheTypeNameAndTheMd5OfRos)
{
    const Expected services[] = {
        {"diagnostic_msgs/AddDiagnostics",
         diagnostic_msgs::AddDiagnostics::TYPE_NAME,
         "e6ac9bbde83d0d3186523c3687aecaee",
         diagnostic_msgs::AddDiagnostics::MD5},
        {"diagnostic_msgs/SelfTest",
         diagnostic_msgs::SelfTest::TYPE_NAME,
         "ac21b1bab7ab17546986536c22eb34e9",
         diagnostic_msgs::SelfTest::MD5},
        {"nav_msgs/GetMap",
         nav_msgs::GetMap::TYPE_NAME,
         "6cdd0a18e0aff5b0a3ca2326a89b54ff",
         nav_msgs::GetMap::MD5},
        {"nav_msgs/GetPlan",
         nav_msgs::GetPlan::TYPE_NAME,
         "421c8ea4d21c6c9db7054b4bbdf1e024",
         nav_msgs::GetPlan::MD5},
        {"nav_msgs/LoadMap",
         nav_msgs::LoadMap::TYPE_NAME,
         "22e647fdfbe3b23c8c9f419908afaebd",
         nav_msgs::LoadMap::MD5},
        {"nav_msgs/SetMap",
         nav_msgs::SetMap::TYPE_NAME,
         "c36922319011e63ed7784112ad4fdd32",
         nav_msgs::SetMap::MD5},
        {"sensor_msgs/SetCameraInfo",
         sensor_msgs::SetCameraInfo::TYPE_NAME,
         "bef1df590ed75ed1f393692395e15482",
         sensor_msgs::SetCameraInfo::MD5},
        {"tf2_msgs/FrameGraph",
         tf2_msgs::FrameGraph::TYPE_NAME,
         "437ea58e9463815a0d511c7326b686b0",
         tf2_msgs::FrameGraph::MD5},
    };
    for (const Expected& service : services) {
        EXPECT_EQ(service.actualTypeName, service.typeName);
        EXPECT_EQ(service.actualMd5, service.md5) << service.typeName;
    }
}

TEST(StandardServices, TheConstantsOfLoadMapAreThoseOfRos)
{
    EXPECT_EQ(nav_msgs::LoadMapResponse::RESULT_SUCCESS, 0);
    EXPECT_EQ(nav_msgs::LoadMapResponse::RESULT_MAP_DOES_NOT_EXIST, 1);
    EXPECT_EQ(nav_msgs::LoadMapResponse::RESULT_INVALID_MAP_DATA, 2);
    EXPECT_EQ(nav_msgs::LoadMapResponse::RESULT_INVALID_MAP_METADATA, 3);
    EXPECT_EQ(nav_msgs::LoadMapResponse::RESULT_UNDEFINED_FAILURE, 255);
}

TEST(StandardServices, EachHalfIsAMessageWithTheMd5OfRos)
{
    // ROS 1 hashes a half as a message of its own text: `bool data` is std_msgs/Bool's.
    const Expected halves[] = {
        {"std_srvs/SetBoolRequest",
         std_srvs::SetBool::Request::TYPE_NAME,
         "8b94c1b53db61fb6aed406028ad6332a",
         std_srvs::SetBool::Request::MD5},
        {"std_srvs/SetBoolResponse",
         std_srvs::SetBool::Response::TYPE_NAME,
         "937c9679a518e3a18d831e57125ea522",
         std_srvs::SetBool::Response::MD5},
        {"std_srvs/TriggerRequest",
         std_srvs::Trigger::Request::TYPE_NAME,
         "d41d8cd98f00b204e9800998ecf8427e",
         std_srvs::Trigger::Request::MD5},
    };
    for (const Expected& half : halves) {
        EXPECT_EQ(half.actualTypeName, half.typeName);
        EXPECT_EQ(half.actualMd5, half.md5) << half.typeName;
    }
}

class StandardServiceFixture : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        static_cast<void>(hypha::disableSimTime());
        this->node.emplace("standard_service_test");
    }

    /// @brief Publish @p message on @p topic and return what a subscriber of the same
    ///        process received, or nothing within the wait.
    template <typename M>
    std::optional<M> roundTrip(const std::string& topic, const M& message)
    {
        std::optional<M> received;
        auto             subscriber = this->node->template subscribe<M>(
            hypha::Topic{topic},
            [&received](const typename hypha::testing::Subscriber<M>::ConstPtr& sample) {
                received = *sample;
            }
        );
        auto publisher = this->node->template advertise<M>(hypha::Topic{topic});
        static_cast<void>(hypha_test::runUntil(*this->node, [&] {
            return received.has_value() || !publisher.publish(message);
        }));
        return received;
    }

    std::optional<hypha::testing::Bus> node;
};

TEST_F(StandardServiceFixture, AGetMapReplyTravelsOnATopicAsAMessage)
{
    nav_msgs::GetMap::Response reply;
    reply.map.header.frame_id = "map";
    reply.map.info.resolution = 0.05F;
    reply.map.info.width = 16;
    reply.map.info.height = 8;
    reply.map.data.resize(16U * 8U);
    for (std::size_t cell = 0; cell < reply.map.data.size(); ++cell) {
        reply.map.data[cell] = static_cast<int8_t>(cell % 3U == 0U ? 100 : 0);
    }
    const auto received = this->roundTrip(testTopic("/static_map/reply"), reply);
    ASSERT_TRUE(received.has_value());
    EXPECT_EQ(*received, reply);
}

TEST_F(StandardServiceFixture, AServiceAddedToSensorMsgsWorksBesideTheMessagesOfTheSdk)
{
    // sensor_msgs/SetRegion and sensor_msgs/FocusState are the application's own
    // (test/srv/sensor_msgs, test/msg/sensor_msgs); RegionOfInterest is the SDK's.
    static_assert(std::string_view(sensor_msgs::SetRegion::TYPE_NAME) == "sensor_msgs/SetRegion");
    static_assert(std::string_view(sensor_msgs::FocusState::TYPE_NAME) == "sensor_msgs/FocusState");
    EXPECT_NE(std::string_view(sensor_msgs::SetRegion::MD5), sensor_msgs::SetCameraInfo::MD5);

    sensor_msgs::SetRegion::Request request;
    request.roi.width = 64;
    const auto received = this->roundTrip(testTopic("/set_region/request"), request);
    ASSERT_TRUE(received.has_value());
    EXPECT_EQ(received->roi.width, 64U);

    sensor_msgs::FocusState focus;
    focus.focus = request.roi;
    focus.sharpness = 0.5F;
    EXPECT_EQ(focus.focus.width, 64U);
}

}  // namespace
