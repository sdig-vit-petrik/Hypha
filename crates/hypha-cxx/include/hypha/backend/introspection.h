#pragma once

#include "hypha/status.h"
#include "hypha_base/bridge.h"

#include <cstdint>
#include <expected>
#include <string>
#include <vector>

namespace hypha::backend {

/// The encoded NodeState of `node`, judged now.
std::expected<std::vector<uint8_t>, Status> readNodeState(const bridge::Node& node);

/// One check of the application as the node reports it: a name, the level of
/// `diagnostic_msgs/DiagnosticStatus` (0 OK, 1 WARN, 2 ERROR, 3 STALE) and a message.
struct CheckText
{
    std::string name;
    uint8_t     level = 0;
    std::string message;
};

/// Replace the checks that @p owner reported to `node` with @p checks; none removes them.
Status setChecks(const bridge::Node& node, uint64_t owner, const std::vector<CheckText>& checks);

}  // namespace hypha::backend
