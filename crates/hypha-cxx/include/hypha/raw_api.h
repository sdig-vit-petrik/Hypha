#pragma once

/// @file
/// The raw subscriber of one stream (subscribeRawOfType), listNodes() and listTopics(). The raw
/// publisher is in hypha/raw_publisher.h.

#include "hypha/backend/endpoint_factory.h"
#include "hypha/backend/introspection.h"
#include "hypha/backend/session.h"
#include "hypha/backend/subscriber_handle.h"
#include "hypha/introspection.h"
#include "hypha/options.h"
#include "hypha/raw.h"
#include "hypha/status.h"
#include "hypha/topic.h"

#include <expected>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <utility>
#include <vector>

namespace hypha {

/// @brief The type a raw endpoint carries: its name, its MD5 and its definition text.
struct RawType
{
    std::string dataType;
    std::string md5;
    std::string definition{};
};

/// @brief Receives the samples of one stream as `RawSample`s.
class RawSubscriber
{
  public:
    RawSubscriber() = default;

    explicit RawSubscriber(backend::RawSubscriberHandle handle)
        : held(std::make_shared<backend::RawSubscriberHandle>(std::move(handle)))
    {
    }

    bool isValid() const
    {
        return this->held && this->held->isValid();
    }

    /// @brief Frames this subscriber lost before it read them, as
    ///        Subscriber::missingSequences(). Zero for a default-constructed subscriber.
    /// @throws std::runtime_error when the library refuses the read.
    uint64_t missingSequences() const
    {
        return this->state().loss.sequence;
    }

    /// @brief The state of this subscriber, as Subscriber::state(). All zero for a
    ///        default-constructed subscriber.
    /// @throws std::runtime_error when the library refuses the read.
    InputState state() const
    {
        return this->held ? this->held->state() : InputState{};
    }

  private:
    std::shared_ptr<backend::RawSubscriberHandle> held;
};

/// @brief Subscribe to the stream of @p type on @p topic, as raw bytes, with a queue of
///        @p depth samples: 1 to 256, zero for the library's default of 32.
///
/// A topic carries one stream for each MD5, so the subscriber reads the messages of
/// `type.md5` alone; `type.definition` may be empty. The subscriber may come before the
/// topic's publishers: it opens the stream.
/// @return The subscriber, or the refusal: InvalidState before a Node exists,
///         InvalidArgument for a depth above 256, ResourceLimit when the topic holds its 64
///         subscribers.
inline std::expected<RawSubscriber, Status> subscribeRawOfType(
    const std::string&                           topic,
    const RawType&                               type,
    std::function<void(const hypha::RawSample&)> callback,
    size_t                                       depth = 0
)
{
    std::expected<backend::SubscriberHandle, Status> attached = backend::attachSubscription(
        topic,
        std::move(callback),
        type.dataType,
        type.md5,
        type.definition,
        backend::subscriberOptions(depth)
    );
    if (!attached) {
        return std::unexpected(attached.error());
    }
    return RawSubscriber(std::move(*attached));
}

#if defined(HYPHA_FEATURE_GRAPH)
/// @return Every process the node registry knows about, alive or dead.
inline std::vector<NodeInfo> listNodes()
{
    return backend::listNodes();
}

/// @return Every stream of the domain with its publishers and subscribers outside this
///         process's node, or the status that refused the listing (Backend: the services
///         cannot be read). Its own ports are not counted, but its streams are listed.
/// @throws std::runtime_error before a Node exists.
inline std::expected<std::vector<TopicInfo>, Status> listTopics()
{
    HyphaNode* node = backend::nodeHandle();
    if (node == nullptr) {
        throw std::runtime_error("hypha: listTopics() before a Node exists");
    }
    return backend::listTopics(node);
}
#endif

}  // namespace hypha
