// EndpointManager (#636): routes added and removed between runFor() slices, and the
// supervision of an outgoing route's bus input on the simulated clock.

#include "hypha/raw_publisher.h"
#include "hypha_gateway/bridge.h"
#include "hypha_gateway/endpoint_manager.h"
#include "hypha_gateway/udp.h"
#include <hypha_base/clock.h>

#include "support.h"

#include <gtest/gtest.h>

#include <array>
#include <optional>
#include <string>

using gateway_test::Collector;

namespace {

constexpr int64_t SECOND = 1'000'000'000;
constexpr int64_t MILLI = 1'000'000;

std::string commandRoute(const std::string& topic)
{
    return "[[routes]]\nname = \"command\"\ndirection = \"out\"\nshm_topic = \"" + topic
         + "\"\nmsg_type = \"train_msgs/DoorCommand\"\n"
           "endpoint = { kind = \"udp\", ip = \"127.0.0.1\", port = 9 }\n"
         + gateway_test::DOOR_COMMAND_FIELDS;
}

class Endpoints : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(SECOND)));
        this->node.emplace("test_gateway_endpoints");
    }

    void TearDown() override
    {
        this->node.reset();
        static_cast<void>(hypha::disableSimTime());
    }

    std::optional<hypha::Node> node;
};

}  // namespace

TEST_F(Endpoints, ARouteAddedBetweenSlicesCarriesTrafficAndLeavesNoHandle)
{
    const std::string topic = gateway_test::topic("/command");
    auto              manifest = gateway_test::manifest(commandRoute(topic));
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    hypha::gateway::EndpointManager endpoints(*manifest);
    auto                            publisher =
        hypha::rawPublisher(topic, gateway_test::rawTypeOf(*manifest, manifest->routes().front()));
    ASSERT_TRUE(publisher.has_value());
    static_cast<void>(this->node->runFor(hypha::Duration::fromMillis(2)));

    auto id = endpoints.add(manifest->routes().front());
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    EXPECT_EQ(endpoints.output(*id).error(), hypha::fieldbus::Health::Waiting);
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return publisher->subscriberCount() == 1U;
    }));

    ASSERT_EQ(publisher->publish(gateway_test::doorCommand(0x0102, true, 7)), hypha::Status::Ok);
    std::optional<std::array<uint8_t, 8>> sent;
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        auto dataset = endpoints.output(*id);
        if (dataset.has_value()) {
            sent.emplace();
            std::ranges::copy(*dataset, sent->begin());
        }
        return sent.has_value();
    }));
    EXPECT_EQ(*sent, (std::array<uint8_t, 8>{0x01, 0x02, 0x80, 0, 0, 0, 0, 7}));

    ASSERT_TRUE(endpoints.remove(*id));
    EXPECT_FALSE(endpoints.remove(*id));
    EXPECT_EQ(endpoints.size(), 0U);
    EXPECT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return publisher->subscriberCount() == 0U;
    }));
}

TEST_F(Endpoints, AnIncomingRoutePublishesItsDatasetAndCountsARefusal)
{
    const std::string topic = gateway_test::topic("/command");
    std::string       routes = commandRoute(topic);
    routes.replace(routes.find("\"out\""), 5, "\"in\"");
    routes.replace(routes.find("alive_field = \"life_sign\"\n"), 26, "");
    auto manifest = gateway_test::manifest(routes);
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    hypha::gateway::EndpointManager endpoints(*manifest);
    auto                            id = endpoints.add(manifest->routes().front());
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    Collector collector;
    auto      subscriber = hypha::subscribeRawOfType(
        topic, gateway_test::rawTypeOf(*manifest, manifest->routes().front()), collector
    );
    ASSERT_TRUE(subscriber.has_value());

    const std::array<uint8_t, 8> dataset{0x01, 0x02, 0x80, 0, 0, 0, 0, 7};
    EXPECT_EQ(endpoints.publish(*id, dataset), hypha::Status::Ok);
    EXPECT_EQ(endpoints.publish(*id, std::span(dataset).first(7)), hypha::Status::InvalidFrame);
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return !collector.seen->empty();
    }));
    EXPECT_EQ(collector.seen->front(), gateway_test::doorCommand(0x0102, true, 7));
    EXPECT_EQ(endpoints.counters(*id).forwarded, 1U);
    EXPECT_EQ(endpoints.counters(*id).refused, 1U);
}

