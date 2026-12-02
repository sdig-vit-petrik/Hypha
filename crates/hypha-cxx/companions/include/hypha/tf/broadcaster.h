#pragma once

/// @file
/// TransformBroadcaster sends dynamic transforms on `/tf`, StaticTransformBroadcaster
/// static ones on a latched `/tf_static`, from a plain node. Both refuse a transform that
/// transformRefusal() refuses, which every TF buffer would refuse. Not part of
/// hypha/hypha.h.
///
///     hypha::TransformBroadcaster broadcaster{node};
///     if (!broadcaster.send(mapToBase)) { log(broadcaster.lastRefusal()); }

#include "hypha/node.h"
#include "hypha/options.h"
#include "hypha/publisher.h"
#include "hypha/status.h"
#include "hypha/tf/transform_check.h"
#include "hypha/topic.h"

#include <geometry_msgs/TransformStamped.h>
#include <tf2_msgs/TFMessage.h>

#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace hypha {

namespace tf::detail {

/// @brief What a broadcaster's send() reports: the status of the last send and, when the
///        check refused it, why.
class SendReport
{
  public:
    /// @brief True when every transform of @p transforms passes transformRefusal(); else
    ///        records the first refusal with InvalidArgument.
    bool admits(const std::vector<geometry_msgs::TransformStamped>& transforms, bool isStatic)
    {
        for (const geometry_msgs::TransformStamped& transform : transforms) {
            const std::optional<std::string> refusal = transformRefusal(transform, isStatic);
            if (refusal.has_value()) {
                this->status_ = Status::InvalidArgument;
                this->refusal_ = "hypha: transform refused: " + *refusal;
                return false;
            }
        }
        this->refusal_.clear();
        return true;
    }

    /// @brief Record the outcome of a publish of an admitted message.
    bool published(bool sent, Status status)
    {
        this->status_ = status;
        return sent;
    }

    Status status() const
    {
        return this->status_;
    }

    const std::string& refusal() const
    {
        return this->refusal_;
    }

  private:
    Status      status_{Status::Ok};
    std::string refusal_;
};

}  // namespace tf::detail

/// @brief Sends dynamic transforms on `/tf`, each send() one TFMessage.
///
/// A transform that transformRefusal() refuses is refused here, and nothing of its message
/// is sent. Create it before node.run(); send() runs on one thread at a time.
class TransformBroadcaster
{
  public:
    /// @brief A broadcaster that was never created: send() sends nothing and returns false
    ///        with lastPublishStatus() InvalidState. Assign `TransformBroadcaster(node)`
    ///        to it in setup().
    TransformBroadcaster() = default;

    /// @brief Advertise a TFMessage publisher on @p topic with the `tf` policy.
    /// @throws std::runtime_error when the endpoint is refused; ConfigError for a topic
    ///         that exists with another policy (QosMismatch).
    explicit TransformBroadcaster(Node& node, Topic topic = Topic{"/tf"})
        : publisher_(node.advertise<tf2_msgs::TFMessage>(std::move(topic)))
    {
    }

    /// @brief Check and publish @p transform.
    /// @return True if the message was sent. False for a refused transform
    ///         (lastPublishStatus() InvalidArgument, lastRefusal() names the frames and
    ///         the reason) and for a refused publish, as Publisher::publish.
    [[nodiscard]] bool send(const geometry_msgs::TransformStamped& transform)
    {
        return this->send(std::vector<geometry_msgs::TransformStamped>{transform});
    }

    /// @brief Check every transform of @p transforms and publish them as one message, or
    ///        nothing when one is refused. An empty vector sends nothing and returns true.
    [[nodiscard]] bool send(const std::vector<geometry_msgs::TransformStamped>& transforms)
    {
        if (transforms.empty()) {
            return true;
        }
        if (!this->report_.admits(transforms, false)) {
            return false;
        }
        tf2_msgs::TFMessage message{};
        message.transforms = transforms;
        const bool sent = this->publisher_.publish(message);
        return this->report_.published(sent, this->publisher_.lastPublishStatus());
    }

