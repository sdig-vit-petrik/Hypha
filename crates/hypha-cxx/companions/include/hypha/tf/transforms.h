#pragma once

/// @file
/// Transforms: the TF input of a cycle, a tier-2 companion over two ordinary Arrivals
/// ports on `/tf` and `/tf_static` and a tf::BufferCore. Not part of hypha/hypha.h.
///
///     hypha::Transforms tf{*this};  // in a CycleNode: 10 s of history per frame
///     // step(): tf.lookup("map", "lidar", *hypha::fromRosTime(scan.header.stamp));
///
/// Each step puts the samples its two inputs captured into the buffer before its first
/// lookup, and the rest when it returns, so a step's lookups depend only on the samples
/// delivered up to its cut: a replay step sees what it saw in the recording.

#include "hypha/cycle_arrivals.h"
#include "hypha/cycle_port.h"
#include "hypha/options.h"
#include "hypha/qos.h"
#include "hypha/status.h"
#include "hypha/tf/buffer_core.h"
#include "hypha/topic.h"
#include "hypha_base/time.h"

#include <geometry_msgs/TransformStamped.h>
#include <tf2_msgs/TFMessage.h>

#include <cstdint>
#include <expected>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace hypha {

class Transforms;

namespace testing {
class McapReplay;
// Defined in hypha/tf/testing.h.
inline void deliver(StepHarness&, Transforms&, std::vector<geometry_msgs::TransformStamped>);
inline void deliverStatic(StepHarness&, Transforms&, std::vector<geometry_msgs::TransformStamped>);
// Defined in hypha/tf/replay.h.
inline void feed(McapReplay&, Transforms&);
}  // namespace testing

/// @brief A cycle's TF input: the transforms of `/tf` and `/tf_static` its steps capture,
///        kept for `cache` per frame (default 10 s).
///
/// Both inputs are advisory, unsupervised Arrivals with no table, on the policy `hypha::tfQos`,
/// taking up to its maxDepth (32) samples per step; a step that finds more drops the oldest,
/// counted in the input's bindingHealth() and logged. A topic that a tool or a raw
/// endpoint created first with another policy refuses the start with QosMismatch.
class Transforms final : public Port
{
  public:
    /// @brief Each of the two inputs.
    using TfInput = Arrivals<tf2_msgs::TFMessage>;

    /// @throws std::invalid_argument when @p cache is not positive.
    explicit Transforms(
        detail::OwnerRef owner, Duration cache = tf::DEFAULT_CACHE, TransformTopics topics = {}
    )
        : Port(owner)
        , cycle_(owner)
        , core_(cache)
        , dynamic_(Transforms::dynamicOf(owner, topics))
        , fixed_(owner, Topic{topics.tfStatic}, perStep(DEPTH), advisory, unsupervised)
        , topics_(std::move(topics))
    {
    }

    /// @brief The transform that maps @p source coordinates into @p target at @p at.
    ///        Never waits. In a step only.
    /// @return The transform, or why none was found.
    /// @throws std::logic_error outside a step. std::runtime_error when composing the chain
    ///         overflows; std::out_of_range when the stamp does not fit a RosTime.
    tf::BufferCore::Lookup lookup(std::string_view target, std::string_view source, Time at) const
    {
        return this->find(target, source, at.nanos());
    }

    /// @brief As lookup(), at the latest time common to the chain, which becomes the
    ///        stamp (0 for an all-static chain).
    tf::BufferCore::Lookup lookupLatest(std::string_view target, std::string_view source) const
    {
        return this->find(target, source, std::nullopt);
    }

    /// @brief Forget the dynamic transforms when the step returns, as tf2's Buffer::clear()
    ///        does; the static ones stay, since their publishers send them once. Lookups miss
    ///        until a new transform arrives; the rest of this step still finds the old ones.
    /// @throws std::logic_error outside a step.
    void clear()
    {
        if (detail::CaptureStore* const harness = this->harnessStore()) {
            harness->clearAfterStep(*this, &Transforms::forgetDynamic);
            return;
        }
        if (!this->inStep_) {
            throw std::logic_error("hypha: Transforms::clear() outside a step");
        }
        this->clearRequested_ = true;
    }

    /// @brief Transforms refused since the port was made (the buffer's error log line names
    ///        each reason; a lookup on the frame answers TransformError::Refused).
    uint64_t refused() const
    {
        return this->core_.refused();
    }

    /// @brief The `/tf` input, for its health and counters; null for a port that reads
    ///        static transforms only (TransformTopics::staticOnly()).
    const TfInput* dynamicInput() const
    {
        return this->dynamic_ ? &*this->dynamic_ : nullptr;
    }

    /// @brief The `/tf_static` input, for its health and counters.
    const TfInput& staticInput() const
    {
        return this->fixed_;
    }

