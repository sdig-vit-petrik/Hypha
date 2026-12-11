// EndpointManager (#636): routes added and removed between runFor() slices, and the
// supervision of an outgoing route's bus input on the simulated clock.

#include "hypha/application_node.h"
#include "hypha/raw_publisher.h"
#include "hypha_gateway/bridge.h"
#include "hypha_gateway/endpoint_manager.h"
#include "hypha_gateway/udp.h"
#include <hypha_base/clock.h>

#include "support.h"

#include <geometry_msgs/Twist.h>
#include <gtest/gtest.h>

#include <array>
#include <filesystem>
#include <fstream>
#include <memory>
#include <optional>
#include <string>
#include <vector>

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
    auto publisher = hypha::rawPublisher(topic, gateway_test::doorCommandType());
    ASSERT_TRUE(publisher.has_value());
    static_cast<void>(this->node->runFor(hypha::Duration::fromMillis(2)));

    auto id = endpoints.add(manifest->routes().front());
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    EXPECT_EQ(endpoints.output(*id).error(), gateway_test::WAITING);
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
    Collector                       collector;
    auto                            subscriber = hypha::subscribeRawOfType(
        topic, gateway_test::doorCommandType(), collector, 0, hypha::defaultQos
    );
    ASSERT_TRUE(subscriber.has_value());
    auto id = endpoints.add(manifest->routes().front());
    ASSERT_TRUE(id.has_value()) << id.error().reason;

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
    auto publisher = hypha::rawPublisher(topic, gateway_test::doorCommandType());
    ASSERT_TRUE(publisher.has_value());
    auto id = endpoints.add(manifest->routes().front());
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return publisher->subscriberCount() == 1U;
    }));
    // Publish one command and return what output() gives once it was translated.
    const auto deliver = [&](uint32_t life) {
        EXPECT_EQ(publisher->publish(gateway_test::doorCommand(1, false, life)), hypha::Status::Ok);
        const uint64_t before = endpoints.counters(*id).received;
        std::expected<std::span<const uint8_t>, hypha::fieldbus::Health> output =
            std::unexpected(gateway_test::WAITING);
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
    EXPECT_EQ(endpoints.output(*id).error(), gateway_test::SILENT);

    // The same life sign again: fresh until it has stood for more than 200 ms.
    EXPECT_TRUE(deliver(1).has_value());
    ASSERT_TRUE(at(201));
    EXPECT_EQ(deliver(1).error(), gateway_test::STAGNANT);
    EXPECT_TRUE(deliver(2).has_value());

    endpoints.invalidate(*id);
    EXPECT_EQ(endpoints.output(*id).error(), gateway_test::WAITING);
    EXPECT_GE(endpoints.counters(*id).stale, 3U);
}

TEST_F(Endpoints, ARefusedOutgoingMessageDropsTheDatasetUntilTheNextAcceptedOne)
{
    const std::string topic = gateway_test::topic("/command");
    auto              manifest = gateway_test::manifest(
        commandRoute(topic), "[supervision]\nsilence_ms = 50\nstagnation_ms = 200\n"
    );
    ASSERT_TRUE(manifest.has_value()) << manifest.error().reason;
    hypha::gateway::EndpointManager endpoints(*manifest);
    auto publisher = hypha::rawPublisher(topic, gateway_test::doorCommandType());
    ASSERT_TRUE(publisher.has_value());
    auto id = endpoints.add(manifest->routes().front());
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return publisher->subscriberCount() == 1U;
    }));

    ASSERT_EQ(publisher->publish(gateway_test::doorCommand(0x0102, true, 7)), hypha::Status::Ok);
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return endpoints.output(*id).has_value();
    }));
    // A truncated message: the route no longer has a dataset that stands for the topic.
    std::vector<uint8_t> malformed = gateway_test::doorCommand(0x0909, false, 99);
    malformed.pop_back();
    ASSERT_EQ(publisher->publish(malformed), hypha::Status::Ok);
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        static_cast<void>(endpoints.output(*id));
        return endpoints.counters(*id).refused == 1U;
    }));
    EXPECT_EQ(endpoints.output(*id).error(), gateway_test::WAITING);
    EXPECT_EQ(endpoints.counters(*id).stale, 0U) << "waiting is not stale";

    // The next accepted message is sent whole: the refused one left no byte behind.
    ASSERT_EQ(publisher->publish(gateway_test::doorCommand(0x0102, true, 8)), hypha::Status::Ok);
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return endpoints.output(*id).has_value();
    }));
    auto dataset = endpoints.output(*id);
    ASSERT_TRUE(dataset.has_value());
    EXPECT_EQ(
        std::vector<uint8_t>(dataset->begin(), dataset->end()),
        (std::vector<uint8_t>{0x01, 0x02, 0x80, 0, 0, 0, 0, 8})
    );
}

