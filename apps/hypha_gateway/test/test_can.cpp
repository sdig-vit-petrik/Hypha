// bus_can_bridge (#642, #643) over a mock ICanOdDriver: Object Dictionary entries to and
// from .msg fields, and a bus fault that drops the cached outputs until a new message.

#include "hypha/raw_publisher.h"
#include "hypha_gateway/can.h"

#include "support.h"

#include <gtest/gtest.h>

#include <algorithm>
#include <map>
#include <memory>
#include <set>
#include <string>
#include <tuple>
#include <vector>

using gateway_test::Collector;
using hypha::gateway::canopen::BusState;

namespace {

using Entry = std::tuple<uint8_t, uint16_t, uint8_t>;

/// An Object Dictionary in memory. The test sets entries and the bus state.
struct MockOd
{
    std::map<Entry, std::vector<uint8_t>> entries;
    std::set<uint8_t>                     open;
    BusState                              state{BusState::Operational};
    int                                   writes{0};
};

class MockDriver final : public hypha::gateway::canopen::ICanOdDriver
{
  public:
    explicit MockDriver(std::shared_ptr<MockOd> shared) : od(std::move(shared))
    {
    }

    std::expected<void, std::string> open(uint8_t nodeId) override
    {
        this->od->open.insert(nodeId);
        return {};
    }

    void close(uint8_t nodeId) override
    {
        this->od->open.erase(nodeId);
    }

    std::expected<void, std::string>
    read(uint8_t nodeId, uint16_t index, uint8_t subindex, std::span<uint8_t> value) override
    {
        const auto found = this->od->entries.find({nodeId, index, subindex});
        if (found == this->od->entries.end() || found->second.size() != value.size()) {
            return std::unexpected(std::string("no entry"));
        }
        std::ranges::copy(found->second, value.begin());
        return {};
    }

    std::expected<void, std::string>
    write(uint8_t nodeId, uint16_t index, uint8_t subindex, std::span<const uint8_t> value) override
    {
        this->od->entries[{nodeId, index, subindex}].assign(value.begin(), value.end());
        this->od->writes += 1;
        return {};
    }

    BusState state() override
    {
        return this->od->state;
    }

  private:
    std::shared_ptr<MockOd> od;
};

std::string routes(const std::string& statusTopic, const std::string& commandTopic)
{
    return "[[routes]]\nname = \"status\"\ndirection = \"in\"\nshm_topic = \"" + statusTopic
         + "\"\nmsg_type = \"train_msgs/DoorStatus\"\nendpoint = { kind = \"canopen\", node_id = 5 "
           "}\nendianness = \"le\"\n"
           "[[routes.fields]]\nmsg = \"door_id\"\naddress = \"0x2000:01\"\ntype = \"u16\"\n"
           "[[routes.fields]]\nmsg = \"open\"\naddress = \"0x2000:02\"\ntype = \"bool\"\n"
           "[[routes.fields]]\nmsg = \"speed_kmh\"\naddress = \"0x6044:00\"\ntype = \"i16\"\nscale "
           "= 0.1\n\n"
           "[[routes]]\nname = \"command\"\ndirection = \"out\"\nshm_topic = \""
         + commandTopic
         + "\"\nmsg_type = \"train_msgs/DoorCommand\"\nendpoint = { kind = \"canopen\", node_id = "
           "5 }\nendianness = \"le\"\n"
           "[[routes.fields]]\nmsg = \"door_id\"\naddress = \"0x2100:01\"\ntype = \"u16\"\n"
           "[[routes.fields]]\nmsg = \"release\"\naddress = \"0x2100:02\"\ntype = \"bool\"\n";
}

class Can : public ::testing::Test
{
  protected:
    hypha::Node             node{"test_gateway_can"};
    std::shared_ptr<MockOd> od = std::make_shared<MockOd>();
};

}  // namespace