  private:
    /// The samples one step takes per topic: the deepest queue the `tf` policy allows.
    static constexpr uint32_t DEPTH = QosOf<tf2_msgs::TFMessage>::value.maxDepth;

    friend void testing::deliver(
        testing::StepHarness&, Transforms&, std::vector<geometry_msgs::TransformStamped>
    );
    friend void testing::deliverStatic(
        testing::StepHarness&, Transforms&, std::vector<geometry_msgs::TransformStamped>
    );
    friend void testing::feed(testing::McapReplay&, Transforms&);

    ::HyphaStatus bind(HyphaCycle*) override
    {
        return Status(Status::Ok);
    }

    /// Runs before the inputs capture: their samples are this step's from here on.
    ::HyphaStatus capture(const HyphaCycleImage*) override
    {
        this->inStep_ = true;
        this->fresh_ = true;
        return Status(Status::Ok);
    }

    /// A testing::StepHarness calls it once the step's samples are delivered, by the test or
    ///        a testing::McapReplay: the harness's capture.
    void endStep() override
    {
        this->fresh_ = true;
        this->ingest();
    }

    void leaveStep() override
    {
        this->ingest();
        this->inStep_ = false;
        if (std::exchange(this->clearRequested_, false)) {
            this->forgetDynamicNow();
        }
    }

    std::string describeFailure() const override
    {
        return "Transforms (" + this->topics_.tf + ", " + this->topics_.tfStatic + ")";
    }

    static void forgetDynamic(Port& port)
    {
        static_cast<Transforms&>(port).forgetDynamicNow();
    }

    void forgetDynamicNow()
    {
        const size_t frames = this->core_.clearDynamic();
        detail::info(
            "hypha: " + this->owner() + " cleared: " + std::to_string(frames)
            + " dynamic frame(s) forgotten, static transforms kept"
        );
    }

    std::string owner() const
    {
        return "cycle '" + this->cycle_.name() + "' TF input";
    }

    /// Put the samples the inputs hold into the buffer, once per step: `/tf_static` first.
    void ingest() const
    {
        if (!std::exchange(this->fresh_, false)) {
            return;
        }
        tf::IngestReport report{};
        for (const tf2_msgs::TFMessage& message : this->fixed_.samples()) {
            this->core_.ingest(message, true, report);
        }
        if (this->dynamic_) {
            for (const tf2_msgs::TFMessage& message : this->dynamic_->samples()) {
                this->core_.ingest(message, false, report);
            }
        }
        for (const std::string& line : report.restarted) {
            detail::error("hypha: " + this->owner() + ": " + line);
        }
        if (report.refused > 0) {
            this->refusals_.note(
                "hypha: " + this->owner() + " refused " + std::to_string(report.refused)
                + " transform(s), latest " + report.latestRefusal
            );
        }
        for (const TfInput* input : {&this->fixed_, this->dynamicInput()}) {
            if (input == nullptr) {
                continue;
            }
            const std::expected<BindingHealth, Status> health = input->bindingHealth();
            if (health.has_value() && health->capture.work_limit_drops > 0) {
                this->drops_.noteWarning(
                    "hypha: " + this->owner() + " dropped "
                    + std::to_string(health->capture.work_limit_drops)
                    + " sample(s) sent before the step: more than " + std::to_string(DEPTH)
                    + " were pending"
                );
            }
        }
    }

    /// The `/tf` input of @p topics, none when its topic is empty.
    static std::optional<TfInput> dynamicOf(Cycle& owner, const TransformTopics& topics)
    {
        if (topics.tf.empty()) {
            return std::nullopt;
        }
        return std::optional<TfInput>(
            std::in_place, owner, Topic{topics.tf}, perStep(DEPTH), advisory, unsupervised
        );
    }

    tf::BufferCore::Lookup
    find(std::string_view target, std::string_view source, std::optional<int64_t> atNanos) const
    {
        const bool inHarnessStep = this->harnessStore() != nullptr;
        if (!inHarnessStep && !this->inStep_) {
            throw std::logic_error("hypha: Transforms::lookup() outside a step");
        }
        this->ingest();
        return this->core_.lookup(target, source, atNanos);
    }

    // A lookup puts the step's samples into the buffer first: the buffer is the step's
    // view of the inputs, so a const lookup may fill it.
    Cycle&                         cycle_;
    mutable tf::BufferCore         core_;
    std::optional<TfInput>         dynamic_;
    TfInput                        fixed_;
    TransformTopics                topics_;
    bool                           inStep_{false};
    mutable bool                   fresh_{false};
    bool                           clearRequested_{false};
    mutable detail::RecurringFault refusals_;
    mutable detail::RecurringFault drops_;
};

}  // namespace hypha
