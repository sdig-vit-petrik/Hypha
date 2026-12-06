// bus_trdp_bridge: the TRDP routes of a gateway manifest (docs/gateway.md), over the
// ITrdpDriver of the adapter named by HYPHA_GATEWAY_TRDP_ADAPTER.

#include "hypha_gateway/bridge.h"
#include "hypha_gateway/trdp.h"

#include <utility>

namespace {

std::expected<std::unique_ptr<hypha::gateway::Bridge>, hypha::fieldbus::Error>
makeTrdpBridge(hypha::gateway::EndpointManager& endpoints)
{
    auto driver = hypha::gateway::trdp::createTrdpDriver();
    if (!driver.has_value()) {
        return std::unexpected(
            hypha::fieldbus::Error{hypha::Status::Backend, "TRDP driver: " + driver.error()}
        );
    }
    return std::make_unique<hypha::gateway::TrdpBridge>(endpoints, std::move(*driver));
}

}  // namespace

int main(int argc, char** argv)
{
    return hypha::gateway::runBridge(argc, argv, "bus_trdp_bridge", makeTrdpBridge);
}