TEST_F(Can, EntriesMapToFieldsBothWaysAndAFaultDropsTheCachedOutput)
{
    const std::string statusTopic = gateway_test::topic("/status");
    const std::string commandTopic = gateway_test::topic("/command");
    auto              manifest = gateway_test::manifest(routes(statusTopic, commandTopic));
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    const hypha::fieldbus::Route& status = manifest->routes().at(0);
    const hypha::fieldbus::Route& command = manifest->routes().at(1);
    EXPECT_EQ(status.datasetSize, 5U);

    Collector collector;
    auto      subscriber = hypha::subscribeRawOfType(
        statusTopic, gateway_test::doorStatusType(), collector, 0, hypha::defaultQos
    );
    ASSERT_TRUE(subscriber.has_value());
    auto publisher = hypha::rawPublisher(commandTopic, gateway_test::doorCommandType());
    ASSERT_TRUE(publisher.has_value());

    hypha::gateway::EndpointManager endpoints(*manifest);
    hypha::gateway::CanBridge       bridge(endpoints, std::make_unique<MockDriver>(this->od));
    auto                            statusId = bridge.add(status);
    ASSERT_TRUE(statusId.has_value()) << statusId.error().reason;
    auto commandId = bridge.add(command);
    ASSERT_TRUE(commandId.has_value()) << commandId.error().reason;
    EXPECT_EQ(this->od->open, (std::set<uint8_t>{5}));

    // OD to bus: door 3, open, -12.5 km/h as i16 -125, little-endian.
    bridge.cycle();
    EXPECT_EQ(endpoints.counters(*statusId).refused, 1U);  // The entries do not exist yet.
    EXPECT_EQ(bridge.health().level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Warn));
    this->od->entries[{5, 0x2000, 1}] = {3, 0};
    this->od->entries[{5, 0x2000, 2}] = {1};
    this->od->entries[{5, 0x6044, 0}] = {0x83, 0xFF};
    bridge.cycle();
    EXPECT_EQ(bridge.health().level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Ok));
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        return !collector.seen->empty();
    }));
    EXPECT_EQ(collector.seen->front(), gateway_test::doorStatus(3, true, -12.5F, 0));

    // Bus to OD.
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        return publisher->subscriberCount() == 1U;
    }));
    ASSERT_EQ(publisher->publish(gateway_test::doorCommand(0x0102, true, 0)), hypha::Status::Ok);
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        bridge.cycle();
        return this->od->writes >= 2;
    }));
    EXPECT_EQ(this->od->entries.at({5, 0x2100, 1}), (std::vector<uint8_t>{0x02, 0x01}));
    EXPECT_EQ(this->od->entries.at({5, 0x2100, 2}), (std::vector<uint8_t>{1}));

    // A fault: nothing is read or written, and the cached command is dropped.
    this->od->state = BusState::Fault;
    const int    writes = this->od->writes;
    const size_t published = collector.seen->size();
    bridge.cycle();
    EXPECT_EQ(bridge.health().level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Error));
    EXPECT_EQ(this->od->writes, writes);
    this->od->state = BusState::Operational;
    bridge.cycle();
    EXPECT_EQ(bridge.health().level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Ok));
    EXPECT_EQ(this->od->writes, writes);
    EXPECT_EQ(endpoints.output(*commandId).error(), hypha::fieldbus::Health::Waiting);
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        return collector.seen->size() > published;
    }));

    // Recovery: the next message is written again.
    ASSERT_EQ(publisher->publish(gateway_test::doorCommand(0x0102, false, 0)), hypha::Status::Ok);
    ASSERT_TRUE(gateway_test::pumpUntil(this->node, [&] {
        bridge.cycle();
        return this->od->writes > writes;
    }));
    EXPECT_EQ(this->od->entries.at({5, 0x2100, 2}), (std::vector<uint8_t>{0}));

    EXPECT_TRUE(bridge.remove(*statusId));
    EXPECT_EQ(this->od->open.size(), 1U);
    EXPECT_TRUE(bridge.remove(*commandId));
    EXPECT_TRUE(this->od->open.empty());
}

TEST_F(Can, DestroyingTheBridgeClosesRemainingNodes)
{
    const std::string statusTopic = gateway_test::topic("/status");
    const std::string commandTopic = gateway_test::topic("/command");
    auto              manifest = gateway_test::manifest(routes(statusTopic, commandTopic));
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    Collector collector;
    auto      subscriber = hypha::subscribeRawOfType(
        statusTopic, gateway_test::doorStatusType(), collector, 0, hypha::defaultQos
    );
    ASSERT_TRUE(subscriber.has_value());
    hypha::gateway::EndpointManager endpoints(*manifest);
    {
        hypha::gateway::CanBridge bridge(endpoints, std::make_unique<MockDriver>(this->od));
        auto                      id = bridge.add(manifest->routes().front());
        ASSERT_TRUE(id.has_value()) << id.error().reason;
        EXPECT_EQ(this->od->open, (std::set<uint8_t>{5}));
    }
    EXPECT_TRUE(this->od->open.empty());
}

TEST_F(Can, RefusesInvalidCanOpenEndpointAndFieldAddresses)
{
    const std::string base = routes(gateway_test::topic("/s"), gateway_test::topic("/c"));
    const std::vector<std::pair<std::string, std::string>> badCases = {
        {"node_id = 5", "node_id = 128"},
        {"node_id = 5", "node_id = 5, extra = 1"},
        {"endianness = \"le\"", "endianness = \"be\""},
        {"address = \"0x2000:02\"", "address = \"8192:2\""},
        {"address = \"0x2000:02\"", "address = \"0x2000:01\""},
    };
    for (const auto& [find, replace] : badCases) {
        std::string text = base;
        text.replace(text.find(find), find.size(), replace);
        auto manifest = gateway_test::manifest(text);
        ASSERT_TRUE(manifest.has_value()) << replace << ": " << manifest.error().reason;
        hypha::gateway::EndpointManager endpoints(*manifest);
        hypha::gateway::CanBridge       bridge(endpoints, std::make_unique<MockDriver>(this->od));
        auto                            added = bridge.add(manifest->routes().front());
        EXPECT_FALSE(added.has_value()) << replace;
        EXPECT_EQ(added.error().status, hypha::Status::InvalidArgument) << replace;
    }

    // A bit field: an Object Dictionary entry is a whole value.
    auto manifest = gateway_test::manifest(
        "[[routes]]\nname = \"bits\"\ndirection = \"in\"\nshm_topic = \""
        + gateway_test::topic("/b")
        + "\"\nmsg_type = \"train_msgs/DoorStatus\"\n"
          "endpoint = { kind = \"canopen\", node_id = 5 }\nendianness = \"le\"\ndataset_size = 1\n"
          "[[routes.fields]]\nmsg = \"open\"\naddress = \"0x2000:02\"\ntype = \"u8\"\n"
          "offset = 0\nbit = 0\nbits = 1\n"
    );
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    hypha::gateway::EndpointManager endpoints(*manifest);
    hypha::gateway::CanBridge       bridge(endpoints, std::make_unique<MockDriver>(this->od));
    auto                            added = bridge.add(manifest->routes().front());
    ASSERT_FALSE(added.has_value());
    EXPECT_EQ(added.error().status, hypha::Status::InvalidArgument);
    EXPECT_NE(added.error().reason.find("takes no `bits`"), std::string::npos);
}
