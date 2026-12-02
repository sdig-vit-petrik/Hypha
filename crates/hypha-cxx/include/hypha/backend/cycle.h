#pragma once

/// @file
/// The cycle calls of the C ABI that add ownership or conversion. Public headers call the
/// other cycle functions of the C ABI directly.

#include "hypha/backend/handles.h"
#include "hypha/hypha_ffi.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <optional>
#include <string>
#include <string_view>
#include <utility>

namespace hypha::backend {

/// @brief Create a cycle on @p waitset, which owns it. The C ABI releases @p context with
///        @p release when the cycle is destroyed; a refused create leaves it to the caller.
inline std::expected<HyphaCycle*, ::HyphaStatus> createCycle(
    HyphaWaitSet*       waitset,
    std::string_view    name,
    uint64_t            periodNanos,
    HyphaCycleStep      step,
    void*               context,
    HyphaContextRelease release
)
{
    HyphaCycle*         created = nullptr;
    const ::HyphaStatus status = hypha_cycle_create(
        waitset, name.data(), name.size(), periodNanos, step, context, release, &created
    );
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(status);
    }
    return created;
}

/// @brief A managed source over @p subscriber, which the source takes; a refused
///        create destroys it. A null @p subscriber makes a disabled source.
inline std::expected<UniqueInputSource, ::HyphaStatus>
createInputSource(HyphaWaitSet* waitset, HyphaSubscriber* subscriber)
{
    HyphaInputSource*   created = nullptr;
    const ::HyphaStatus status = hypha_input_source_create(waitset, subscriber, &created);
    if (status != HYPHA_STATUS_OK) {
        if (subscriber != nullptr) {
            hypha_subscriber_destroy(subscriber);
        }
        return std::unexpected(status);
    }
    return UniqueInputSource(created);
}

/// @brief Bind a publisher as an output of @p cycle. The endpoint is taken in every
///        case: the cycle owns it on success, and a refused bind destroys it.
inline ::HyphaStatus cycleBindOutput(
    HyphaCycle* cycle, HyphaPublisher* endpoint, uint32_t maxMessagesPerStep, uint32_t* outIndex
)
{
    const ::HyphaStatus bound =
        hypha_cycle_bind_output(cycle, endpoint, maxMessagesPerStep, outIndex);
    if (bound != HYPHA_STATUS_OK) {
        hypha_publisher_destroy(endpoint);
    }
    return bound;
}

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
    /// Zero without a silence limit.
    int64_t     silenceNanos{0};
    std::string detail;
};

inline ::HyphaStatus bindInputSupervisionOnce(
    const InputSupervisionRequest& request,
    HyphaInputSupervisionResult*   out,
    char*                          detail,
    size_t                         capacity,
    size_t*                        detailLength
)
{
    HyphaInputSupervisionRequest raw{};
    raw.node = request.node;
    raw.name = request.name.data();
    raw.name_len = request.name.size();
    raw.unsupervised = request.unsupervised;
    raw.check_stagnation = request.checkStagnation;
    raw.takes_topic = request.takesTopic;
    return hypha_cycle_bind_input_supervision(
        request.cycle, request.index, &raw, out, detail, capacity, detailLength
    );
}

/// @brief Check, read and attach the limits of one input.
inline InputSupervisionResult bindInputSupervision(const InputSupervisionRequest& request)
{
    HyphaInputSupervisionResult attached{};
    std::string                 detail(256, '\0');
    size_t                      detailLength = 0;
    ::HyphaStatus               status =
        bindInputSupervisionOnce(request, &attached, detail.data(), detail.size(), &detailLength);
    const bool needsMoreRoom = status == HYPHA_STATUS_TOO_LARGE;
    if (needsMoreRoom) {
        detail.resize(detailLength);
        status = bindInputSupervisionOnce(
            request, &attached, detail.data(), detail.size(), &detailLength
        );
    }
    detail.resize(detailLength);
    InputSupervisionResult result;
    result.status = status;
    result.attached = attached.attached != 0;
    result.silenceNanos = attached.limits.silence_nanos;
    result.detail = std::move(detail);
    return result;
}

}  // namespace hypha::backend
