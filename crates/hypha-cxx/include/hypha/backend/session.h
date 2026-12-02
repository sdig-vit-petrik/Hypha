#pragma once

/// @file
/// The session: the process node, its default WaitSet and the run loop.

#include "hypha/backend/abi.h"
#include "hypha/backend/callbacks.h"
#include "hypha/backend/text_readers.h"
#include "hypha/hypha_ffi.h"
#include "hypha/raw.h"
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

/// Give back one joined Node; the last one leaves the bus (shutdown()).
void leave();

/// The number of sessions this process has released.
uint64_t sessionGeneration();

bool        ok();
std::string nodeName();

/// The node this process joined the bus with, or null before a Node exists.
HyphaNode* nodeHandle();

/// The active parameter configuration: the Node's configuration when a Node exists,
/// else the standalone ConfigContext handle, or null.
const HyphaConfig* configHandle();

/// The node's WaitSet, owned by the library; null before the session exists.
HyphaWaitSet* defaultWaitSet();

/// Runs the node's default WaitSet on the calling thread until it stops.
RunResult run();

/// Runs @p waitset for at most @p limit, then returns.
RunResult runWaitSetFor(HyphaWaitSet* waitset, Duration limit);

/// Runs the node's default WaitSet for at most `limit`, then returns.
RunResult runFor(Duration limit);

/// Asks the node's default WaitSet to return. Does nothing before a Node exists.
void runStop();

/// Asks the node's default WaitSet to end its run as failed. Does nothing before a Node exists.
void runFail();

}  // namespace hypha::backend
