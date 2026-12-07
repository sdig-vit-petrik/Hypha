// bus_trdp_bridge (#638, #640) over a mock ITrdpDriver: the dataset size, both
// directions, and the refusal of oversized, truncated, repeated and silent telegrams.

#include "hypha/raw_publisher.h"
#include "hypha_gateway/trdp.h"

#include "support.h"

#include <gtest/gtest.h>

#include <algorithm>
#include <array>
#include <map>
#include <memory>
#include <string>
#include <vector>

using gateway_test::Collector;
using hypha::gateway::trdp::PdState;

namespace {

/// A PD stack in memory. The test sets what each sink holds and reads what each source sends.
struct MockTrdp
{
    struct Sink
    {
        PdState              state{PdState::NoData};
        std::vector<uint8_t> telegram;
        uint32_t             sequence{0};
    };

    std::map<uint32_t, size_t>               datasets;  ///< Each open port's dataset bytes.
    std::map<uint32_t, Sink>                 sinks;
    std::map<uint32_t, std::vector<uint8_t>> sending;
    int                                      processed{0};
};

class MockDriver final : public hypha::gateway::trdp::ITrdpDriver
{
  public:
    explicit MockDriver(std::shared_ptr<MockTrdp> shared) : state(std::move(shared))
    {
    }

    std::expected<void, std::string> openSink(const hypha::gateway::trdp::PdPort& port) override
    {
        this->state->datasets[port.comId] = port.datasetSize;
        this->state->sinks[port.comId] = {};
        return {};
    }

    std::expected<void, std::string> openSource(const hypha::gateway::trdp::PdPort& port) override
    {
        this->state->datasets[port.comId] = port.datasetSize;
        return {};
    }

    void close(uint32_t comId) override
    {
        this->state->datasets.erase(comId);
        this->state->sinks.erase(comId);
        this->state->sending.erase(comId);
    }

    hypha::gateway::trdp::PdReceive get(uint32_t comId, std::span<uint8_t> buffer) override
    {
        const MockTrdp::Sink& sink = this->state->sinks.at(comId);
        std::copy_n(
            sink.telegram.begin(), std::min(sink.telegram.size(), buffer.size()), buffer.begin()
        );
        return {sink.state, sink.telegram.size(), sink.sequence};
    }

    std::expected<void, std::string> put(uint32_t comId, std::span<const uint8_t> dataset) override
    {
        this->state->sending[comId].assign(dataset.begin(), dataset.end());
        return {};
    }

    void stop(uint32_t comId) override
    {
        this->state->sending.erase(comId);
    }

    void process() override
    {
        this->state->processed += 1;
    }

  private:
    std::shared_ptr<MockTrdp> state;
};

std::string statusRoute(const std::string& topic)
{
    return "[[routes]]\nname = \"status\"\ndirection = \"in\"\nshm_topic = \"" + topic
         + "\"\nmsg_type = \"train_msgs/DoorStatus\"\n"
           "endpoint = { kind = \"trdp\", com_id = 1001, ip = \"239.1.1.1\", period_ms = 100 }\n"
           "dataset_size = 16\n"
           "[[routes.fields]]\nmsg = \"door_id\"\noffset = 0\ntype = \"u16\"\n"
           "[[routes.fields]]\nmsg = \"open\"\noffset = 2\nbit = 0\nbits = 1\ntype = \"bool\"\n"
           "[[routes.fields]]\nmsg = \"speed_kmh\"\noffset = 3\ntype = \"u8\"\nscale = 0.5\n"
           "[[routes.fields]]\nmsg = \"life_sign\"\noffset = 4\ntype = \"u32\"\n"
           "[routes.integrity]\nkind = \"fcs32\"\ncrc_offset = 12\ncoverage = \"before_crc\"\n\n";
}

std::string commandRoute(const std::string& topic)
{
    return "[[routes]]\nname = \"command\"\ndirection = \"out\"\nshm_topic = \"" + topic
         + "\"\nmsg_type = \"train_msgs/DoorCommand\"\n"
           "endpoint = { kind = \"trdp\", com_id = 1002, ip = \"239.1.1.2\", period_ms = 100 }\n"
         + gateway_test::DOOR_COMMAND_FIELDS;
}

class Trdp : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(1'000'000'000)));
        this->node.emplace("test_gateway_trdp");
    }

    void TearDown() override
    {
        this->node.reset();
        static_cast<void>(hypha::disableSimTime());
    }

    std::optional<hypha::Node> node;
    std::shared_ptr<MockTrdp>  mock = std::make_shared<MockTrdp>();
};

}  // namespace

