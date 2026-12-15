#pragma once

#include "hypha/hypha_ffi.h"
#include "hypha/raw.h"
#include "hypha/status.h"

#include <cstdint>
#include <expected>
#include <string>
#include <vector>

namespace hypha::backend {

#if defined(HYPHA_FEATURE_GRAPH)
std::vector<hypha::NodeInfo> listNodes();

/// Every stream of the domain, with its publishers and subscribers outside `node`.
std::expected<std::vector<hypha::TopicInfo>, Status> listTopics(HyphaNode* node);
#endif

/// The encoded NodeState of `node`, judged now.
std::expected<std::vector<uint8_t>, Status> readNodeState(HyphaNode* node);

/// One check of the application as the node reports it: a name, the level of
/// `diagnostic_msgs/DiagnosticStatus` (0 OK, 1 WARN, 2 ERROR, 3 STALE) and a message.
struct CheckText
{
    std::string name;
    uint8_t     level = 0;
    std::string message;
};

/// Replace the checks that @p owner reported to `node` with @p checks; none removes them.
Status setChecks(HyphaNode* node, uint64_t owner, const std::vector<CheckText>& checks);

}  // namespace hypha::backend
