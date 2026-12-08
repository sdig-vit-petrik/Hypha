#pragma once

/// @file
/// Private process session state and WaitSet callback trampolines compiled into libhypha_cxx.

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
    /// The registration's own reference, so a refused detach keeps the state alive.
    std::shared_ptr<TimerState> attachmentRef;
};

using TimerPtr = std::shared_ptr<TimerState>;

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

Session&            session();
void                releaseSubscription(void* context) noexcept;
HyphaCallbackResult deliver(const HyphaDelivery* delivery, void* userData) noexcept;
void                releaseTimerAttachment(void* userData) noexcept;
HyphaCallbackResult fireTimer(uint64_t missedPeriods, void* userData) noexcept;

}  // namespace hypha::backend::ffi