TEST_F(Endpoints, AnOutgoingRouteHoldsBackASilentOrStagnantInput)
{
    const std::string topic = gateway_test::topic("/command");
    auto              manifest = gateway_test::manifest(
        commandRoute(topic), "[supervision]\nsilence_ms = 50\nstagnation_ms = 200\n"
    );
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    hypha::gateway::EndpointManager endpoints(*manifest);
    auto                            id = endpoints.add(manifest->routes().front());
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    auto publisher =
        hypha::rawPublisher(topic, gateway_test::rawTypeOf(*manifest, manifest->routes().front()));
    ASSERT_TRUE(publisher.has_value());
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return publisher->subscriberCount() == 1U;
    }));
    // Publish one command and return what output() gives once it was translated.
    const auto deliver = [&](uint32_t life) {
        EXPECT_EQ(publisher->publish(gateway_test::doorCommand(1, false, life)), hypha::Status::Ok);
        const uint64_t before = endpoints.counters(*id).received;
        std::expected<std::span<const uint8_t>, hypha::fieldbus::Health> output =
            std::unexpected(hypha::fieldbus::Health::Waiting);
        EXPECT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
            output = endpoints.output(*id);
            return endpoints.counters(*id).received > before;
        }));
        return output;
    };
    const auto at = [](int64_t millis) {
        return hypha::setSimTime(hypha::Time::fromNanos(SECOND + millis * MILLI));
    };

    ASSERT_TRUE(deliver(1).has_value());
    ASSERT_TRUE(at(50));
    EXPECT_TRUE(endpoints.output(*id).has_value());
    ASSERT_TRUE(at(51));
    EXPECT_EQ(endpoints.output(*id).error(), hypha::fieldbus::Health::Silent);

    // The same life sign again: fresh until it has stood for more than 200 ms.
    EXPECT_TRUE(deliver(1).has_value());
    ASSERT_TRUE(at(201));
    EXPECT_EQ(deliver(1).error(), hypha::fieldbus::Health::Stagnant);
    EXPECT_TRUE(deliver(2).has_value());

    endpoints.invalidate(*id);
    EXPECT_EQ(endpoints.output(*id).error(), hypha::fieldbus::Health::Waiting);
    EXPECT_GE(endpoints.counters(*id).stale, 3U);
}

TEST_F(Endpoints, ARefusedOutgoingMessageKeepsTheLastValidDatasetIntact)
{
    const std::string topic = gateway_test::topic("/command");
    auto              manifest = gateway_test::manifest(
        commandRoute(topic), "[supervision]\nsilence_ms = 50\nstagnation_ms = 200\n"
    );
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    hypha::gateway::EndpointManager endpoints(*manifest);
    auto                            id = endpoints.add(manifest->routes().front());
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    auto publisher =
        hypha::rawPublisher(topic, gateway_test::rawTypeOf(*manifest, manifest->routes().front()));
    ASSERT_TRUE(publisher.has_value());
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return publisher->subscriberCount() == 1U;
    }));

    ASSERT_EQ(publisher->publish(gateway_test::doorCommand(0x0102, true, 7)), hypha::Status::Ok);
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return endpoints.output(*id).has_value();
    }));
    const std::array<uint8_t, 8> expected{0x01, 0x02, 0x80, 0, 0, 0, 0, 7};

    // Publish a truncated message: writes door_id before failing, must not corrupt dataset.
    std::vector<uint8_t> malformed = gateway_test::doorCommand(0x0909, false, 99);
    malformed.pop_back();
    ASSERT_EQ(publisher->publish(malformed), hypha::Status::Ok);
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        static_cast<void>(endpoints.output(*id));
        return endpoints.counters(*id).refused == 1U;
    }));
    auto dataset = endpoints.output(*id);
    ASSERT_TRUE(dataset.has_value());
    EXPECT_EQ(
        std::vector<uint8_t>(dataset->begin(), dataset->end()),
        std::vector<uint8_t>(expected.begin(), expected.end())
    );
}

TEST(RunGateway, RefusesBadArgumentsAndMissingManifestWithoutThrowing)
{
    char  prog[] = "test_gateway";
    char  missing[] = "/nonexistent/gateway.toml";
    char* noArgs[] = {prog};
    EXPECT_EQ(
        hypha::gateway::runGateway(1, noArgs, "test_gateway", hypha::gateway::udpBridge()), 2
    );
    char* withMissing[] = {prog, missing};
    EXPECT_EQ(
        hypha::gateway::runGateway(2, withMissing, "test_gateway", hypha::gateway::udpBridge()), 1
    );
    EXPECT_EQ(
        hypha::gateway::runGateway(
            2, withMissing, "test_gateway", std::vector<hypha::gateway::BridgeFactory>{}
        ),
        1
    );
}

