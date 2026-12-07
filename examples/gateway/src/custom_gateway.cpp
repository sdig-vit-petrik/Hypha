// A custom gateway node combining hypha's built-in UDP bridge with a user-defined
// Bridge ("demo_bus") in one process, linked against hypha::gateway.
//
// Run: hypha_custom_gateway custom.toml [node name]

#include <hypha_gateway/bridge.h>
#include <hypha_gateway/udp.h>

#include "demo_bus_bridge.h"

int main(int argc, char** argv)
{
    return hypha::gateway::runGateway(
        argc,
        argv,
        "hypha_custom_gateway",
        {
            hypha::gateway::udpBridge(),
            demo_gateway::demoBusBridge(),
        }
    );
}
