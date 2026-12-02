#pragma once

/// @file
/// TransformBuffer: the transforms of `/tf` and `/tf_static` in a plain node (an
/// ApplicationNode or a Node), over two ordinary subscribers and a tf::BufferCore. Not
/// part of hypha/hypha.h.
///
///     hypha::TransformBuffer tf{node};
///     const std::expected<geometry_msgs::TransformStamped, hypha::TransformError> found =
///         tf.lookup("map", "lidar", *hypha::fromRosTime(scan.header.stamp));

#include "hypha/detail/report.h"
#include "hypha/node.h"
#include "hypha/subscriber.h"
#include "hypha/tf/buffer_core.h"
#include "hypha/topic.h"
#include "hypha_base/time.h"

#include <geometry_msgs/TransformStamped.h>
#include <tf2_msgs/TFMessage.h>

#include <memory>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>

namespace hypha {

/// @brief The transforms of `/tf` and `/tf_static` of a plain node, kept for `cache` per
///        frame (default 10 s), looked up by frame and time.
///
/// The node's run puts each TFMessage into the buffer as it arrives, with no cut, on either
/// clock. Threading: lookup() and lookupLatest() may be called from any thread while the
/// object lives; one lock guards the buffer per message or lookup, and no lookup waits on
/// the transport. Construct and destroy it on the thread that configures the node, never
/// while node.run() runs on another thread. Nothing is ingested unless the node runs.
///
/// A default-constructed buffer holds nothing, like a default Publisher: a member of an
/// application, assigned in setup() as `tf_ = hypha::TransformBuffer(node);`. A lookup
/// on it, or on a buffer that was moved from, throws std::runtime_error.
class TransformBuffer
{
  public:
    TransformBuffer() = default;

    /// @brief Subscribe @p topics (default `/tf`, `/tf_static`) on the policy
    ///        `hypha::tfQos` and keep @p cache of dynamic transforms per frame. Create it
    ///        before node.run().
    /// @throws std::invalid_argument for a cache that is not positive or one topic named
    ///         twice. ConfigError when a topic exists with another policy (QosMismatch).
    ///         std::runtime_error for any other refusal of a subscribe.
    explicit TransformBuffer(
        Node& node, TransformTopics topics = {}, Duration cache = tf::DEFAULT_CACHE
    )
        : shared_(std::make_shared<Shared>(cache, topics))
    {
        if (topics.tf == topics.tfStatic) {
            throw std::invalid_argument(
                "hypha: a transform buffer reads two topics, not '" + topics.tf + "' twice"
            );
        }
        // TransformTopics::staticOnly(): no dynamic transform is read.
        if (!topics.tf.empty()) {
            this->dynamic_ =
                node.subscribe<tf2_msgs::TFMessage>(Topic{topics.tf}, Ingest{this->shared_, false});
        }
        this->fixed_ = node.subscribe<tf2_msgs::TFMessage>(
            Topic{topics.tfStatic}, Ingest{this->shared_, true}
        );
    }

    TransformBuffer(const TransformBuffer&) = delete;
    TransformBuffer& operator=(const TransformBuffer&) = delete;
    TransformBuffer(TransformBuffer&&) noexcept = default;
    TransformBuffer& operator=(TransformBuffer&&) noexcept = default;
    ~TransformBuffer() = default;

    /// @return False for a buffer that was default-constructed and not yet assigned, or
    ///         moved from.
    bool isValid() const
    {
        return this->shared_ != nullptr;
    }

    /// @brief The transform that maps @p source coordinates into @p target at @p at.
    ///        Never waits.
    /// @return The transform, or why none was found.
    /// @throws std::runtime_error on a buffer that is not valid, or when composing the chain
    ///         overflows; std::out_of_range when the stamp does not fit a RosTime.
    [[nodiscard]] tf::BufferCore::Lookup
    lookup(std::string_view target, std::string_view source, Time at) const
    {
        return this->find(target, source, at.nanos());
    }

    /// @brief As lookup(), at the latest time common to the chain, which becomes the
    ///        stamp (0 for an all-static chain).
    [[nodiscard]] tf::BufferCore::Lookup
    lookupLatest(std::string_view target, std::string_view source) const
    {
        return this->find(target, source, std::nullopt);
    }

    /// @brief Transforms refused since the buffer was made (its error log line names each
    ///        reason; a lookup on the frame answers TransformError::Refused). 0 when not valid.
    uint64_t refused() const
    {
        if (!this->isValid()) {
            return 0;
        }
        const std::lock_guard<std::mutex> lock(this->shared_->mutex);
        return this->shared_->core.refused();
    }

  private:
    /// The buffer both subscribers feed and every lookup reads, under one lock.
    struct Shared
    {
        Shared(Duration cache, const TransformTopics& topics)
            : core(cache)
            , owner("transform buffer of '" + topics.tf + "' and '" + topics.tfStatic + "'")
        {
        }

        mutable std::mutex     mutex;
        tf::BufferCore         core;
        std::string            owner;
        detail::RecurringFault refusals;
    };

    /// What a subscriber calls for each message of its topic.
    struct Ingest
    {
        std::shared_ptr<Shared> shared;
        bool                    isStatic;

        void operator()(const MessagePtr<tf2_msgs::TFMessage>& message) const
        {
            tf::IngestReport report{};
            {
                const std::lock_guard<std::mutex> lock(this->shared->mutex);
                this->shared->core.ingest(*message, this->isStatic, report);
            }
            for (const std::string& line : report.restarted) {
                detail::error("hypha: " + this->shared->owner + ": " + line);
            }
            if (report.refused > 0) {
                this->shared->refusals.note(
                    "hypha: " + this->shared->owner + " refused " + std::to_string(report.refused)
                    + " transform(s), latest " + report.latestRefusal
                );
            }
        }
    };

    tf::BufferCore::Lookup
    find(std::string_view target, std::string_view source, std::optional<int64_t> atNanos) const
    {
        if (!this->isValid()) {
            throw std::runtime_error(
                "hypha: TransformBuffer::lookup() on a buffer that was never created or was "
                "moved from: assign TransformBuffer(node) to it in setup()"
            );
        }
        const std::lock_guard<std::mutex> lock(this->shared_->mutex);
        return this->shared_->core.lookup(target, source, atNanos);
    }

    std::shared_ptr<Shared>         shared_;
    Subscriber<tf2_msgs::TFMessage> dynamic_;
    Subscriber<tf2_msgs::TFMessage> fixed_;
};

}  // namespace hypha