TEST_F(Endpoints, ACustomTransportBridgeUsesEndpointParamsAndFieldAddresses)
{
    class MvbBridge final : public hypha::gateway::Bridge
    {
      public:
        explicit MvbBridge(hypha::gateway::EndpointManager& manager) : endpoints(manager)
        {
        }

        std::string_view kind() const override
        {
            return "mvb";
        }

        std::expected<hypha::gateway::RouteId, hypha::fieldbus::Error>
        add(const hypha::fieldbus::Route& route) override
        {
            hypha::gateway::EndpointParams params(route);
            auto                           port = params.requiredInt("port", 0, 4095);
            if (!port.has_value()) {
                return std::unexpected(std::move(port.error()));
            }
            auto redundant = params.optionalBool("redundant");
            if (!redundant.has_value()) {
                return std::unexpected(std::move(redundant.error()));
            }
            if (auto done = params.finish(); !done.has_value()) {
                return std::unexpected(std::move(done.error()));
            }
            auto id = this->endpoints.add(route);
            if (!id.has_value()) {
                return id;
            }
            this->mvbPort = *port;
            this->isRedundant = redundant->value_or(false);
            this->routeId = *id;
            return id;
        }

        bool remove(hypha::gateway::RouteId id) override
        {
            return this->endpoints.remove(id);
        }

        void cycle() override
        {
            if (!this->incoming.empty()) {
                static_cast<void>(this->endpoints.publish(this->routeId, this->incoming));
                this->incoming.clear();
            }
        }

        hypha::HealthCheck health() const override
        {
            return hypha::gateway::makeHealthCheck(
                "bridge/mvb", hypha::gateway::HealthLevel::Ok, "ok"
            );
        }

        hypha::gateway::EndpointManager& endpoints;
        int64_t                          mvbPort{-1};
        bool                             isRedundant{false};
        hypha::gateway::RouteId          routeId{0};
        std::vector<uint8_t>             incoming;
    };

    const std::string topic = gateway_test::topic("/mvb");
    const std::string routeToml =
        "[[routes]]\nname = \"mvb_door\"\ndirection = \"in\"\nshm_topic = \"" + topic
        + "\"\nmsg_type = \"train_msgs/DoorCommand\"\n"
          "endpoint = { kind = \"mvb\", port = 42, redundant = true }\n"
          "dataset_size = 8\n"
          "[[routes.fields]]\nmsg = \"door_id\"\noffset = 0\ntype = \"u16\"\naddress = \"p42:0\"\n"
          "[[routes.fields]]\nmsg = \"release\"\noffset = 2\nbit = 7\nbits = 1\ntype = \"u8\"\n"
          "[[routes.fields]]\nmsg = \"life_sign\"\noffset = 4\ntype = \"u32\"\n";
    auto manifest = gateway_test::manifest(routeToml);
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    const hypha::fieldbus::Route& route = manifest->routes().front();
    EXPECT_EQ(route.endpoint.kind, "mvb");
    EXPECT_EQ(route.fields.front().address, "p42:0");

    hypha::gateway::EndpointManager endpoints(*manifest);
    MvbBridge                       bridge(endpoints);
    auto                            id = bridge.add(route);
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    EXPECT_EQ(bridge.mvbPort, 42);
    EXPECT_TRUE(bridge.isRedundant);

    Collector collector;
    auto      subscriber =
        hypha::subscribeRawOfType(topic, gateway_test::rawTypeOf(*manifest, route), collector);
    ASSERT_TRUE(subscriber.has_value());

    bridge.incoming = {0x01, 0x02, 0x80, 0, 0, 0, 0, 7};
    bridge.cycle();
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return !collector.seen->empty();
    }));
    EXPECT_EQ(collector.seen->front(), gateway_test::doorCommand(0x0102, true, 7));
}

