#pragma once

/// @file
/// The managed input source behind a cycle input port. Internal.

#include "hypha/backend/cycle.h"
#include "hypha/hypha_ffi.h"
#include "hypha/qos.h"
#include "hypha/topic.h"

#include <cstdint>

namespace hypha::detail {

/// @brief An input source that drains a subscriber into a cycle, or a disabled one,
///        which has no subscriber and never receives a sample.
struct InputSource
{
    backend::UniqueInputSource handle;
    bool                       disabled{false};

    bool valid() const
    {
        return static_cast<bool>(this->handle);
    }

    /// @brief True for a source that reads a topic.
    bool enabled() const
    {
        return this->valid() && !this->disabled;
    }

    HyphaInputSource* native() const
    {
        return this->handle.get();
    }
};

/// @brief The topic of one input port and the source that reads it. The first bind of the port
///        opens the source.
struct SourceSlot
{
    TopicSource topic;
    InputSource source;
    Qos         policy{};
};

/// @brief The identity of the messages of a port: its ROS type name, definition hash and text.
struct MessageType
{
    const char* dataType;
    const char* md5;
    const char* definition;
};

/// @brief Open the source of @p slot for messages of @p type, unless it is open: a restart keeps
///        it. A topic that is an empty string gives a disabled source. @p tableRefused is set
///        when the `topic` of the port's table is refused, which a restart cannot fix.
::HyphaStatus
ensureSource(SourceSlot& slot, uint32_t depth, const MessageType& type, bool& tableRefused);

}  // namespace hypha::detail
