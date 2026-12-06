#pragma once

/// @file
/// TrdpBridge: the TRDP routes of a manifest over an ITrdpDriver.

#include "hypha_gateway/bridge.h"
#include "hypha_gateway/trdp_driver.h"

#include <functional>
#include <memory>
#include <string>
#include <vector>

namespace hypha::gateway {

/// @brief The dataset layout of @p route: its field containers in offset order, the
///        bytes between them as UInt8 arrays.
trdp::DataSet dataSetOf(const fieldbus::Route& route);

class TrdpBridge final : public Bridge
{
  public:
    TrdpBridge(EndpointManager& manager, std::unique_ptr<trdp::ITrdpDriver> stack)
        : endpoints(manager), driver(std::move(stack))
    {
    }

    ~TrdpBridge() override;

    std::string_view kind() const override
    {
        return "trdp";
    }

    /// Open the route's sink (incoming) or source (outgoing).
    [[nodiscard]] std::expected<RouteId, fieldbus::Error>
    add(const fieldbus::Route& route) override;

    bool remove(RouteId id) override;

    /// Run the stack once; publish each sink's new telegram; put each source's dataset
    /// while its bus input is fresh, and stop the source while it is not.
    void cycle() override;

    hypha::HealthCheck health() const override;

  private:
    struct Port
    {
        RouteId              id{0};
        uint32_t             comId{0};
        bool                 sink{false};
        bool                 sending{false};
        bool                 seen{false};
        uint32_t             sequence{0};
        trdp::PdState        lastState{trdp::PdState::NoData};
        bool                 putFailed{false};
        std::vector<uint8_t> buffer;
    };

    EndpointManager&                   endpoints;
    std::unique_ptr<trdp::ITrdpDriver> driver;
    std::vector<Port>                  ports;
    std::string                        lastPutError;
};

/// @brief Builds the TRDP driver for trdpBridge().
using TrdpDriverFactory =
    std::function<std::expected<std::unique_ptr<trdp::ITrdpDriver>, std::string>()>;

/// @brief A BridgeFactory for the TRDP routes of a manifest over @p createDriver.
BridgeFactory trdpBridge(TrdpDriverFactory createDriver);

}  // namespace hypha::gateway
