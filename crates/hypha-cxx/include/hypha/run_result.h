#pragma once

/// @file
/// The outcome of one blocking run.

#include "hypha/status.h"
#include "hypha_base/bridge.h"

#include <cstdint>
#include <string_view>

namespace hypha {

/// @brief Why a run returned.
enum class StopReason : uint8_t {
    /// The application asked for the stop.
    Requested = 0,
    /// Building the native attachments failed. No callback ran.
    SetupFailed = 1,
    /// The run failed after it started.
    RuntimeFailed = 2,
    /// A bounded run reached its time limit. No stop was asked for.
    Deadline = 3,
};

/// @brief The name of @p reason, such as "Deadline"; "Unknown" for any other value.
constexpr std::string_view name(StopReason reason)
{
    switch (reason) {
        case StopReason::Requested:
            return "Requested";
        case StopReason::SetupFailed:
            return "SetupFailed";
        case StopReason::RuntimeFailed:
            return "RuntimeFailed";
        case StopReason::Deadline:
            return "Deadline";
    }
    return "Unknown";
}

/// @brief The outcome of one blocking run: whether the call was refused, and how the run
///        ended.
class [[nodiscard]] RunResult
{
  public:
    /// The call was refused. No run happened.
    static RunResult apiFailure(Status status)
    {
        RunResult result;
        result.callStatus = status;
        result.stopReason = StopReason::SetupFailed;
        result.runStatus = status;
        return result;
    }

    /// The call completed. The report says how the run itself ended.
    static RunResult fromReport(const bridge::RunReport& report)
    {
        RunResult result;
        result.callStatus = HYPHA_STATUS_OK;
        result.stopReason = static_cast<StopReason>(static_cast<uint8_t>(report.reason));
        result.runStatus = Status(static_cast<::HyphaStatus>(report.status));
        result.attachment = report.attachment;
        return result;
    }

    /// True only when the call succeeded and the run stopped as requested or at its time limit.
    bool ok() const
    {
        const bool callSucceeded = this->callStatus == HYPHA_STATUS_OK;
        const bool stoppedNormally =
            this->stopReason == StopReason::Requested || this->stopReason == StopReason::Deadline;
        return callSucceeded && stoppedNormally;
    }

    Status call() const
    {
        return this->callStatus;
    }

    StopReason reason() const
    {
        return this->stopReason;
    }

    Status status() const
    {
        return this->runStatus;
    }

    uint64_t failedAttachment() const
    {
        return this->attachment;
    }

  private:
    Status     callStatus = HYPHA_STATUS_OK;
    StopReason stopReason = StopReason::Requested;
    Status     runStatus = HYPHA_STATUS_OK;
    uint64_t   attachment = 0;
};

}  // namespace hypha
