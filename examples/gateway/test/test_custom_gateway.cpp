// Verifies the starter custom Bridge example against custom.toml and a live hypha bus:
// no compiled-in message headers are used.

#include <hypha/node.h>
#include <hypha/raw_api.h>
#include <hypha/raw_publisher.h>

#include "demo_bus_bridge.h"

#include <gtest/gtest.h>

#include <cstdint>
#include <memory>
#include <string>
#include <vector>

namespace {

bool pumpUntil(hypha::Node& node, const std::function<bool()>& done)
{
    for (int slice = 0; slice < 500; ++slice) {
        if (done()) {
            return true;
        }
        static_cast<void>(node.runFor(hypha::Duration::fromMillis(2)));
    }
    return done();
}

}  // namespace

TEST(GatewayExample, CustomBridgeTranslatesDatasetOntoTheBus)
{
    hypha::Node node("test_gateway_example");
    auto        manifest = hypha::fieldbus::Manifest::load(GATEWAY_EXAMPLE_CONFIG);
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;

    const hypha::fieldbus::Route& demoRoute = manifest->routes().front();
    ASSERT_EQ(demoRoute.endpoint.kind, "demo_bus");
    ASSERT_EQ(demoRoute.fields.front().address, "ch1:door_id");

    const hypha::RawType doorCommand{
        .dataType = "train_msgs/DoorCommand",
        .md5 = "463afa8e607c5c1ba4db5cef92b85527",
        .definition = "uint16 door_id\nbool release\nuint32 life_sign\n",
    };

    auto received = std::make_shared<std::vector<std::vector<uint8_t>>>();
    auto subscriber = hypha::subscribeRawOfType(
        demoRoute.shmTopic,
        doorCommand,
        [received](const hypha::RawSample& sample) {
            received->emplace_back(sample.bytes.begin(), sample.bytes.end());
        },
        0,
        hypha::defaultQos
    );
    ASSERT_TRUE(subscriber.has_value());

    hypha::gateway::EndpointManager endpoints(*manifest);
    demo_gateway::DemoBusBridge     bridge(endpoints);
    auto                            id = bridge.add(demoRoute);
    ASSERT_TRUE(id.has_value()) << id.error().reason;

    // door_id = 0x0102 (be), release = bit 7 of byte 2, life_sign = 7 (be).
    bridge.inject(1, {0x01, 0x02, 0x80, 0, 0, 0, 0, 7});
    bridge.cycle();

    ASSERT_TRUE(pumpUntil(node, [received] {
        return !received->empty();
    }));
    // ROS 1 DoorCommand: door_id u16 le, release bool, life_sign u32 le.
    const std::vector<uint8_t> expected{0x02, 0x01, 1, 7, 0, 0, 0};
    EXPECT_EQ(received->front(), expected);

    // The second route in custom.toml omits [[routes.fields]] and auto-packs DoorCommand (7 B).
    ASSERT_GE(manifest->routes().size(), 2U);
    const hypha::fieldbus::Route& autoRoute = manifest->routes().at(1);
    EXPECT_TRUE(autoRoute.fields.empty());
    auto autoPeer = hypha::rawPublisher(autoRoute.shmTopic, doorCommand);
    ASSERT_TRUE(autoPeer.has_value());
    auto autoPlan = hypha::fieldbus::Plan::compile(*manifest, autoRoute);
    ASSERT_TRUE(autoPlan.has_value()) << autoPlan.error().reason;
    EXPECT_EQ(autoPlan->datasetSize(), 7U);
}

TEST(GatewayExample, CustomBridgeRefusesUnknownEndpointParameter)
{
    hypha::Node node("test_gateway_example_refusal");
    auto        manifest = hypha::fieldbus::Manifest::load(GATEWAY_EXAMPLE_CONFIG);
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;

    hypha::fieldbus::Route bad = manifest->routes().front();
    bad.endpoint.params["typo"] = int64_t{1};

    hypha::gateway::EndpointManager endpoints(*manifest);
    demo_gateway::DemoBusBridge     bridge(endpoints);
    auto                            added = bridge.add(bad);
    ASSERT_FALSE(added.has_value());
    EXPECT_EQ(added.error().status, hypha::Status::InvalidArgument);
}
