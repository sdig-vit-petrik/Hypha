#pragma once

/// @file
/// bus_can_bridge: the CANopen routes of a manifest over an ICanOdDriver. A route's
/// dataset is its fields' entries packed in manifest order, little-endian.

#include "hypha_gateway/bridge.h"
#include "hypha_gateway/can_driver.h"

#include <map>
#include <memory>
#include <vector>

namespace hypha::gateway {

class CanBridge final : public Bridge
{
  public:
    CanBridge(EndpointManager& manager, std::unique_ptr<canopen::ICanOdDriver> stack)
        : endpoints(manager), driver(std::move(stack))
    {
    }

    fieldbus::EndpointKind kind() const override
    {
        return fieldbus::EndpointKind::CanOpen;
    }

    /// Open the route's node; one node serves every route on it.
    [[nodiscard]] std::expected<RouteId, fieldbus::Error>
    add(const fieldbus::Route& route) override;

    bool remove(RouteId id) override;

    /// On a bus fault: drop every cached output and publish nothing. Otherwise read each
    /// incoming route's entries and publish them, and write each outgoing route's entries
    /// while its bus input is fresh.
    void cycle() override;

  private:
    struct Entry
    {
        uint8_t              id{0};
        bool                 incoming{false};
        std::vector<uint8_t> dataset;
    };

    EndpointManager&                       endpoints;
    std::unique_ptr<canopen::ICanOdDriver> driver;
    std::map<RouteId, Entry>               routes;
    std::map<uint8_t, size_t>              openNodes;
};

}  // namespace hypha::gateway
