// bus_can_bridge: the CANopen routes of a gateway manifest (docs/gateway.md), over the
// ICanOdDriver of the adapter named by HYPHA_GATEWAY_CANOPEN_ADAPTER.

#include "hypha_gateway/bridge.h"
#include "hypha_gateway/can.h"

#include <utility>

namespace {

std::expected<std::unique_ptr<hypha::gateway::Bridge>, hypha::fieldbus::Error>
makeCanBridge(hypha::gateway::EndpointManager& endpoints)
{
    auto driver = hypha::gateway::canopen::createCanOdDriver();
    if (!driver.has_value()) {
        return std::unexpected(
            hypha::fieldbus::Error{hypha::Status::Backend, "CANopen driver: " + driver.error()}
        );
    }
    return std::make_unique<hypha::gateway::CanBridge>(endpoints, std::move(*driver));
}

}  // namespace

int main(int argc, char** argv)
{
    return hypha::gateway::runBridge(argc, argv, "bus_can_bridge", makeCanBridge);
}