TEST_F(Trdp, ATelegramReachesTheBusOnceAndABadOneNever)
{
    const std::string topic = gateway_test::topic("/status");
    auto              manifest = gateway_test::manifest(statusRoute(topic));
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    const hypha::fieldbus::Route& route = manifest->routes().front();
    Collector                     collector;
    auto                          subscriber = hypha::subscribeRawOfType(
        topic, gateway_test::doorStatusType(), collector, 0, hypha::defaultQos
    );
    ASSERT_TRUE(subscriber.has_value());

    hypha::gateway::EndpointManager endpoints(*manifest);
    hypha::gateway::TrdpBridge      bridge(endpoints, std::make_unique<MockDriver>(this->mock));
    auto                            id = bridge.add(route);
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    ASSERT_EQ(this->mock->datasets.at(1001), 16U);

    auto plan = hypha::fieldbus::Plan::compile(*manifest, route);
    ASSERT_TRUE(plan.has_value());
    const std::vector<uint8_t> message = gateway_test::doorStatus(3, true, 10.5F, 7);
    std::vector<uint8_t>       telegram(16);
    ASSERT_EQ(plan->transmit(message, telegram), 16U);
    MockTrdp::Sink& sink = this->mock->sinks.at(1001);

    bridge.cycle();
    EXPECT_EQ(bridge.health().level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Warn));
    sink = {PdState::Fresh, telegram, 1};
    bridge.cycle();
    EXPECT_EQ(bridge.health().level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Ok));
    bridge.cycle();
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return !collector.seen->empty();
    }));
    EXPECT_EQ(collector.seen->front(), message);
    EXPECT_EQ(endpoints.counters(*id).forwarded, 1U);
    // Repeated sequence during healthy inter-period polling is skipped, not counted stale.
    EXPECT_EQ(endpoints.counters(*id).stale, 0U);

    std::vector<uint8_t> oversized = telegram;
    oversized.push_back(0);
    sink = {PdState::Fresh, oversized, 2};
    bridge.cycle();
    sink = {PdState::Fresh, std::vector<uint8_t>(telegram.begin(), telegram.begin() + 12), 3};
    bridge.cycle();
    std::vector<uint8_t> corrupt = telegram;
    corrupt.at(0) ^= 0x01U;
    sink = {PdState::Fresh, corrupt, 4};
    bridge.cycle();
    sink = {PdState::Corrupt, telegram, 5};
    bridge.cycle();
    EXPECT_EQ(bridge.health().level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Warn));
    sink = {PdState::TimedOut, telegram, 5};
    bridge.cycle();
    EXPECT_EQ(bridge.health().level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Stale));
    EXPECT_EQ(endpoints.counters(*id).refused, 4U);
    EXPECT_EQ(endpoints.counters(*id).stale, 1U);
    EXPECT_EQ(endpoints.counters(*id).forwarded, 1U);
    EXPECT_EQ(this->mock->processed, 8);

    // After a timeout, a restarted peer reusing sequence 4 is accepted again.
    sink = {PdState::Fresh, telegram, 4};
    bridge.cycle();
    EXPECT_EQ(bridge.health().level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Ok));
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return collector.seen->size() == 2U;
    }));
    EXPECT_EQ(endpoints.counters(*id).forwarded, 2U);

    // A second route with the same ComId is refused without closing the first.
    auto duplicate = bridge.add(route);
    ASSERT_FALSE(duplicate.has_value());
    EXPECT_EQ(duplicate.error().status, hypha::Status::InvalidArgument);
    EXPECT_TRUE(this->mock->datasets.contains(1001));

    EXPECT_TRUE(bridge.remove(*id));
    EXPECT_TRUE(this->mock->datasets.empty());
}

TEST_F(Trdp, DestroyingTheBridgeClosesRemainingPorts)
{
    const std::string topic = gateway_test::topic("/status");
    auto              manifest = gateway_test::manifest(statusRoute(topic));
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    Collector collector;
    auto      subscriber = hypha::subscribeRawOfType(
        topic, gateway_test::doorStatusType(), collector, 0, hypha::defaultQos
    );
    ASSERT_TRUE(subscriber.has_value());
    hypha::gateway::EndpointManager endpoints(*manifest);
    {
        hypha::gateway::TrdpBridge bridge(endpoints, std::make_unique<MockDriver>(this->mock));
        auto                       id = bridge.add(manifest->routes().front());
        ASSERT_TRUE(id.has_value()) << id.error().reason;
        EXPECT_TRUE(this->mock->datasets.contains(1001));
    }
    EXPECT_TRUE(this->mock->datasets.empty());
}

TEST_F(Trdp, ABusMessageIsSentUntilItsInputFallsSilent)
{
    const std::string topic = gateway_test::topic("/command");
    auto manifest = gateway_test::manifest(commandRoute(topic), "[supervision]\nsilence_ms = 50\n");
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    const hypha::fieldbus::Route& route = manifest->routes().front();
    auto publisher = hypha::rawPublisher(topic, gateway_test::doorCommandType());
    ASSERT_TRUE(publisher.has_value());
    hypha::gateway::EndpointManager endpoints(*manifest);
    hypha::gateway::TrdpBridge      bridge(endpoints, std::make_unique<MockDriver>(this->mock));
    auto                            id = bridge.add(route);
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return publisher->subscriberCount() == 1U;
    }));

    bridge.cycle();
    EXPECT_FALSE(this->mock->sending.contains(1002));
    ASSERT_EQ(publisher->publish(gateway_test::doorCommand(0x0102, true, 7)), hypha::Status::Ok);
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        bridge.cycle();
        return this->mock->sending.contains(1002);
    }));
    EXPECT_EQ(
        this->mock->sending.at(1002), (std::vector<uint8_t>{0x01, 0x02, 0x80, 0, 0, 0, 0, 7})
    );

    ASSERT_TRUE(hypha::setSimTime(hypha::Time::fromNanos(1'051'000'000)));
    bridge.cycle();
    EXPECT_FALSE(this->mock->sending.contains(1002));
    EXPECT_GE(endpoints.counters(*id).stale, 1U);
}
