#pragma once

/// @file
/// The raw subscriber of one stream (subscribeRawOfType) of a testing::Bus. The raw publisher
/// is in hypha/testing/raw_publisher.h.

#include "hypha/hypha_ffi.h"

#if !defined(HYPHA_FEATURE_TESTING)
#    error "hypha/testing/raw_api.h: a vehicle build (HYPHA_VEHICLE) has no testing::Bus"
#endif

#include "hypha/backend/endpoint_factory.h"
#include "hypha/backend/session.h"
#include "hypha/backend/subscriber_handle.h"
#include "hypha/options.h"
#include "hypha/status.h"
#include "hypha/testing/raw.h"
#include "hypha/topic.h"

#include <expected>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <utility>

namespace hypha::testing {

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
/// @return The subscriber, or the refusal: InvalidState before a session exists,
///         InvalidArgument for a depth above 256, ResourceLimit when the topic holds its 64
///         subscribers.
inline std::expected<RawSubscriber, Status> subscribeRawOfType(
    const std::string&                    topic,
    const RawType&                        type,
    std::function<void(const RawSample&)> callback,
    size_t                                depth = 0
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

}  // namespace hypha::testing
