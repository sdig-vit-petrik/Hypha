#pragma once

/// @file
/// A minimal custom hypha::gateway::Bridge showing how an application plugs a proprietary
/// or domain-specific fieldbus (MVB, VDV 300, EtherCAT, Modbus, serial, ...) into
/// hypha::gateway without modifying Hypha. It includes no SDK header: the gateway's static
/// library holds the node.

#include <hypha_gateway/bridge.h>

#include <cstdint>
#include <expected>
#include <map>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <vector>

namespace demo_gateway {

/// @brief Example custom transport (`endpoint = { kind = "demo_bus", channel = <0..255> }`).
///        Replaces hardware I/O with an in-memory frame map so the example runs anywhere.
class DemoBusBridge final : public hypha::gateway::Bridge
{
  public:
    static constexpr std::string_view KIND = "demo_bus";

    std::expected<hypha::gateway::RouteId, hypha::gateway::Error>
    add(hypha::gateway::Endpoints& endpoints, const hypha::gateway::Route& route) override
    {
        // The reader keeps the first refusal; finish() returns it, or names an unknown key.
        hypha::gateway::EndpointParams params(route, KIND);
        const int64_t                  channel = params.requiredInt("channel", 0, 255);
        const std::optional<bool>      loopback = params.optionalBool("loopback");
        if (auto done = params.finish(); !done.has_value()) {
            return std::unexpected(std::move(done.error()));
        }
        auto id = endpoints.add(route);
        if (!id.has_value()) {
            return id;
        }
        this->routes.emplace(
            *id,
            Slot{
                .channel = static_cast<uint8_t>(channel),
                .incoming = route.direction == hypha::gateway::Direction::In,
                .loopback = loopback.value_or(false),
            }
        );
        return id;
    }

    bool remove(hypha::gateway::Endpoints& endpoints, hypha::gateway::RouteId id) override
    {
        this->routes.erase(id);
        return endpoints.remove(id);
    }

    void cycle(hypha::gateway::Endpoints& endpoints) override
    {
        for (const auto& [id, slot] : this->routes) {
            if (slot.incoming) {
                const auto found = this->rxFrames.find(slot.channel);
                if (found == this->rxFrames.end()) {
                    continue;
                }
                static_cast<void>(endpoints.publish(id, found->second));
                this->rxFrames.erase(found);
                continue;
            }
            auto dataset = endpoints.output(id);
            if (!dataset.has_value()) {
                continue;
            }
            std::vector<uint8_t> frame(dataset->begin(), dataset->end());
            if (slot.loopback) {
                this->rxFrames[slot.channel] = frame;
            }
            this->txFrames[slot.channel] = std::move(frame);
            endpoints.countForwarded(id);
        }
    }

    hypha::gateway::HealthCheck health() const override
    {
        return hypha::gateway::makeHealthCheck(
            "bridge/demo_bus",
            hypha::gateway::HealthLevel::Ok,
            "ok (routes=" + std::to_string(this->routes.size()) + ")"
        );
    }

  private:
    struct Slot
    {
        uint8_t channel{0};
        bool    incoming{false};
        bool    loopback{false};
    };

    std::map<hypha::gateway::RouteId, Slot> routes;
    std::map<uint8_t, std::vector<uint8_t>> rxFrames;
    std::map<uint8_t, std::vector<uint8_t>> txFrames;
};

/// @brief Factory for hypha::gateway::runGateway().
inline hypha::gateway::BridgeFactory demoBusBridge()
{
    return hypha::gateway::customBridge(
        std::string{DemoBusBridge::KIND},
        []() -> std::expected<std::unique_ptr<hypha::gateway::Bridge>, hypha::gateway::Error> {
            return std::make_unique<DemoBusBridge>();
        }
    );
}

}  // namespace demo_gateway
