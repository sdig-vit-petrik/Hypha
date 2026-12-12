// bus_udp_bridge (#637): a 127.0.0.1 loopback of both directions with schemas resolved
// from live bus streams, a truncated datagram refused, and shared local ports.

#include "hypha/raw_publisher.h"
#include "hypha_gateway/udp.h"

#include "support.h"

#include <gtest/gtest.h>

#include <array>
#include <memory>
#include <optional>
#include <string>
#include <vector>

using gateway_test::Collector;
using hypha::gateway::UdpSocket;

namespace {

/// A free local port: bound once, then released for the bridge.
uint16_t freePort()
{
    auto probe = UdpSocket::bind("127.0.0.1", 0);
    return probe.has_value() ? probe->localPort() : 0;
}

std::string routes(
    const std::string& statusTopic,
    uint16_t           statusPort,
    const std::string& commandTopic,
    uint16_t           commandPort
)
{
    return "[[routes]]\nname = \"status\"\ndirection = \"in\"\nshm_topic = \"" + statusTopic
         + "\"\nmsg_type = \"train_msgs/DoorStatus\"\nendpoint = { kind = \"udp\", ip = "
           "\"127.0.0.1\", port = "
         + std::to_string(statusPort)
         + " }\ndataset_size = 12\n"
           "[[routes.fields]]\nmsg = \"door_id\"\noffset = 0\ntype = \"u16\"\n"
           "[[routes.fields]]\nmsg = \"open\"\noffset = 2\nbit = 0\nbits = 1\ntype = \"u8\"\n"
           "[[routes.fields]]\nmsg = \"speed_kmh\"\noffset = 3\ntype = \"u8\"\nscale = 0.5\n"
           "[[routes.fields]]\nmsg = \"life_sign\"\noffset = 4\ntype = \"u32\"\n"
           "[routes.integrity]\nkind = \"fcs32\"\ncrc_offset = 8\ncoverage = \"before_crc\"\n\n"
           "[[routes]]\nname = \"command\"\ndirection = \"out\"\nshm_topic = \""
         + commandTopic
         + "\"\nmsg_type = \"train_msgs/DoorCommand\"\nendpoint = { kind = \"udp\", ip = "
           "\"127.0.0.1\", port = "
         + std::to_string(commandPort) + " }\n" + gateway_test::DOOR_COMMAND_FIELDS;
}

class Udp : public ::testing::Test
{
  protected:
    hypha::Node node{"test_gateway_udp"};
};

}  // namespace

