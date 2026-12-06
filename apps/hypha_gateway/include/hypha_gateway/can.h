#pragma once

/// @file
/// CanBridge: the CANopen routes of a manifest over an ICanOdDriver. A route's dataset is
/// its fields' entries packed in manifest order, little-endian.

#include "hypha_gateway/bridge.h"
#include "hypha_gateway/can_driver.h"

#include <functional>
#include <map>
#include <memory>
#include <string>
#include <vector>

namespace hypha::gateway {

class CanBridge final : public Bridge
{
  public:
    CanBridge(EndpointManager& manager, std::unique_ptr<canopen::ICanOdDriver> stack)
        : endpoints(manager), driver(std::move(stack))
    {
    }

    ~CanBridge() override;

    std::string_view kind() const override
    {
        return "canopen";
    }

    /// Open the route's node; one node serves every route on it.
    [[nodiscard]] std::expected<RouteId, fieldbus::Error>
    add(const fieldbus::Route& route) override;

    bool remove(RouteId id) override;

    /// On a bus fault: drop every cached output and publish nothing. Otherwise read each
    /// incoming route's entries and publish them, and write each outgoing route's entries
    /// while its bus input is fresh.
    void cycle() override;

    hypha::HealthCheck health() const override;

  private:
    struct OdEntry
    {
        uint16_t index{0};
        uint8_t  subindex{0};
        size_t   offset{0};
        size_t   size{0};
    };

    struct Entry
    {
        RouteId              routeId{0};
        uint8_t              nodeId{0};
        bool                 incoming{false};
        std::vector<OdEntry> entries;
        std::vector<uint8_t> dataset;
    };

    EndpointManager&                       endpoints;
    std::unique_ptr<canopen::ICanOdDriver> driver;
    std::vector<Entry>                     routes;
    std::map<uint8_t, size_t>              openNodes;
    bool                                   lastBusFault{false};
    bool                                   lastCycleIoError{false};
    uint64_t                               ioErrors{0};
    std::string                            lastError;
};

/// @brief Builds the CANopen driver for canBridge().
using CanDriverFactory =
    std::function<std::expected<std::unique_ptr<canopen::ICanOdDriver>, std::string>()>;

/// @brief A BridgeFactory for the CANopen routes of a manifest over @p createDriver.
BridgeFactory canBridge(CanDriverFactory createDriver);

}  // namespace hypha::gateway
