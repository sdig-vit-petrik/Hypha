#pragma once

/// @file
/// Private process session state and the WaitSet run loop compiled into libhypha_cxx.

#include "hypha/backend/cycle.h"
#include "hypha/backend/handles.h"
#include "hypha/detail/report.h"
#include "hypha/hypha_ffi.h"
#include "hypha/run_result.h"
#include "hypha/status.h"
#include "hypha_base/bridge.h"
#if defined(HYPHA_FEATURE_TESTING)
#    include "hypha/testing/raw.h"
#endif

#include <atomic>
#include <cstdint>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <utility>
#include <variant>

namespace hypha::backend::ffi {

#if defined(HYPHA_FEATURE_TESTING)
/// One subscription's state, registered with the executor: a testing::Bus subscriber.
struct Subscription
{
    std::string                                           pattern;
    std::function<void(const hypha::testing::RawSample&)> callback;
    hypha::detail::RecurringFault                         notAFrame;
    hypha::detail::RecurringFault                         callbackFailures;
    std::atomic<bool>                                     active{true};
    uint64_t                                              executorId{0};
    /// The session this registration belongs to; ids restart with each WaitSet.
    uint64_t generation{0};
    /// Declared last, so it is released before the callback it outlives.
    UniqueSubscriber subscriber;
};

using SubscriptionPtr = std::shared_ptr<Subscription>;
#endif

/// One timer, registered with the executor.
struct TimerState
{
    /// The missed periods the WaitSet reported, summed over every call.
    std::atomic<uint64_t>         missed{0};
    std::function<void()>         callback;
    hypha::detail::RecurringFault callbackFailures;
    std::atomic<bool>             active{true};
    uint64_t                      executorId{0};
    /// The session this registration belongs to; ids restart with each WaitSet.
    uint64_t generation{0};
};

using TimerPtr = std::shared_ptr<TimerState>;

/// What serves one kind of work item.
#if defined(HYPHA_FEATURE_TESTING)
using Handler = std::variant<SubscriptionPtr, TimerPtr, hypha::backend::CycleStepRunner>;
#else
using Handler = std::variant<TimerPtr, hypha::backend::CycleStepRunner>;
#endif

/// The handler of each registration, by the kind of its work items and the id they carry: the
/// attachment of a sample or a timer, the cycle of a step. The run looks one up for each work
/// item. Ids restart with each WaitSet, so the end of a session clears them. The lock is held
/// across an attach and its insert, so a run never hands out an item whose handler is not
/// there yet.
struct Handlers
{
    using Key = std::pair<bridge::WorkKind, uint64_t>;

    std::mutex             mutex;
    std::map<Key, Handler> byItem;

    /// The handler of kind `T` for items of @p kind with @p id, empty when none is registered.
    template <typename T>
    T find(bridge::WorkKind kind, uint64_t id)
    {
        const std::lock_guard<std::mutex> lock(this->mutex);
        const auto                        found = this->byItem.find(Key{kind, id});
        return found == this->byItem.end() ? T{} : std::get<T>(found->second);
    }
};

/// Everything one process holds. The node's WaitSet owns the cycles.
struct Session
{
    std::mutex                               mutex;
    std::optional<rust::Box<bridge::Node>>   node;
    std::optional<rust::Box<bridge::Config>> config;
    std::string                              name;
    std::string                              parameterFile;
    /// Counts the sessions this process has released; a cycle of an earlier one is dead.
    uint64_t generation{0};
    /// The Nodes that joined the current session; the last one to go leaves it (#97).
    uint64_t joined{0};
    bool     shuttingDown{false};
};

Session&  session();
Handlers& handlers();
/// Pull the work of a run of `waitset` and serve it, until the run ends; `limitNanos` is zero
/// for no limit.
hypha::RunResult pullRun(bridge::WaitSet& waitset, uint64_t limitNanos);

}  // namespace hypha::backend::ffi
