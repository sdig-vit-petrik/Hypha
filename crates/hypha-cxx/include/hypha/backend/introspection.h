#pragma once

#include "hypha/hypha_ffi.h"
#include "hypha/raw.h"
#include "hypha/status.h"

#include <cstdint>
#include <expected>
#include <string>
#include <string_view>
#include <vector>

namespace hypha::backend {

#if defined(HYPHA_FEATURE_GRAPH)
std::vector<hypha::NodeInfo> listNodes();

/// Every stream of the domain, with its publishers and subscribers outside `node`.
std::expected<std::vector<hypha::TopicInfo>, Status> listTopics(HyphaNode* node);
#endif

/// The encoded NodeState of `node`, judged now.
std::expected<std::vector<uint8_t>, Status> readNodeState(HyphaNode* node);

/// Report the state a step returned (`hypha_step_set_state`): @p level is a State::Level.
::HyphaStatus setStepState(HyphaStep step, uint8_t level, std::string_view reason) noexcept;

/// Set the state of `node`, which has no cycle (`hypha_node_set_state`).
Status setNodeState(HyphaNode* node, uint8_t level, std::string_view reason);

/// Declare one check of `node` (`hypha_node_check_declare`): @p freshness 0 every step of
/// @p cycle, 1 silence of @p silenceNanos, 2 holds. The id names it to setCheck().
std::expected<uint32_t, Status> declareCheck(
    HyphaNode*       node,
    std::string_view name,
    std::string_view description,
    uint8_t          freshness,
    std::string_view cycle,
    int64_t          silenceNanos
);

/// Set the check @p id of `node` to @p level (0 OK, 1 WARN, 2 ERROR) with @p message.
Status setCheck(HyphaNode* node, uint32_t id, uint8_t level, std::string_view message);

/// The owner of the check @p id of `node` is gone: the check is STALE from now on.
Status releaseCheck(HyphaNode* node, uint32_t id);

}  // namespace hypha::backend
