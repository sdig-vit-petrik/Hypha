// bus_udp_bridge: the UDP routes of a gateway manifest (docs/gateway.md).

#include "hypha_gateway/bridge.h"
#include "hypha_gateway/udp.h"

int main(int argc, char** argv)
{
    return hypha::gateway::runBridge(argc, argv, "bus_udp_bridge", hypha::gateway::makeUdpBridge);
}
