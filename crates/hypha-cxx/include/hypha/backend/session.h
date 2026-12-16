#pragma once

/// @file
/// The session: the process node, its default WaitSet and the run loop.

#include "hypha/backend/abi.h"
#include "hypha/backend/text_readers.h"
#include "hypha/hypha_ffi.h"
#include "hypha/run_result.h"
#include "hypha/status.h"
#include "hypha_base/clock.h"

#include <cstdint>
#include <optional>
#include <string>

namespace hypha::backend {

/// @brief Why @p requested cannot join the parameter configuration that the process holds
///        in @p held, or nullopt when it can.
std::optional<std::string>
parameterFileConflict(const std::string& requested, const std::string& held);

/// @brief One joined place in the process's session: the constructor joins, the destructor
///        leaves, and the last place to leave ends the session, whatever order they were made
///        in (#97). A default-constructed lease joins nothing.
class SessionLease
{
  public:
    SessionLease() = default;

    /// A name is `[a-z][a-z0-9_]`, at most 64 characters; the `node.name` key of
    /// @p parameterFile overrides it. A second lease keeps the first name and shares the
    /// process configuration: it names no parameter file or the first one, and any other file is
    /// refused.
    /// @throws StatusError when the session cannot be joined.
    SessionLease(const std::string& name, const std::string& parameterFile);

    SessionLease(const SessionLease&) = delete;
    SessionLease& operator=(const SessionLease&) = delete;
    SessionLease(SessionLease&&) = delete;
    SessionLease& operator=(SessionLease&&) = delete;
    ~SessionLease();

  private:
    bool joined_{false};
};

/// @brief Join the process's session: create its node, or share the node that exists.
Status init(
    const std::string& nodeName,
    const std::string& parameterFile,
    bool*              created = nullptr,
    std::string*       refusal = nullptr
);

/// @brief Create the standalone configuration of the process, or share the one it holds.
Status initConfig(
    const std::string& parameterFile, bool* created = nullptr, std::string* refusal = nullptr
);

void shutdownConfig();

/// Leaves the bus, destroying every cycle.
void shutdown();

/// Give back one joined place; the last one leaves the bus (shutdown()).
void leave();

/// The number of sessions this process has released.
uint64_t sessionGeneration();

bool        ok();
std::string nodeName();

/// The node this process joined the bus with, or null before the session exists. The bridge
/// calls take it.
bridge::Node* sessionNode();

/// The node as the C calls that have not moved to the bridge take it, or null before the
/// session exists. Step 7 of #939 removes it.
HyphaNode* nodeHandle();

/// The active parameter configuration: the node's configuration when the session exists,
/// else the standalone ConfigContext handle, or null.
const bridge::Config* configHandle();

/// The node's WaitSet, owned by the library; null before the session exists.
bridge::WaitSet* defaultWaitSet();

/// Runs the node's default WaitSet on the calling thread until it stops.
RunResult run();

/// Runs @p waitset for at most @p limit, then returns.
RunResult runWaitSetFor(bridge::WaitSet* waitset, Duration limit);

/// Runs the node's default WaitSet for at most `limit`, then returns.
RunResult runFor(Duration limit);

/// Asks the node's default WaitSet to return. Does nothing before the session exists.
void runStop();

/// Asks the node's default WaitSet to end its run as failed. Does nothing before the session
/// exists.
void runFail();

}  // namespace hypha::backend