TEST_F(Udp, BothDirectionsCrossTheLoopbackAndATruncatedDatagramIsRefused)
{
    auto receiver = UdpSocket::bind("127.0.0.1", 0);
    ASSERT_TRUE(receiver.has_value()) << receiver.error().reason;
    const uint16_t    statusPort = freePort();
    const std::string statusTopic = gateway_test::topic("/status");
    const std::string commandTopic = gateway_test::topic("/command");
    auto              manifest = gateway_test::manifest(
        routes(statusTopic, statusPort, commandTopic, receiver->localPort())
    );
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    const hypha::fieldbus::Route& status = manifest->routes().at(0);
    const hypha::fieldbus::Route& command = manifest->routes().at(1);

    Collector collector;
    auto      subscriber = hypha::subscribeRawOfType(
        statusTopic, gateway_test::doorStatusType(), collector, 0, hypha::defaultQos
    );
    ASSERT_TRUE(subscriber.has_value());
    auto publisher = hypha::rawPublisher(commandTopic, gateway_test::doorCommandType());
    ASSERT_TRUE(publisher.has_value());

    hypha::gateway::EndpointManager endpoints(*manifest);
    hypha::gateway::UdpBridge       bridge(
        endpoints, std::make_shared<hypha::gateway::BoundPortRegistry>()
    );
    auto statusId = bridge.add(status);
    ASSERT_TRUE(statusId.has_value()) << statusId.error().reason;
    auto commandId = bridge.add(command);
    ASSERT_TRUE(commandId.has_value()) << commandId.error().reason;

    // Fieldbus to bus: a datagram that the route's own plan sealed with its CRC.
    auto statusPlan = hypha::fieldbus::Plan::compile(*manifest, status);
    ASSERT_TRUE(statusPlan.has_value());
    const std::vector<uint8_t> message = gateway_test::doorStatus(3, true, 10.5F, 7);
    std::array<uint8_t, 12>    datagram{};
    ASSERT_EQ(statusPlan->transmit(message, datagram), 12U);
    auto sender = UdpSocket::sender();
    ASSERT_TRUE(sender.has_value());
    ASSERT_TRUE(sender->sendTo("127.0.0.1", statusPort, datagram).has_value());
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        bridge.cycle();
        return !collector.seen->empty();
    }));
    EXPECT_EQ(collector.seen->front(), message);

    ASSERT_TRUE(sender->sendTo("127.0.0.1", statusPort, std::span(datagram).first(11)).has_value());
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        bridge.cycle();
        return endpoints.counters(*statusId).refused == 1U;
    }));
    EXPECT_EQ(collector.seen->size(), 1U);

    // An empty (0-byte) datagram is refused and does not block a valid datagram behind it.
    ASSERT_TRUE(sender->sendTo("127.0.0.1", statusPort, std::span<const uint8_t>{}).has_value());
    ASSERT_TRUE(sender->sendTo("127.0.0.1", statusPort, datagram).has_value());
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        bridge.cycle();
        return collector.seen->size() == 2U;
    }));
    EXPECT_EQ(endpoints.counters(*statusId).refused, 2U);

    // Bus to fieldbus.
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        return publisher->subscriberCount() == 1U;
    }));
    ASSERT_EQ(publisher->publish(gateway_test::doorCommand(0x0102, true, 7)), hypha::Status::Ok);
    std::array<uint8_t, 64> received{};
    size_t                  length = 0;
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        bridge.cycle();
        auto got = receiver->receive(received);
        if (got.has_value() && got->has_value()) {
            length = **got;
            return true;
        }
        return false;
    }));
    ASSERT_EQ(length, 8U);
    EXPECT_EQ(
        std::vector<uint8_t>(received.begin(), received.begin() + 8),
        (std::vector<uint8_t>{0x01, 0x02, 0x80, 0, 0, 0, 0, 7})
    );
    EXPECT_GE(endpoints.counters(*commandId).forwarded, 1U);
    const hypha::HealthCheck health = bridge.health();
    EXPECT_EQ(health.name, "bridge/udp");
    EXPECT_EQ(health.level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Ok));

    EXPECT_TRUE(bridge.remove(*statusId));
    EXPECT_TRUE(bridge.remove(*commandId));
    EXPECT_EQ(endpoints.size(), 0U);
}

