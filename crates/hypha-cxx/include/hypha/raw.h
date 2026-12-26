#pragma once

/// @file
/// The type-erased message shape of the raw endpoints, and the run outcome.

#include "hypha/detail/report.h"
#include "hypha/status.h"
#include "hypha_base/clock.h"

#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <string>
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
    static RunResult fromReport(const HyphaWaitSetRunReport& report)
    {
        RunResult result;
        result.callStatus = HYPHA_STATUS_OK;
        result.stopReason = static_cast<StopReason>(report.reason);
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

/// @brief One bus message with its topic, schema hash, transport timing, and
///        exact wire payload. `bytes` is never re-serialized.
struct RawSample
{
    /// The topic of the sample. Valid only for the duration of the callback, as `bytes`.
    std::string_view topic;

    /// The wire payload, not copied. Valid only for the duration of the callback.
    std::span<const uint8_t> bytes;

    Time transportSent;

    /// Framework time of the frame: the time of the step for the output of a cycle, the time
    /// of the send for any other publisher. Measure a latency with transportSent.
    Time frameworkSent;

    /// Time between the send and this delivery, on the host monotonic clock.
    Duration transportAge;

    /// 64-bit schema hash prefix derived from the message definition's MD5.
    uint64_t schemaHash{0};
};

/// @brief One process's presence on the bus. listTopics() names the streams on the bus.
struct NodeInfo
{
    std::string name;  ///< Empty when the backend could not resolve it.
    std::string executable;  ///< Empty when the backend could not resolve it.
    int32_t     pid{0};
    bool        alive{true};
};

/// @brief One stream on the bus: a topic and a schema. A topic of two schemas is two streams.
struct TopicInfo
{
    std::string name;
    uint64_t    schemaHash{0};  ///< The first eight bytes of the MD5; 0 for no schema.
    size_t      publishers{0};  ///< Publishers outside this process's node.
    size_t      subscribers{0};  ///< Subscribers outside this process's node.
};

/// @brief Samples one input lost, by cause. Every count wraps.
struct InputLoss
{
    /// Samples overwritten in the history before the input examined them.
    uint64_t overflow{0};
    /// Samples discarded by a queued work policy, newest-only passes included.
    uint64_t workLimit{0};
    /// Samples the transport lost, from sequence gaps: the frames a subscriber lost before it
    /// read them, a queue overflow among them.
    uint64_t sequence{0};

    /// @brief Every sample the input never delivered.
    constexpr uint64_t total() const
    {
        return this->overflow + this->workLimit + this->sequence;
    }

    bool operator==(const InputLoss&) const = default;
};

/// @brief What the transport of one input counted, read one by one and not at one instant.
///        Each counter but `loanBudget`, `loanHeld` and `waitingPublishers` only grows, and
///        wraps.
struct InputTransport
{
    /// Frames refused because their sequence was not newer than the last accepted one of
    /// their publisher. A lost frame is not one: it counts in InputLoss::sequence.
    uint64_t notNewer{0};
    /// Frames whose layout is not a hypha frame.
    uint64_t invalidFrame{0};
    /// Frames whose CRC-32C does not match.
    uint64_t corruptPayload{0};
    /// Frames whose header names another schema than the stream they arrived on: a fault
    /// of their sender. A frame of another type of the topic is on another stream.
    uint64_t schemaMismatch{0};
    /// The owning samples the subscriber may hold at once.
    uint64_t loanBudget{0};
    /// The owning samples it holds now.
    uint64_t loanHeld{0};
    /// Owning receives refused because the budget was full.
    uint64_t loanRefused{0};
    /// The live publishers of the subscriber's streams that have not admitted it yet: each
    /// waits for the memory its admission needs. A state, not a counter; the stream from
    /// such a publisher starts at its admission.
    uint64_t waitingPublishers{0};

    bool operator==(const InputTransport&) const = default;
};

/// @brief What a step may do with an input. The values are the `HYPHA_CYCLE_VERDICT_*` codes,
///        which are also the codes of the `hypha_msgs/RequiredInput` verdict.
enum class InputVerdict : uint32_t {
    /// The input is within its silence limit.
    Usable = HYPHA_CYCLE_VERDICT_USABLE,
    /// No sample has arrived, as of this step.
    NeverArrived = HYPHA_CYCLE_VERDICT_NEVER_ARRIVED,
    /// The newest sample is older than the silence limit of the port.
    Stale = HYPHA_CYCLE_VERDICT_STALE,
};

/// @brief The name of @p verdict, such as "Stale"; "Unknown" for any other value.
constexpr std::string_view name(InputVerdict verdict)
{
    switch (verdict) {
        case InputVerdict::NeverArrived:
            return "NeverArrived";
        case InputVerdict::Usable:
            return "Usable";
        case InputVerdict::Stale:
            return "Stale";
    }
    return "Unknown";
}

/// @brief What a cycle's last step captured from one input.
struct InputCapture
{
    /// The freshness verdict. NeverArrived before the first step.
    InputVerdict verdict{InputVerdict::NeverArrived};
    /// The life sign (setAlive()) stood unchanged for `stagnation_ms`.
    bool stagnant{false};
    /// No sample came within the silence limit, an input that never arrived and has passed
    /// its limit included. It can stand beside a verdict of NeverArrived. False when the
    /// input has no silence limit.
    bool late{false};
    /// The input is ok for its node: unwired, optional, or Usable and not stagnant.
    bool ok{false};
    /// The age the verdict compared with the silence limit, in nanoseconds.
    uint64_t ageNanos{0};
    /// Samples the source had accepted at the capture. Wraps.
    uint64_t receivedTotal{0};
    /// The sequence of the held sample, when there is one.
    std::optional<uint64_t> heldSequence;
    /// Usable samples selected for the step.
    size_t sampleCount{0};
    /// Samples the step dropped as work-limit drops, and samples a newestOnly port passed
    /// for a newer one.
    uint64_t workLimitDrops{0};

    bool operator==(const InputCapture&) const = default;
};

/// @brief The state of one input: Subscriber::state() reads a subscriber's, and
///        Input::state() a cycle input's.
struct InputState
{
    /// True when `capture` is a cycle's capture. False for a subscriber, and for an input
    /// before its cycle's first step.
    bool hasCapture{false};
    /// The last step's capture.
    InputCapture capture;
    /// The samples the input never delivered.
    InputLoss loss;
    /// Samples rejected because they were older than the silence limit.
    uint64_t ageRejections{0};
    /// The counters of the input's subscriber.
    InputTransport transport;

    bool operator==(const InputState&) const = default;
};

}  // namespace hypha
