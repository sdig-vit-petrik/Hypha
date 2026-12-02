#pragma once

/// @file
/// Member definitions of hypha::Input that keep cycle_input.h within its size; included
/// at the end of that header.

#include "hypha/cycle_input.h"

#include <algorithm>
#include <expected>
#include <string>

namespace hypha {

/// The first bind opens the source of the port; a restart keeps it.
template <typename M>
::HyphaStatus Input<M>::ensureSource()
{
    detail::SourceSlot<M>& slot = this->slot_;
    if (slot.source.valid()) {
        return HYPHA_STATUS_OK;
    }
    const std::expected<std::string, Status> resolved = slot.topic.resolve();
    if (!resolved) {
        // A bad `topic` in the port's table: a restart cannot fix it.
        this->tableRefused_ = true;
        return static_cast<::HyphaStatus>(resolved.error());
    }
    // Each topic queues at most maxDepth; a pattern's perStep may be larger (claimDepth).
    const uint32_t                             queue = std::min(this->depth_, slot.policy.maxDepth);
    std::expected<detail::InputSource, Status> opened = detail::openSource<M>(
        backend::defaultWaitSet(), *resolved, backend::declaredSubscriberOptions(slot.policy, queue)
    );
    if (!opened) {
        return static_cast<::HyphaStatus>(opened.error());
    }
    slot.source = std::move(*opened);
    return HYPHA_STATUS_OK;
}

}  // namespace hypha