TEST(RunGateway, RefusesBadArgumentsAndMissingManifestWithoutThrowing)
{
    char  prog[] = "test_gateway";
    char  missing[] = "/nonexistent/gateway.toml";
    char* noArgs[] = {prog};
    EXPECT_EQ(
        hypha::gateway::runGateway(1, noArgs, "test_gateway", hypha::gateway::udpBridge()),
        hypha::kExitUsage
    );
    char* withMissing[] = {prog, missing};
    EXPECT_EQ(
        hypha::gateway::runGateway(2, withMissing, "test_gateway", hypha::gateway::udpBridge()),
        hypha::kExitConfiguration
    );
    EXPECT_EQ(
        hypha::gateway::runGateway(
            2, withMissing, "test_gateway", std::vector<hypha::gateway::BridgeFactory>{}
        ),
        hypha::kExitConfiguration
    );
}

namespace {

/// A bridge for the endpoint kind `scripted` whose first route either is refused with
/// @p refusal, or is accepted and ends the run: the run is then clean, at no time limit.
class ScriptedBridge final : public hypha::gateway::Bridge
{
  public:
    explicit ScriptedBridge(std::optional<hypha::Status> refusal) : refusal(refusal)
    {
    }

    std::string_view kind() const override
    {
        return "scripted";
    }

    std::expected<hypha::gateway::RouteId, hypha::fieldbus::Error>
    add(const hypha::fieldbus::Route& route) override
    {
        if (this->refusal) {
            return std::unexpected(hypha::gateway::routeError(route, *this->refusal, "refused"));
        }
        hypha::requestStop();
        return hypha::gateway::RouteId{1};
    }

    bool remove(hypha::gateway::RouteId) override
    {
        return true;
    }

    void cycle() override
    {
    }

    hypha::HealthCheck health() const override
    {
        return hypha::gateway::makeHealthCheck(
            "bridge/scripted", hypha::gateway::HealthLevel::Ok, "ok"
        );
    }

  private:
    std::optional<hypha::Status> refusal;
};

/// runGateway() over a manifest of one `scripted` route, with a bridge of @p refusal, or with a
/// factory that fails with @p factoryRefusal.
int runScripted(std::optional<hypha::Status> refusal, std::optional<hypha::Status> factoryRefusal)
{
    const std::filesystem::path path =
        std::filesystem::temp_directory_path() / "gateway_scripted.toml";
    {
        std::ofstream file(path);
        file << "[cycle]\nrate_hz = 100\n\n[[routes]]\nname = \"scripted\"\ndirection = \"in\"\n"
                "shm_topic = \"/scripted\"\nendpoint = { kind = \"scripted\" }\n";
    }
    const std::string file = path.string();
    std::vector<char> program{'g', 'w', '\0'};
    std::vector<char> manifestPath(file.begin(), file.end());
    manifestPath.push_back('\0');
    std::array<char*, 2>                argv{program.data(), manifestPath.data()};
    const hypha::gateway::BridgeFactory factory =
        [refusal, factoryRefusal](
            hypha::gateway::EndpointManager&
        ) -> std::expected<std::unique_ptr<hypha::gateway::Bridge>, hypha::fieldbus::Error> {
        if (factoryRefusal) {
            return std::unexpected(hypha::fieldbus::Error{*factoryRefusal, "no driver"});
        }
        return std::make_unique<ScriptedBridge>(refusal);
    };
    const int exitCode = hypha::gateway::runGateway(2, argv.data(), "test_gateway", factory);
    std::filesystem::remove(path);
    return exitCode;
}

}  // namespace

