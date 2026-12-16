#pragma once

/// @file
/// The cycle calls of the C ABI that add ownership or conversion. Public headers call the
/// other cycle functions of the C ABI directly.

#include "hypha/backend/handles.h"
#include "hypha/hypha_ffi.h"
#include "hypha/input_state.h"
#include "hypha_base/bridge.h"

#include <cstdint>
#include <expected>
#include <functional>
#include <string>
#include <string_view>
#include <vector>

namespace hypha::backend {

/// @brief Create a cycle on @p waitset. The caller owns the handle and frees it with
///        hypha_cycle_destroy. @p id receives the id of the cycle, which its step items carry.
std::expected<HyphaCycle*, ::HyphaStatus>
createCycle(bridge::WaitSet& waitset, std::string_view name, uint64_t periodNanos, uint64_t& id);

/// @brief The runner of a cycle: it serves one step item, named by the step token, at the time
///        of the step. The status is what the item is given back with.
using CycleStepRunner = std::function<::HyphaStatus(HyphaStep, const bridge::CycleTime&)>;

/// @brief Hand the step items of cycle @p id to @p run, until unregisterCycle().
void registerCycle(uint64_t id, CycleStepRunner run);

/// @brief Stop serving cycle @p id.
void unregisterCycle(uint64_t id);

/// @brief A managed source over @p subscriber, which the source takes; a refused
///        create destroys it. A null @p subscriber makes a disabled source.
std::expected<UniqueInputSource, ::HyphaStatus>
createInputSource(bridge::WaitSet& waitset, HyphaSubscriber* subscriber);

/// @brief Bind a publisher as an output of @p cycle. The endpoint is taken in every case.
::HyphaStatus cycleBindOutput(
    HyphaCycle* cycle, HyphaPublisher* endpoint, uint32_t maxMessagesPerStep, uint32_t* outIndex
);

/// @brief One input's state as the C ABI reports it, in the SDK's types. An input that has not
///        captured yet has the default capture.
hypha::InputState toInputState(const HyphaInputState& raw);

/// @brief The state of a cycle as of its last finished step.
struct CycleStateRead
{
    HyphaCycleHealth               health{};
    std::vector<hypha::InputState> inputs;  ///< One per binding, in binding order.
};

/// @brief Read the state of @p cycle: the count of its inputs first, then the inputs.
std::expected<CycleStateRead, ::HyphaStatus> readCycleState(const HyphaCycle* cycle);

/// @brief The arguments of one input's supervision binding, as the C ABI takes them.
struct InputSupervisionRequest
{
    HyphaCycle*      cycle{nullptr};
    uint32_t         index{0};
    const HyphaNode* node{nullptr};
    std::string_view name;
    uint8_t          unsupervised{0};
    uint8_t          checkStagnation{0};
    uint8_t          takesTopic{0};
};

/// @brief The outcome of an input's supervision binding; `detail` is set also on refusal.
struct InputSupervisionResult
{
    ::HyphaStatus status{HYPHA_STATUS_OK};
    bool          attached{false};
    int64_t       silenceNanos{0};
    std::string   detail;
};

/// @brief Check, read and attach the limits of one input.
InputSupervisionResult bindInputSupervision(const InputSupervisionRequest& request);

}  // namespace hypha::backend
