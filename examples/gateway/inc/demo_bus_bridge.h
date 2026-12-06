#pragma once

/// @file
/// A minimal custom hypha::gateway::Bridge showing how an application plugs a proprietary
/// or domain-specific fieldbus (MVB, VDV 300, EtherCAT, Modbus, serial, ...) into
/// hypha::gateway without modifying Hypha.

#include <hypha_gateway/bridge.h>

#include <cstdint>
#include <expected>
#include <map>
#include <memory>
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
    explicit DemoBusBridge(hypha::gateway::EndpointManager& manager) : endpoints(manager)
    {
    }

    std::string_view kind() const override
    {
        return "demo_bus";
    }

    std::expected<hypha::gateway::RouteId, hypha::fieldbus::Error>
    add(const hypha::fieldbus::Route& route) override
    {
        if (route.endpoint.kind != this->kind()) {
            return std::unexpected(
                hypha::fieldbus::Error{
                    hypha::Status::InvalidArgument,
                    "route `" + route.name + "` is not a demo_bus route"
                }
            );
        }
        hypha::gateway::EndpointParams params(route);
        auto                           channel = params.requiredInt("channel", 0, 255);
        if (!channel.has_value()) {
            return std::unexpected(std::move(channel.error()));
        }
        auto loopback = params.optionalBool("loopback");
        if (!loopback.has_value()) {
            return std::unexpected(std::move(loopback.error()));
        }
        if (auto done = params.finish(); !done.has_value()) {
            return std::unexpected(std::move(done.error()));
        }
        auto id = this->endpoints.add(route);
        if (!id.has_value()) {
            return id;
        }
        this->routes.emplace(
            *id,
            Slot{
                .channel = static_cast<uint8_t>(*channel),
                .incoming = route.direction == hypha::fieldbus::Direction::In,
                .loopback = loopback->value_or(false),
            }
        );
        return id;
    }

    bool remove(hypha::gateway::RouteId id) override
    {
        this->routes.erase(id);
        return this->endpoints.remove(id);
    }

    /// Feed a raw frame into @p channel (representing a frame received from hardware).
    void inject(uint8_t channel, std::vector<uint8_t> frame)
    {
        this->rxFrames[channel] = std::move(frame);
    }

    /// Last raw frame transmitted on @p channel (empty if none sent yet).
    std::span<const uint8_t> lastSent(uint8_t channel) const
    {
        const auto found = this->txFrames.find(channel);
        if (found == this->txFrames.end()) {
            return {};
        }
        return found->second;
    }

    void cycle() override
    {
        for (const auto& [id, slot] : this->routes) {
            if (slot.incoming) {
                const auto found = this->rxFrames.find(slot.channel);
                if (found == this->rxFrames.end()) {
                    continue;
                }
                static_cast<void>(this->endpoints.publish(id, found->second));
                this->rxFrames.erase(found);
                continue;
            }
            auto dataset = this->endpoints.output(id);
            if (!dataset.has_value()) {
                continue;
            }
            std::vector<uint8_t> frame(dataset->begin(), dataset->end());
            if (slot.loopback) {
                this->rxFrames[slot.channel] = frame;
            }
            this->txFrames[slot.channel] = std::move(frame);
            this->endpoints.countForwarded(id);
        }
    }

    hypha::HealthCheck health() const override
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

    hypha::gateway::EndpointManager&        endpoints;
    std::map<hypha::gateway::RouteId, Slot> routes;
    std::map<uint8_t, std::vector<uint8_t>> rxFrames;
    std::map<uint8_t, std::vector<uint8_t>> txFrames;
};

/// @brief Factory for hypha::gateway::runGateway().
inline hypha::gateway::BridgeFactory demoBusBridge()
{
    return [](
               hypha::gateway::EndpointManager& endpoints
           ) -> std::expected<std::unique_ptr<hypha::gateway::Bridge>, hypha::fieldbus::Error> {
        return std::make_unique<DemoBusBridge>(endpoints);
    };
}

}  // namespace demo_gateway
