#pragma once

/// @file
/// testing::Subscriber: the typed subscriber of a testing::Bus, which the session's WaitSet
/// drives. A node reads its inputs through Latest and Arrivals ports.

#include "hypha/hypha_ffi.h"

#if !defined(HYPHA_FEATURE_TESTING)
#    error "hypha/testing/subscriber.h: a vehicle build (HYPHA_VEHICLE) has no testing::Bus"
#endif

#include "hypha/backend/config_readers.h"
#include "hypha/backend/endpoint_factory.h"
#include "hypha/backend/introspection.h"
#include "hypha/backend/ros1_codec.h"
#include "hypha/backend/session.h"
#include "hypha/backend/subscriber_handle.h"
#include "hypha/backend/text_readers.h"
#include "hypha/backend/typed.h"
#include "hypha/hypha_ffi.h"
#include "hypha/options.h"
#include "hypha/status.h"
#include "hypha/testing/raw.h"
#include "hypha/topic.h"
#include "hypha_base/clock.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <functional>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <vector>

namespace hypha::backend {

/// @brief Typed subscribe: decodes a RawSample, then calls @p callback. A payload that
///        does not deserialize is dropped and logged at a bounded rate.
template <typename M>
struct TypedSampleHandler
{
    /// Receives the message and the transport send time of its frame.
    std::function<void(const typename MessageTraits<M>::ConstPtr&, uint64_t)> callback;
    std::shared_ptr<hypha::detail::RecurringFault>                            undecodable;

    void operator()(const hypha::testing::RawSample& sample) const
    {
        std::shared_ptr<M> decoded = std::make_shared<M>();
        if (!codec::decode(sample.bytes.data(), sample.bytes.size(), *decoded)) {
            this->undecodable->note(
                "dropping a sample on '" + std::string(sample.topic)
                + "': payload failed to deserialize as " + codec::dataType<M>()
            );
            return;
        }
        this->callback(std::move(decoded), static_cast<uint64_t>(sample.transportSent.nanos()));
    }
};

/// Views of the sample in place: the callback reads the slot, and a copy it still holds at
/// the return owns a copy of the bytes, which is logged.
template <typename M>
struct TypedSampleHandler<View<M>>
{
    std::function<void(const ViewPtr<M>&, uint64_t)> callback;
    std::shared_ptr<hypha::detail::RecurringFault>   undecodable;
    std::shared_ptr<hypha::detail::RecurringFault>   copied =
        std::make_shared<hypha::detail::RecurringFault>();

    void operator()(const hypha::testing::RawSample& sample) const
    {
        ViewPtr<M> view =
            hypha::detail::ViewAccess<M>::lend(sample.bytes.data(), sample.bytes.size());
        if (!view) {
            this->undecodable->note(
                "dropping a sample on '" + std::string(sample.topic)
                + "': payload failed to deserialize as " + codec::dataType<M>()
            );
            return;
        }
        try {
            this->callback(view, static_cast<uint64_t>(sample.transportSent.nanos()));
        } catch (...) {
            this->settle(view, sample);
            throw;
        }
        this->settle(view, sample);
    }

    void settle(ViewPtr<M>& view, const hypha::testing::RawSample& sample) const
    {
        if (hypha::detail::ViewAccess<M>::release(view)) {
            this->copied->note(
                "a view of '" + std::string(sample.topic)
                + "' outlived its callback; its bytes were copied (keep a message with "
                  "hypha::toMessage(view))"
            );
        }
    }
};

template <typename M>
std::expected<SubscriberHandle, Status> subscribeMessages(
    const std::string&                                                        topic,
    const HyphaSubscriberOptions&                                             options,
    std::function<void(const typename MessageTraits<M>::ConstPtr&, uint64_t)> callback
)
{
    TypedSampleHandler<M> handler{
        std::move(callback), std::make_shared<hypha::detail::RecurringFault>()
    };
    return hypha::backend::attachSubscription(
        topic,
        std::move(handler),
        std::string(codec::dataType<M>()),
        codec::md5Sum<M>(),
        codec::definition<M>(),
        options
    );
}

}  // namespace hypha::backend

namespace hypha::testing {

/// @brief Owning pointer to a received message.
template <typename M>
using MessagePtr = typename backend::MessageTraits<M>::ConstPtr;

class Bus;

/// @brief Typed subscriber that the session's WaitSet drives. Bus::subscribe() creates one.
///
/// The run delivers every sample to the callback; a callback that wants the newest value
/// stores it. It reads the stream of M's MD5 on the topic: a topic carries one stream
/// for each type, and each version of a type, so the frames of another type never reach it.
/// Without a publisher of M after 5 s it logs a warning that names the types published
/// on the topic instead.
///
/// A topic with `*` is a pattern: `*` is a whole segment (`/a/*`), `**` only the last
/// one (`/a/**`). It reads the topics that match when it is created, and those created later, which
/// it joins at a receive after the registry changed.
template <typename M>
class Subscriber
{
  public:
    using ConstPtr = typename backend::MessageTraits<M>::ConstPtr;
    using Callback = std::function<void(const ConstPtr&)>;

  private:
    struct State;

    struct MessageForwarder
    {
        std::shared_ptr<State> state;

        void operator()(const ConstPtr& message, uint64_t /*transportSentNanos*/) const
        {
            if (this->state && this->state->userCallback) {
                this->state->userCallback(message);
            }
        }
    };

  public:
    /// @brief A disabled subscriber: it never delivers.
    Subscriber() : shared(std::make_shared<State>())
    {
    }

    /// @brief False for an optionalTopic port whose table sets no topic.
    bool enabled() const
    {
        return this->shared->connected;
    }

    std::string topic() const
    {
        return this->shared->topicName;
    }

    /// @brief Frames this subscriber lost before it read them, a queue overflow among them.
    ///        Any thread may read it while the node runs.
    /// @throws std::runtime_error when the library refuses the read.
    uint64_t missingSequences() const
    {
        return this->state().loss.sequence;
    }

    /// @brief The state of this subscriber: its losses by cause and the counters of its
    ///        transport. Any thread may read it while the node runs. All zero for a disabled
    ///        subscriber.
    /// @throws std::runtime_error when the library refuses the read.
    InputState state() const
    {
        return this->handle ? this->handle->state() : InputState{};
    }

  private:
    friend class Bus;

    /// @throws ConfigError when its port table is missing or refused; StatusError for any
    ///         other refusal.
    Subscriber(const detail::TopicSource& source, Callback callback, std::size_t queueSize)
        : shared(std::make_shared<State>())
    {
        const std::string topic = source.resolveOrThrow();
        this->shared->userCallback = std::move(callback);
        if (topic.empty()) {
            return;
        }
        const bool isPattern = topic.find('*') != std::string::npos;
        if (!isPattern) {
            require(validateTopicName(topic), source.describe());
        }
        this->shared->topicName = topic;
        this->handle = std::make_shared<backend::SubscriberHandle>(require(
            backend::subscribeMessages<M>(
                topic, backend::subscriberOptions(queueSize), MessageForwarder{this->shared}
            ),
            source.describe()
        ));
        this->shared->connected = true;
        const std::expected<std::string, Status> resolved =
            backend::readSubscriberTopic(this->handle->rawSubscriber());
        if (resolved) {
            this->shared->topicName = *resolved;
        }
    }

    /// The callback never changes after attach, so the run calls it without a lock.
    struct State
    {
        std::string topicName;
        Callback    userCallback;
        bool        connected{false};
    };

    std::shared_ptr<State>                     shared;
    std::shared_ptr<backend::SubscriberHandle> handle;
};

}  // namespace hypha::testing
