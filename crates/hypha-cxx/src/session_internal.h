#pragma once

/// @file
/// Private process session state and the WaitSet run loop compiled into libhypha_cxx.

#include "hypha/backend/cycle.h"
#include "hypha/backend/handles.h"
#include "hypha/detail/report.h"
#include "hypha/hypha_ffi.h"
#include "hypha/raw.h"
#include "hypha/status.h"

#include <atomic>
#include <cstdint>
#include <functional>
#include <memory>
#include <mutex>
#include <string>
#include <unordered_map>

namespace hypha::backend::ffi {

/// One subscription's state, registered with the executor.
struct Subscription
{
    std::string                                  pattern;
    std::function<void(const hypha::RawSample&)> callback;
    hypha::detail::RecurringFault                notAFrame;
    hypha::detail::RecurringFault                callbackFailures;
    std::atomic<bool>                            active{true};
    uint64_t                                     executorId{0};
    /// The session this registration belongs to; ids restart with each WaitSet.
    uint64_t generation{0};
    /// Declared last, so it is released before the callback it outlives.
    UniqueSubscriber subscriber;
};

using SubscriptionPtr = std::shared_ptr<Subscription>;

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

/// What serves the step items of one cycle, and the handle of a cycle whose destroy a running
/// WaitSet refused: the session frees it when it ends.
struct CycleEntry
{
    hypha::backend::CycleStepRunner run;
    HyphaCycle*                     undestroyed{nullptr};
};

/// The handler of each attachment, by its id: the run looks one up for each work item. Ids
/// restart with each WaitSet, so the end of a session clears them. The lock is held across an
/// attach and its insert, so a run never hands out an item whose handler is not there yet.
struct Handlers
{
    std::mutex                                    mutex;
    std::unordered_map<uint64_t, SubscriptionPtr> subscriptions;
    std::unordered_map<uint64_t, TimerPtr>        timers;
    /// The runner of each cycle, by its id; a handle whose destroy was refused waits with it.
    std::unordered_map<uint64_t, CycleEntry> cycles;
};

/// Everything one process holds. The node's WaitSet owns the cycles.
struct Session
{
    std::mutex   mutex;
    HyphaNode*   node{nullptr};
    HyphaConfig* config{nullptr};
    std::string  name;
    std::string  parameterFile;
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
hypha::RunResult pullRun(HyphaWaitSet* waitset, uint64_t limitNanos);

}  // namespace hypha::backend::ffi
