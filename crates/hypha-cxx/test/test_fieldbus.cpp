// The fieldbus facade over the C ABI: a manifest loads, routes compile against live
// streams on the bus, and translate each way. The translation rules are tested in
// crates/hypha_fieldbus.

#include "hypha/fieldbus.h"
#include "hypha/raw_publisher.h"

#include "test_types.h"

#include <gtest/gtest.h>
#include <std_msgs/Header.h>
#include <unistd.h>

#include <array>
#include <cstdint>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <string>
#include <vector>

using hypha_test::testTopic;

namespace {

/// A manifest of one route on @p topic that maps fields of a non-standard custom message
/// and names no .msg directory: only a live stream gives it its schema.
std::string liveManifest(const std::string& topic)
{
    const std::filesystem::path path = std::filesystem::temp_directory_path()
                                     / ("fieldbus_live_" + std::to_string(::getpid()) + ".toml");
    std::ofstream               file(path);
    file << "[cycle]\nrate_hz = 10\n\n[[routes]]\nname = \"live\"\ndirection = \"in\"\n"
         << "shm_topic = \"" << topic << "\"\nmsg_type = \"custom_msgs/LiveHeader\"\n"
         << "endpoint = { kind = \"udp\", ip = \"127.0.0.1\", port = 7000 }\ndataset_size = 8\n"
         << "[[routes.fields]]\nmsg = \"seq\"\noffset = 0\ntype = \"u32\"\n"
         << "[[routes.fields]]\nmsg = \"stamp.secs\"\noffset = 4\ntype = \"u32\"\n";
    return path.string();
}

class Fieldbus : public ::testing::Test
{
  protected:
    hypha::Node node{"test_fieldbus"};
};

}  // namespace

TEST_F(Fieldbus, AnExampleRouteCompilesAgainstALiveStreamAndTranslatesBothWays)
{
    auto manifest =
        hypha::fieldbus::Manifest::load(std::string(HYPHA_GATEWAY_EXAMPLES) + "/udp.toml");
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    ASSERT_EQ(manifest->routes().size(), 2U);
    const hypha::fieldbus::Route& command = manifest->routes().at(1);
    EXPECT_EQ(command.name, "door_command");
    EXPECT_EQ(command.direction, hypha::fieldbus::Direction::Out);
    EXPECT_EQ(command.endpoint.kind, "udp");
    EXPECT_EQ(std::get<int64_t>(command.endpoint.params.at("port")), 5001);
    EXPECT_EQ(command.fields.at(1).bit, 7U);

    const hypha::RawType doorCommand{
        .dataType = "train_msgs/DoorCommand",
        .md5 = "463afa8e607c5c1ba4db5cef92b85527",
        .definition = "uint16 door_id\nbool release\nuint32 life_sign\n",
    };
    auto peer = hypha::rawPublisher(command.shmTopic, doorCommand);
    ASSERT_TRUE(peer.has_value());

    auto plan = hypha::fieldbus::Plan::compile(*manifest, command);
    ASSERT_TRUE(plan.has_value()) << plan.error().reason;
    EXPECT_EQ(plan->rawType().dataType, "train_msgs/DoorCommand");
    EXPECT_EQ(plan->datasetSize(), 8U);
    EXPECT_EQ(
        plan->health(),
        (hypha::fieldbus::Health{.verdict = hypha::InputVerdict::NeverArrived, .stagnant = false})
    );

    // door_id 0x0102, release true, life_sign 7, ROS 1 little-endian.
    const std::array<uint8_t, 7> message{0x02, 0x01, 1, 7, 0, 0, 0};
    std::array<uint8_t, 8>       dataset{};
    ASSERT_EQ(plan->transmit(message, dataset), 8U);
    EXPECT_EQ(dataset, (std::array<uint8_t, 8>{0x01, 0x02, 0x80, 0, 0, 0, 0, 7}));
    ASSERT_TRUE(plan->health().has_value());
    EXPECT_TRUE(plan->health()->usable());
    EXPECT_EQ(plan->health()->verdict, hypha::InputVerdict::Usable);

    std::array<uint8_t, 7> back{};
    ASSERT_EQ(plan->receive(dataset, back), 7U);
    EXPECT_EQ(back, message);
    EXPECT_EQ(
        plan->receive(std::span(dataset).first(7), back).error(), hypha::Status::InvalidFrame
    );
    EXPECT_EQ(plan->receive({}, back).error(), hypha::Status::InvalidFrame);
    EXPECT_EQ(plan->receive(dataset, {}).error(), hypha::Status::TooLarge);
    EXPECT_EQ(plan->transmit(message, {}).error(), hypha::Status::TooLarge);
    EXPECT_EQ(
        plan->transmit(message, std::span(dataset).first(4)).error(), hypha::Status::TooLarge
    );
}

TEST_F(Fieldbus, ARouteCompilesAgainstTheSchemaOfALiveStream)
{
    const std::string topic = testTopic("/fieldbus/live");
    const std::string path = liveManifest(topic);
    auto              manifest = hypha::fieldbus::Manifest::load(path);
    std::filesystem::remove(path);
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    const hypha::fieldbus::Route& route = manifest->routes().front();

    auto missing = hypha::fieldbus::Plan::compile(*manifest, route);
    ASSERT_FALSE(missing.has_value());
    EXPECT_EQ(missing.error().status, hypha::Status::NotAvailable);
    EXPECT_NE(missing.error().reason.find(topic), std::string::npos) << missing.error().reason;

    const hypha::RawType header{
        .dataType = "custom_msgs/LiveHeader",
        .md5 = std_msgs::Header::MD5,
        .definition = ros::message_traits::Definition<std_msgs::Header>::value(),
    };
    auto publisher = hypha::rawPublisher(topic, header);
    ASSERT_TRUE(publisher.has_value());

    auto plan = hypha::fieldbus::Plan::compile(*manifest, route);
    ASSERT_TRUE(plan.has_value()) << plan.error().reason;
    EXPECT_EQ(plan->rawType().md5, std_msgs::Header::MD5);
    ASSERT_EQ(plan->messageLen(), 16U);

    const std::array<uint8_t, 8> dataset{0, 0, 0, 9, 0x65, 0x4E, 0x1D, 0x80};
    std::vector<uint8_t>         message(plan->messageLen());
    ASSERT_EQ(plan->receive(dataset, message), 16U);
    const std::vector<uint8_t> expected{9, 0, 0, 0, 0x80, 0x1D, 0x4E, 0x65, 0, 0, 0, 0, 0, 0, 0, 0};
    EXPECT_EQ(message, expected);
    std::array<uint8_t, 8> back{};
    ASSERT_EQ(plan->transmit(message, back), 8U);
    EXPECT_EQ(back, dataset);
}

TEST_F(Fieldbus, AWrongManifestIsRefusedWithItsReason)
{
    auto missing = hypha::fieldbus::Manifest::load("/nonexistent/gateway.toml");
    ASSERT_FALSE(missing.has_value());
    EXPECT_EQ(missing.error().status, hypha::Status::NotAvailable);
    EXPECT_NE(missing.error().reason.find("/nonexistent/gateway.toml"), std::string::npos);
}
