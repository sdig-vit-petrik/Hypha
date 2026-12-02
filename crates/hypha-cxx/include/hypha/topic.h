#pragma once

/// @file
/// How an endpoint names its topic: a bare string names a port table of the parameter
/// file, `hypha::Topic{"/tf"}` a literal.

#include "hypha/backend/config_readers.h"
#include "hypha/backend/session.h"
#include "hypha/raw.h"
#include "hypha/status.h"
#include "hypha_base/clock.h"

#include <cstdint>
#include <expected>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>

namespace hypha {

/// @brief Check that a topic is a canonical public name, such as `/node/example`.
/// @return Ok, or InvalidTopic for a name the transport would refuse.
Status validateTopicName(std::string_view topic);

/// @brief A topic that code fixes, such as `hypha::Topic{"/tf"}` or `hypha::Topic{"~/state"}`.
///        `~/x` is `/<node>/x`, here and in a port table; `~` and `~x` are InvalidTopic.
struct Topic
{
    std::string name;
};

namespace detail {

/// @brief Where an endpoint takes its topic from: a literal, or a port table.
struct TopicSource
{
    std::string literal;
    std::string paramName;
    bool        paramOptional{false};
    bool        paramIsOutput{false};

    static TopicSource ofLiteral(Topic topic)
    {
        TopicSource source;
        source.literal = std::move(topic.name);
        return source;
    }

    static TopicSource ofPort(std::string name, bool isOutput, bool optional)
    {
        TopicSource source;
        source.paramName = std::move(name);
        source.paramIsOutput = isOutput;
        source.paramOptional = optional;
        return source;
    }

    bool fromParam() const
    {
        return !this->paramName.empty();
    }

    /// @brief True when an input's topic is a subscription pattern (`/*/state`), read from
    ///        the literal or the port table's text; it needs no node, so a port asks it at
    ///        construction (#359). An output never names a pattern.
    bool namesPattern() const;

    /// @brief What a failure names: `ports.outputs.<name>` or the literal topic.
    std::string describe() const;

    /// @throws ConfigError for a port table, std::runtime_error for a literal topic, when no
    ///         session exists: a handle that joins none (`hypha::Node()`) opens no endpoint
    ///         before a named Node has been created.
    void requireSession() const;

    /// @return The topic; empty for a disabled port. InvalidArgument for an empty literal.
    std::expected<std::string, Status> resolve() const;

    /// @return The topic; empty for a disabled port.
    /// @throws ConfigError when a port table is missing or refused: a restart cannot fix it.
    ///         std::runtime_error for a literal topic that is refused. Both when no session
    ///         exists (requireSession()).
    std::string resolveOrThrow() const;
};

}  // namespace detail

}  // namespace hypha
