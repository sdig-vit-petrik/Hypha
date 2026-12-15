#pragma once

/// @file
/// testing::Bus: a session handle for a test. It feeds and watches the node under test with
/// plain publishers, subscribers and timers, and runs its WaitSet on the calling thread. A
/// production node does none of this: its ports are members of hypha::Node.

#include "hypha/hypha_ffi.h"

#if !defined(HYPHA_FEATURE_TESTING)
#    error "hypha/testing/bus.h: a vehicle build (HYPHA_VEHICLE) has no testing::Bus"
#endif

#include "hypha/backend/session.h"
#include "hypha/backend/timer.h"
#include "hypha/callback.h"
#include "hypha/options.h"
#include "hypha/run_result.h"
#include "hypha/status.h"
#include "hypha/testing/publisher.h"
#include "hypha/testing/raw_api.h"
#include "hypha/testing/subscriber.h"
#include "hypha/topic.h"
#include "hypha_base/clock.h"

#include <atomic>
#include <expected>
#include <functional>
#include <new>
#include <optional>
#include <stdexcept>
#include <string>
#include <vector>

namespace hypha::testing {

/// A periodic callback on framework time (Bus::timer). Copies share one timer, which
/// stops when the last copy goes. To pause it, drop every copy and create it again, or
/// skip the work in the callback.
class Timer
{
  public:
    Timer() = default;
    explicit Timer(backend::TimerHandle handle);

    bool isValid() const;

    /// @return Periods this timer never fired in, because a callback or the run
    ///         loop ran longer than one period.
    uint64_t missedCount() const;

  private:
    std::shared_ptr<backend::TimerHandle> held;
};

/// @brief A session handle that cleans up after itself: constructing one joins the bus,
///        destroying one leaves it. A test feeds and watches the node under test with it.
///
/// @code
/// hypha::testing::Bus bus("my_test");
/// auto in = bus.subscribe<Scan>(hypha::Topic{"/scan"}, onScan);
/// bus.runFor(hypha::Duration::fromSeconds(0.1));
/// @endcode
///
/// Every Bus and every node run by runNode() of a process shares one session, which the last
/// of them leaves when it is destroyed, whatever order they were made in (#97). A
/// default-constructed Bus joins nothing and does not count. A Publisher of a session that has
/// left sends nothing: publish() returns false with lastPublishStatus() InvalidState.
class Bus
{
  public:
    /// A handle that joins no session; its members use the process session when one exists.
    /// Create a named Bus first: without a session `advertise` and `subscribe` throw
    /// `InvalidState: no session exists`.
    Bus() = default;

    /// Leaves the bus when this is the last place that joined the session. Leaving destroys
    /// every cycle of the session; its publishers then refuse to send.
    ~Bus() = default;

    Bus(const Bus&) = delete;
    Bus& operator=(const Bus&) = delete;
    Bus(Bus&&) = delete;
    Bus& operator=(Bus&&) = delete;

    explicit Bus(const std::string& name) : lease_(name, std::string{})
    {
    }

    /// A name is `[a-z][a-z0-9_]`, at most 64 characters; the `node.name` key of
    /// @p parameterFile overrides it. A second Bus joins the session, keeps the first
    /// name and shares the process configuration: a process reads one parameter file, so
    /// the second Bus names no file or the first one's file, and any other file is
    /// refused.
    /// @throws StatusError when the session cannot be joined; for another parameter
    ///         file than the process holds it names both files.
    Bus(const std::string& name, const std::string& parameterFile) : lease_(name, parameterFile)
    {
    }

    /// @brief A publisher on the topic of `[ports.outputs.<port>]`. Options: optionalTopic,
    ///        latched, maxPayloadDynamic(). With optionalTopic a table without a
    ///        topic gives a disabled publisher. Create endpoints before run().
    /// @throws ConfigError when its port table is missing or refused; StatusError for any
    ///         other refusal.
    template <typename M, PublisherOption... Options>
    [[nodiscard]] Publisher<M> advertise(std::string port, Options... options)
    {
        const detail::EndpointSettings settings =
            detail::settingsOf<detail::EndpointSettings>(options...);
        return Publisher<M>(
            detail::TopicSource::ofPort(std::move(port), true, settings.optionalTopic), settings
        );
    }

    /// @brief A publisher on a topic that code fixes: `advertise<M>(hypha::Topic{"/tf"})`.
    ///        Options: latched, maxPayloadDynamic().
    /// @throws StatusError when the library refuses it.
    template <typename M, PublisherOption... Options>
        requires(detail::FixedTopicOption<Options> && ...)
    [[nodiscard]] Publisher<M> advertise(Topic topic, Options... options)
    {
        return Publisher<M>(
            detail::TopicSource::ofLiteral(std::move(topic)),
            detail::settingsOf<detail::EndpointSettings>(options...)
        );
    }

    /// @brief A subscriber on the topic of `[ports.inputs.<port>]`. The run calls
    ///        @p callback for each sample. Options: optionalTopic, queueSize(). With optionalTopic
    ///        a table without a topic gives a disabled subscriber. Create endpoints before run().
    /// @throws ConfigError when its port table is missing or refused; StatusError for any
    ///         other refusal.
    template <typename M, SubscriberOption... Options>
    [[nodiscard]] Subscriber<M>
    subscribe(std::string port, typename Subscriber<M>::Callback callback = {}, Options... options)
    {
        const detail::EndpointSettings settings =
            detail::settingsOf<detail::EndpointSettings>(options...);
        return Subscriber<M>(
            detail::TopicSource::ofPort(std::move(port), false, settings.optionalTopic),
            std::move(callback),
            settings.queueSize
        );
    }

    /// @brief A subscriber on a topic, or a wildcard pattern, that code fixes. Option:
    ///        queueSize().
    /// @throws StatusError when the library refuses it.
    template <typename M, SubscriberOption... Options>
        requires(detail::FixedTopicOption<Options> && ...)
    [[nodiscard]] Subscriber<M>
    subscribe(Topic topic, typename Subscriber<M>::Callback callback = {}, Options... options)
    {
        const detail::EndpointSettings settings =
            detail::settingsOf<detail::EndpointSettings>(options...);
        return Subscriber<M>(
            detail::TopicSource::ofLiteral(std::move(topic)),
            std::move(callback),
            settings.queueSize
        );
    }

    /// @brief Run `callback` every `period` of framework time; the first call comes one
    ///        period after the timer starts. Create timers before run(), or from a callback
    ///        of the run: such a timer joins at the next work item.
    /// @throws StatusError when the timer is refused: a period that is not
    ///         positive (InvalidArgument), no session, or another thread during a run
    ///         (InvalidState).
    [[nodiscard]] Timer timer(Duration period, std::function<void()> callback);

    /// @brief Run the callbacks of this session on the calling thread until it stops.
    ///
    /// A subscription or timer created from a callback joins at the next work item.
    ///
    /// @return The outcome of both the call and the run; check ok().
    [[nodiscard]] RunResult run();

    /// @brief Run the callbacks of this session for at most @p limit, then return.
    /// A limit of zero or less is refused with InvalidArgument. Each call sets the wait set
    /// up again, at a cost per registration (cpp-api/nodes.md §2.3): keep slices at 10 ms or more.
    [[nodiscard]] RunResult runFor(Duration limit);

  private:
    backend::SessionLease lease_;
};

}  // namespace hypha::testing