    /// @return The status of the most recent send: InvalidArgument after a refused
    ///         transform, else the publish status, as Publisher reports it.
    Status lastPublishStatus() const
    {
        return this->report_.status();
    }

    /// @return Why the most recent send was refused, naming the frames; empty otherwise.
    const std::string& lastRefusal() const
    {
        return this->report_.refusal();
    }

    /// @return The topic this broadcaster publishes on.
    std::string topic() const
    {
        return this->publisher_.topic();
    }

  private:
    Publisher<tf2_msgs::TFMessage> publisher_;
    tf::detail::SendReport         report_;
};

/// @brief Sends static transforms on a latched `/tf_static`, keeping every one it sent.
///
/// Each send() publishes one message holding every transform sent so far, keyed by child
/// frame. A transform that transformRefusal() refuses as static (the stamp is not read) is
/// refused and not kept. Create it before node.run(); send() runs on one thread at a time.
class StaticTransformBroadcaster
{
  public:
    /// @brief As TransformBroadcaster(): a member assigned in setup().
    StaticTransformBroadcaster() = default;

    /// @brief Advertise a latched TFMessage publisher on @p topic.
    /// @throws std::runtime_error when the endpoint is refused; ConfigError for a topic
    ///         that exists with another policy (QosMismatch).
    explicit StaticTransformBroadcaster(Node& node, Topic topic = Topic{"/tf_static"})
        : publisher_(node.advertise<tf2_msgs::TFMessage>(std::move(topic), latched))
    {
    }

    StaticTransformBroadcaster(const StaticTransformBroadcaster&) = delete;
    StaticTransformBroadcaster& operator=(const StaticTransformBroadcaster&) = delete;
    StaticTransformBroadcaster(StaticTransformBroadcaster&&) noexcept = default;
    StaticTransformBroadcaster& operator=(StaticTransformBroadcaster&&) noexcept = default;
    ~StaticTransformBroadcaster() = default;

    /// @brief Keep @p transform, replacing the one of its child frame, and publish the
    ///        whole set.
    /// @return True if the message was sent. False for a refused transform, which is not
    ///         kept (lastPublishStatus() InvalidArgument, lastRefusal() says why), and for
    ///         a refused publish.
    [[nodiscard]] bool send(const geometry_msgs::TransformStamped& transform)
    {
        return this->send(std::vector<geometry_msgs::TransformStamped>{transform});
    }

    /// @brief Keep every transform of @p transforms, in order, and publish the whole set
    ///        as one message; keep and send nothing when one is refused. An empty vector
    ///        sends nothing and returns true.
    [[nodiscard]] bool send(const std::vector<geometry_msgs::TransformStamped>& transforms)
    {
        if (transforms.empty()) {
            return true;
        }
        if (!this->report_.admits(transforms, true)) {
            return false;
        }
        for (const geometry_msgs::TransformStamped& transform : transforms) {
            this->keep(transform);
        }
        tf2_msgs::TFMessage message{};
        message.transforms = this->kept_;
        const bool sent = this->publisher_.publish(message);
        return this->report_.published(sent, this->publisher_.lastPublishStatus());
    }

    /// @return The status of the most recent send: InvalidArgument after a refused
    ///         transform, else the publish status, as Publisher reports it.
    Status lastPublishStatus() const
    {
        return this->report_.status();
    }

    /// @return Why the most recent send was refused, naming the frames; empty otherwise.
    const std::string& lastRefusal() const
    {
        return this->report_.refusal();
    }

    /// @return The transforms kept, in message order.
    const std::vector<geometry_msgs::TransformStamped>& transforms() const
    {
        return this->kept_;
    }

  private:
    void keep(const geometry_msgs::TransformStamped& transform)
    {
        const std::string_view key = tf::detail::frameKey(transform.child_frame_id);
        for (geometry_msgs::TransformStamped& held : this->kept_) {
            if (tf::detail::frameKey(held.child_frame_id) == key) {
                held = transform;
                return;
            }
        }
        this->kept_.push_back(transform);
    }

    Publisher<tf2_msgs::TFMessage>               publisher_;
    std::vector<geometry_msgs::TransformStamped> kept_;
    tf::detail::SendReport                       report_;
};

}  // namespace hypha
