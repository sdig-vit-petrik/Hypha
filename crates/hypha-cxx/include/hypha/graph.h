#pragma once

/// @file
/// The bus as the registry shows it: the processes and the streams. listNodes() and
/// listTopics() need the graph feature.

#include "hypha/status.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <string>
#include <vector>

namespace hypha {

/// @brief One process's presence on the bus. listTopics() names the streams on the bus.
struct NodeInfo
{
    std::string name;  ///< Empty when the backend could not resolve it.
    std::string executable;  ///< Empty when the backend could not resolve it.
    int32_t     pid{0};
    bool        alive{true};
};

/// @brief One stream on the bus: a topic and a schema. A topic of two schemas is two streams.
struct TopicInfo
{
    std::string name;
    uint64_t    schemaHash{0};  ///< The first eight bytes of the MD5; 0 for no schema.
    size_t      publishers{0};  ///< Publishers outside this process's node.
    size_t      subscribers{0};  ///< Subscribers outside this process's node.
};

#if defined(HYPHA_FEATURE_GRAPH)
/// @return Every process the node registry knows about, alive or dead.
std::vector<NodeInfo> listNodes();

/// @return Every stream of the domain with its publishers and subscribers outside this
///         process's node, or the status that refused the listing (Backend: the services
///         cannot be read). Its own ports are not counted, but its streams are listed.
/// @throws std::runtime_error before a node exists.
std::expected<std::vector<TopicInfo>, Status> listTopics();
#endif

}  // namespace hypha
