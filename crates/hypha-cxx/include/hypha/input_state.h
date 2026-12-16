#pragma once

/// @file
/// What a cycle input reports about its stream: the verdict, the capture, the losses and the
/// counters of its transport.

#include "hypha/hypha_ffi.h"

#include <cstddef>
#include <cstdint>
#include <optional>
#include <string_view>

namespace hypha {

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