TEST(RunGateway, EndsWithTheExitClassOfTheFailure)
{
    using hypha::Status;
    // A clean stop.
    EXPECT_EQ(runScripted(std::nullopt, std::nullopt), hypha::kExitClean);
    // A refused route or bridge is a configuration, which a restart cannot fix.
    testing::internal::CaptureStderr();
    EXPECT_EQ(runScripted(Status::InvalidArgument, std::nullopt), hypha::kExitConfiguration);
    // The library words the reason: the phase that ended, then the route's text.
    EXPECT_NE(
        testing::internal::GetCapturedStderr().find("node failed in setup: route `scripted`"),
        std::string::npos
    );
    EXPECT_EQ(runScripted(std::nullopt, Status::InvalidArgument), hypha::kExitConfiguration);
    // The OS refusing a socket or a driver may pass: the supervisor restarts.
    EXPECT_EQ(runScripted(Status::Backend, std::nullopt), hypha::kExitRuntime);
    EXPECT_EQ(runScripted(std::nullopt, Status::Backend), hypha::kExitRuntime);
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
            hypha::gateway::EndpointParams params(route, this->kind());
            const int64_t                  port = params.requiredInt("port", 0, 4095);
            const std::optional<bool>      redundant = params.optionalBool("redundant");
            if (auto done = params.finish(); !done.has_value()) {
                return std::unexpected(std::move(done.error()));
            }
            auto id = this->endpoints.add(route);
            if (!id.has_value()) {
                return id;
            }
            this->mvbPort = port;
            this->isRedundant = redundant.value_or(false);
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

    Collector collector;
    auto      subscriber = hypha::subscribeRawOfType(
        topic, gateway_test::doorCommandType(), collector, 0, hypha::defaultQos
    );
    ASSERT_TRUE(subscriber.has_value());

    hypha::gateway::EndpointManager endpoints(*manifest);
    MvbBridge                       bridge(endpoints);
    auto                            id = bridge.add(route);
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    EXPECT_EQ(bridge.mvbPort, 42);
    EXPECT_TRUE(bridge.isRedundant);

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
    auto publisher = hypha::rawPublisher(topic, gateway_test::doorCommandType());
    ASSERT_TRUE(publisher.has_value());
    auto id = endpoints.add(manifest->routes().front());
    ASSERT_TRUE(id.has_value()) << id.error().reason;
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

TEST_F(Endpoints, LiveStandardMessageAutoPacksWithoutFields)
{
    const std::string           topic = gateway_test::topic("/twist");
    const std::filesystem::path path =
        std::filesystem::temp_directory_path() / "gateway_autopack.toml";
    {
        std::ofstream file(path);
        file << "[cycle]\nrate_hz = 100\n\n"
                "[[routes]]\nname = \"twist\"\ndirection = \"in\"\nshm_topic = \""
             << topic
             << "\"\nendpoint = { kind = \"udp\", ip = \"127.0.0.1\", port = 9 }\n"
                "endianness = \"le\"\n";
    }
    auto loaded = hypha::fieldbus::Manifest::load(path.string());
    std::filesystem::remove(path);
    ASSERT_TRUE(loaded.has_value()) << loaded.error().reason;
    const hypha::fieldbus::Route& route = loaded->routes().front();
    EXPECT_TRUE(route.fields.empty());

    const hypha::RawType twistType{
        .dataType = "geometry_msgs/Twist",
        .md5 = geometry_msgs::Twist::MD5,
        .definition = ros::message_traits::Definition<geometry_msgs::Twist>::value(),
    };
    Collector collector;
    auto subscriber = hypha::subscribeRawOfType(topic, twistType, collector, 0, hypha::defaultQos);
    ASSERT_TRUE(subscriber.has_value());

    hypha::gateway::EndpointManager endpoints(*loaded);
    auto                            id = endpoints.add(route);
    ASSERT_TRUE(id.has_value()) << id.error().reason;
    EXPECT_EQ(endpoints.datasetSize(*id), 48U);

    std::array<uint8_t, 48> wire{};
    wire[0] = 0x42;
    wire[47] = 0x3F;
    ASSERT_EQ(endpoints.publish(*id, wire), hypha::Status::Ok);
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return !collector.seen->empty();
    }));
    EXPECT_EQ(collector.seen->front(), std::vector<uint8_t>(wire.begin(), wire.end()));
}

