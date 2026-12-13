/* plugin.h is a C header: an adapter in C fills its tables. This file only has to compile. */
#include <hypha_gateway/plugin.h>

const uint32_t HYPHA_GATEWAY_PROBE_REVISION = HYPHA_GATEWAY_PLUGIN_REVISION;

size_t hypha_gateway_probe_table_bytes(void)
{
    return sizeof(HyphaGatewayBridgeFactory) + sizeof(HyphaGatewayBridge)
           + sizeof(HyphaGatewayTrdpDriver) + sizeof(HyphaGatewayCanDriver);
}