TEST_F(Endpoints, HealthChecksReportToNodeStateAndMarkNodeDegraded)
{
    class StubBridge final : public hypha::gateway::Bridge
    {
      public:
        std::string_view kind() const override
        {
            return "stub";
        }

        std::expected<hypha::gateway::RouteId, hypha::fieldbus::Error>
        add(const hypha::fieldbus::Route&) override
        {
            return 0;
        }

        bool remove(hypha::gateway::RouteId) override
        {
            return false;
        }

        void cycle() override
        {
        }

        hypha::HealthCheck health() const override
        {
            return this->reported;
        }

        hypha::HealthCheck reported =
            hypha::gateway::makeHealthCheck("bridge/stub", hypha::gateway::HealthLevel::Ok, "ok");
    };

    const std::string topic = gateway_test::topic("/health_cmd");
    auto              manifest = gateway_test::manifest(
        commandRoute(topic), "[supervision]\nsilence_ms = 50\nstagnation_ms = 200\n"
    );
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    hypha::gateway::EndpointManager endpoints(*manifest);
    auto                            id = endpoints.add(manifest->routes().front());
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    auto publisher =
        hypha::rawPublisher(topic, gateway_test::rawTypeOf(*manifest, manifest->routes().front()));
    ASSERT_TRUE(publisher.has_value());
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return publisher->subscriberCount() == 1U;
    }));

    StubBridge                             stub;
    std::array<hypha::gateway::Bridge*, 1> bridges{&stub};
    constexpr uint64_t                     OWNER = 0x5445'5354'0001ULL;

    // Waiting for the first bus message reports Warn on gateway/routes; node remains usable.
    auto checks = hypha::gateway::collectGatewayHealth(endpoints, bridges, 0);
    ASSERT_EQ(checks.size(), 3U);
    EXPECT_EQ(checks[0].name, "gateway/routes");
    EXPECT_EQ(checks[0].level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Warn));
    EXPECT_EQ(checks[1].name, "gateway/cycle");
    EXPECT_EQ(checks[1].level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Ok));
    EXPECT_EQ(checks[2].name, "bridge/stub");
    EXPECT_EQ(checks[2].level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Ok));
    ASSERT_EQ(hypha::reportChecks(OWNER, checks), hypha::Status::Ok);
    auto state = hypha::nodeState();
    ASSERT_TRUE(state.has_value());
    EXPECT_EQ(state->state, hypha_msgs::NodeState::INPUTS_USABLE);
    EXPECT_EQ(state->checks.size(), 3U);

    // Deliver a fresh message: gateway/routes becomes Ok.
    ASSERT_EQ(publisher->publish(gateway_test::doorCommand(1, true, 1)), hypha::Status::Ok);
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return endpoints.output(*id).has_value();
    }));
    checks = hypha::gateway::collectGatewayHealth(endpoints, bridges, 0);
    EXPECT_EQ(checks[0].level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Ok));

    // Silence timeout trips gateway/routes to Stale and marks the node DEGRADED.
    ASSERT_TRUE(hypha::setSimTime(hypha::Time::fromNanos(SECOND + 51 * MILLI)));
    checks = hypha::gateway::collectGatewayHealth(endpoints, bridges, 0);
    EXPECT_EQ(checks[0].level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Stale));
    ASSERT_EQ(hypha::reportChecks(OWNER, checks), hypha::Status::Ok);
    state = hypha::nodeState();
    ASSERT_TRUE(state.has_value());
    EXPECT_EQ(state->state, hypha_msgs::NodeState::DEGRADED);

    // Fresh message restores INPUTS_USABLE.
    ASSERT_EQ(publisher->publish(gateway_test::doorCommand(1, true, 2)), hypha::Status::Ok);
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return endpoints.output(*id).has_value();
    }));
    checks = hypha::gateway::collectGatewayHealth(endpoints, bridges, 0);
    EXPECT_EQ(checks[0].level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Ok));
    ASSERT_EQ(hypha::reportChecks(OWNER, checks), hypha::Status::Ok);
    state = hypha::nodeState();
    ASSERT_TRUE(state.has_value());
    EXPECT_EQ(state->state, hypha_msgs::NodeState::INPUTS_USABLE);

    // A bridge reporting Error (and missed cycles + empty name/out-of-range level normalization).
    stub.reported = hypha::HealthCheck{.name = "", .level = 99, .message = "bus disconnected"};
    checks = hypha::gateway::collectGatewayHealth(endpoints, bridges, 3);
    EXPECT_EQ(checks[1].level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Warn));
    EXPECT_EQ(checks[2].name, "bridge/stub");
    EXPECT_EQ(checks[2].level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Error));
    ASSERT_EQ(hypha::reportChecks(OWNER, checks), hypha::Status::Ok);
    state = hypha::nodeState();
    ASSERT_TRUE(state.has_value());
    EXPECT_EQ(state->state, hypha_msgs::NodeState::DEGRADED);

    ASSERT_EQ(hypha::reportChecks(OWNER, {}), hypha::Status::Ok);
}