TEST_F(Endpoints, GatewayBindsBothDirectionsWhenATypedDriverJoinsLate)
{
    auto receiver = hypha::gateway::UdpSocket::bind("127.0.0.1", 0);
    ASSERT_TRUE(receiver.has_value()) << receiver.error().reason;
    uint16_t statusPort = 0;
    {
        auto probe = hypha::gateway::UdpSocket::bind("127.0.0.1", 0);
        ASSERT_TRUE(probe.has_value()) << probe.error().reason;
        statusPort = probe->localPort();
    }

    const std::string           cmdTopic = gateway_test::topic("/driver/cmd");
    const std::string           statusTopic = gateway_test::topic("/driver/status");
    const std::filesystem::path path =
        std::filesystem::temp_directory_path() / "gateway_late_join.toml";
    {
        // No msg_paths, no msg_type, no [[routes.fields]]: the gateway learns both schemas
        // directly from the driver node once it joins the bus.
        std::ofstream file(path);
        file << "[cycle]\nrate_hz = 100\n\n[supervision]\nsilence_ms = 3600000\n\n"
                "[[routes]]\nname = \"driver_cmd\"\ndirection = \"out\"\nshm_topic = \""
             << cmdTopic
             << "\"\nqos_depth = 8\nendpoint = { kind = \"udp\", ip = \"127.0.0.1\", port = "
             << receiver->localPort()
             << " }\nendianness = \"be\"\n\n"
                "[[routes]]\nname = \"driver_status\"\ndirection = \"in\"\nshm_topic = \""
             << statusTopic
             << "\"\nendpoint = { kind = \"udp\", ip = \"127.0.0.1\", port = " << statusPort
             << " }\nendianness = \"be\"\n";
    }
    auto loaded = hypha::fieldbus::Manifest::load(path.string());
    std::filesystem::remove(path);
    ASSERT_TRUE(loaded.has_value()) << loaded.error().reason;

    hypha::gateway::EndpointManager endpoints(*loaded);
    hypha::gateway::UdpBridge       bridge(
        endpoints, std::make_shared<hypha::gateway::BoundPortRegistry>()
    );
    std::vector<hypha::gateway::PendingRoute> pending{
        {.bridge = &bridge, .route = &loaded->routes().at(0)},
        {.bridge = &bridge, .route = &loaded->routes().at(1)},
    };

    // Gateway starts before the driver node: both routes stay pending and health warns.
    auto initial = hypha::gateway::bindPendingRoutes(pending);
    ASSERT_TRUE(initial.has_value()) << initial.error().reason;
    EXPECT_EQ(*initial, 0U);
    EXPECT_EQ(pending.size(), 2U);
    std::array<hypha::gateway::Bridge*, 1> bridges{&bridge};
    const auto waitingChecks = hypha::gateway::collectGatewayHealth(endpoints, bridges, 0, pending);
    ASSERT_GE(waitingChecks.size(), 3U);
    EXPECT_EQ(waitingChecks[2].name, "gateway/pending");
    EXPECT_EQ(waitingChecks[2].level, static_cast<uint8_t>(hypha::gateway::HealthLevel::Warn));

    // Driver node joins later with its own custom message types (not on disk anywhere).
    const hypha::RawType customCmd{
        .dataType = "my_driver_msgs/CustomCmd",
        .md5 = "463afa8e607c5c1ba4db5cef92b85527",
        .definition = "uint16 door_id\nbool release\nuint32 life_sign\n",
    };
    const hypha::RawType customStatus{
        .dataType = "my_driver_msgs/CustomStatus",
        .md5 = "463afa8e607c5c1ba4db5cef92b85527",
        .definition = "uint16 door_id\nbool release\nuint32 life_sign\n",
    };
    constexpr hypha::Qos customQos{
        .name = "driver_tight", .publishers = 2, .subscribers = 2, .maxDepth = 2
    };
    auto driverPub = hypha::rawPublisher(cmdTopic, customCmd, customQos);
    ASSERT_TRUE(driverPub.has_value());
    Collector driverSubInbox;
    auto      driverSub =
        hypha::subscribeRawOfType(statusTopic, customStatus, driverSubInbox, 0, customQos);
    ASSERT_TRUE(driverSub.has_value()) << driverSub.error().name();

    // Gateway retries between slices and automatically binds both directions.
    auto bound = hypha::gateway::bindPendingRoutes(pending);
    ASSERT_TRUE(bound.has_value()) << bound.error().reason;
    EXPECT_EQ(*bound, 2U);
    EXPECT_TRUE(pending.empty());

    // Outgoing: driver publishes LE ROS 1 CustomCmd -> gateway sends BE bytes over UDP.
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        return driverPub->subscriberCount() == 1U;
    }));
    const std::vector<uint8_t> cmdMsg = gateway_test::doorCommand(0x0102, true, 7);
    ASSERT_EQ(driverPub->publish(cmdMsg), hypha::Status::Ok);
    std::array<uint8_t, 64> wireBuf{};
    size_t                  wireLen = 0;
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        bridge.cycle();
        auto got = receiver->receive(wireBuf);
        if (got.has_value() && got->has_value()) {
            wireLen = **got;
            return true;
        }
        return false;
    }));
    ASSERT_EQ(wireLen, 7U);
    EXPECT_EQ(
        std::vector<uint8_t>(wireBuf.begin(), wireBuf.begin() + 7),
        (std::vector<uint8_t>{0x01, 0x02, 1, 0, 0, 0, 7})
    );

    // Incoming: hardware sends BE UDP telegram -> gateway deserializes to LE ROS 1 CustomStatus.
    auto hwSender = hypha::gateway::UdpSocket::sender();
    ASSERT_TRUE(hwSender.has_value());
    const std::array<uint8_t, 7> hwTelegram{0x03, 0x04, 1, 0, 0, 0, 9};
    ASSERT_TRUE(hwSender->sendTo("127.0.0.1", statusPort, hwTelegram).has_value());
    ASSERT_TRUE(gateway_test::pumpUntil(*this->node, [&] {
        bridge.cycle();
        return !driverSubInbox.seen->empty();
    }));
    EXPECT_EQ(driverSubInbox.seen->front(), gateway_test::doorCommand(0x0304, true, 9));
}