TEST_F(Udp, RoutesOfOnePortAreToldApartByTheirLength)
{
    const uint16_t port = freePort();
    const auto     route = [port](const std::string& name, size_t size) {
        return "[[routes]]\nname = \"" + name + "\"\ndirection = \"in\"\nshm_topic = \""
             + gateway_test::topic("/" + name)
             + "\"\nmsg_type = \"train_msgs/DoorStatus\"\nendpoint = { kind = \"udp\", ip = "
               "\"127.0.0.1\", port = "
             + std::to_string(port) + " }\ndataset_size = " + std::to_string(size)
             + "\n[[routes.fields]]\nmsg = \"door_id\"\noffset = 0\ntype = \"u16\"\n\n";
    };
    auto manifest = gateway_test::manifest(route("short", 4) + route("twin", 4) + route("long", 8));
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    std::vector<hypha::RawSubscriber> peers;
    for (const hypha::fieldbus::Route& item : manifest->routes()) {
        Collector unused;
        auto      sub = hypha::subscribeRawOfType(
            item.shmTopic, gateway_test::doorStatusType(), unused, 0, hypha::defaultQos
        );
        ASSERT_TRUE(sub.has_value());
        peers.push_back(std::move(*sub));
    }
    hypha::gateway::EndpointManager endpoints(*manifest);
    hypha::gateway::UdpBridge       bridge(
        endpoints, std::make_shared<hypha::gateway::BoundPortRegistry>()
    );
    auto shortId = bridge.add(manifest->routes().at(0));
    ASSERT_TRUE(shortId.has_value()) << shortId.error().reason;

    // A second route of the same length could not be told from the first.
    auto twin = bridge.add(manifest->routes().at(1));
    ASSERT_FALSE(twin.has_value());
    EXPECT_EQ(twin.error().status, hypha::Status::InvalidArgument);
    EXPECT_NE(twin.error().reason.find("fits both"), std::string::npos) << twin.error().reason;
    EXPECT_EQ(endpoints.size(), 1U);

    auto longId = bridge.add(manifest->routes().at(2));
    ASSERT_TRUE(longId.has_value()) << longId.error().reason;

    // A datagram reaches the one route of its length and is no refusal of the other.
    auto sender = UdpSocket::sender();
    ASSERT_TRUE(sender.has_value());
    const std::array<uint8_t, 8> datagram{};
    ASSERT_TRUE(sender->sendTo("127.0.0.1", port, std::span(datagram).first(4)).has_value());
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        bridge.cycle();
        return endpoints.counters(*shortId).forwarded == 1U;
    }));
    EXPECT_EQ(endpoints.counters(*longId).refused, 0U);
    EXPECT_EQ(endpoints.counters(*longId).forwarded, 0U);

    // A length that no route takes is a refusal of each.
    ASSERT_TRUE(sender->sendTo("127.0.0.1", port, std::span(datagram).first(5)).has_value());
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        bridge.cycle();
        return endpoints.counters(*longId).refused == 1U;
    }));
    EXPECT_EQ(endpoints.counters(*shortId).refused, 1U);
}

TEST(BoundPortRegistry, RoutesOnOnePortShareASocketThatCloses)
{
    hypha::gateway::BoundPortRegistry registry;
    auto                              first = registry.acquire("127.0.0.1", 0);
    ASSERT_TRUE(first.has_value()) << first.error().reason;
    auto second = registry.acquire("127.0.0.1", 0);
    ASSERT_TRUE(second.has_value());
    EXPECT_EQ(first->get(), second->get());
    EXPECT_EQ(registry.bound(), 1U);
    first->reset();
    EXPECT_EQ(registry.bound(), 1U);
    second->reset();
    EXPECT_EQ(registry.bound(), 0U);
    EXPECT_FALSE(registry.acquire("not an address", 1).has_value());
}

TEST_F(Udp, RefusesIpv6AndUnknownUdpEndpointParameters)
{
    const std::string base = "[[routes]]\nname = \"cmd\"\ndirection = \"out\"\nshm_topic = \""
                           + gateway_test::topic("/cmd")
                           + "\"\nmsg_type = \"train_msgs/DoorCommand\"\n"
                             "endpoint = { kind = \"udp\", ip = \"127.0.0.1\", port = 5001 }\n"
                           + gateway_test::DOOR_COMMAND_FIELDS;
    for (const auto& [find, replace] : std::vector<std::pair<std::string, std::string>>{
             {"127.0.0.1", "::1"},
             {"port = 5001", "port = 5001, extra = true"},
         }) {
        std::string text = base;
        text.replace(text.find(find), find.size(), replace);
        auto manifest = gateway_test::manifest(text);
        ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
        hypha::gateway::EndpointManager endpoints(*manifest);
        hypha::gateway::UdpBridge       bridge(
            endpoints, std::make_shared<hypha::gateway::BoundPortRegistry>()
        );
        auto added = bridge.add(manifest->routes().front());
        EXPECT_FALSE(added.has_value()) << replace;
        EXPECT_EQ(added.error().status, hypha::Status::InvalidArgument) << replace;
    }
}
