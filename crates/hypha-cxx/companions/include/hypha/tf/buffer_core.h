#pragma once

/// @file
/// tf::BufferCore: the transforms of `/tf` and `/tf_static` by frame and time, with no
/// node and no bus. A frame name loses one leading `/`; time 0 is a time like any other.
/// Each frame keeps the dynamic transforms of `cache` before its newest one; a static
/// transform holds for all time. A lookup composes the chain between two frames,
/// interpolates between two samples of a frame, never extrapolates and never waits.
/// hypha::Transforms and hypha::TransformBuffer feed one. Not part of hypha/hypha.h.

#include "hypha/message_stamp.h"
#include "hypha/tf/frame_tree.h"
#include "hypha/tf/rigid.h"
#include "hypha/tf/transform_check.h"
#include "hypha_base/time.h"

#include <geometry_msgs/TransformStamped.h>
#include <tf2_msgs/TFMessage.h>

#include <algorithm>
#include <cstdint>
#include <cstdlib>
#include <expected>
#include <iterator>
#include <map>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace hypha::tf {

/// @brief What one ingest() noticed, for the log lines of its owner.
struct IngestReport
{
    /// Transforms left out.
    uint64_t refused{0};
    /// The reason of the last one left out, naming its frames.
    std::string latestRefusal;
    /// One line per frame whose older transforms were dropped (see BufferCore::insert()).
    std::vector<std::string> restarted;
    /// The child frames of `restarted`, so each is reported once.
    std::vector<std::string> restartedFrames;
};

/// @brief The transforms of one TF reader. Not thread-safe: its owner locks it.
class BufferCore
{
  public:
    using Lookup = std::expected<geometry_msgs::TransformStamped, TransformError>;

    /// @brief What insert() did.
    struct Insertion
    {
        /// Set when the transform was left out: why, naming both frames.
        std::optional<std::string> refusal;
        /// Set when the frame's older transforms were dropped first: the frame's newest
        /// stamp before the insert.
        std::optional<int64_t> droppedNewestNanos;
    };

    /// @throws std::invalid_argument when @p cache is not positive.
    explicit BufferCore(Duration cache = DEFAULT_CACHE)
        : cacheNanos_(cache.nanos()), tree_(cacheNanos_)
    {
        if (this->cacheNanos_ <= 0) {
            throw std::invalid_argument(
                "hypha: a TF buffer needs a positive cache: InvalidArgument"
            );
        }
    }

    /// @brief The dynamic history of each frame.
    Duration cache() const
    {
        return Duration::fromNanos(this->cacheNanos_);
    }

    /// @brief Transforms refused since the buffer was made.
    uint64_t refused() const
    {
        return this->refused_;
    }

    /// @brief Keep @p transform: `child_frame_id` in `header.frame_id` at the header stamp,
    ///        or at all times when @p isStatic. Refused, and counted in refused(): what
    ///        transformRefusal() refuses, a second parent, a parent equal to the child, a
    ///        cycle, and a frame both static and dynamic. A lookup that would fail as
    ///        UnknownFrame, NotConnected or AfterBuffer while a frame on its chain has a
    ///        refused newest transform answers Refused.
    ///        A dynamic transform stamped more than the cache before its frame's newest one
    ///        (a host clock that stepped back) drops the frame's older transforms first, so
    ///        lookups answer from the new timeline; descendants and static transforms keep
    ///        theirs.
    Insertion insert(const geometry_msgs::TransformStamped& transform, bool isStatic)
    {
        Insertion result{};
        if (std::optional<std::string> refusal = transformRefusal(transform, isStatic)) {
            return this->refuse(transform, std::move(*refusal));
        }
        const std::string parent(detail::frameKey(transform.header.frame_id));
        const std::string child(detail::frameKey(transform.child_frame_id));
        const int64_t     stamp = isStatic ? 0 : *detail::stampNanos(transform.header.stamp);
        if (!isStatic) {
            const auto newest = this->newest_.find(child);
            if (newest != this->newest_.end() && newest->second - stamp > this->cacheNanos_) {
                result.droppedNewestNanos = newest->second;
                this->tree_.erase(child);
                this->newest_.erase(newest);
            }
        }
        const std::optional<std::string> conflict =
            this->tree_.add(parent, child, rigidOf(transform.transform), stamp, isStatic);
        if (conflict.has_value()) {
            return this->refuse(
                transform, detail::named(transform, "transform rejected: " + *conflict)
            );
        }
        this->parents_[child] = parent;
        if (!isStatic) {
            const auto [newest, created] = this->newest_.try_emplace(child, stamp);
            newest->second = std::max(newest->second, stamp);
        }
        this->refusedFrames_.erase(child);
        return result;
    }

    /// @brief insert() every transform of @p message, noting in @p report what was left
    ///        out and which frames started a new history.
    void ingest(const tf2_msgs::TFMessage& message, bool isStatic, IngestReport& report)
    {
        for (const geometry_msgs::TransformStamped& transform : message.transforms) {
            const Insertion done = this->insert(transform, isStatic);
            if (done.refusal.has_value()) {
                report.refused += 1;
                report.latestRefusal = *done.refusal;
            }
            if (!done.droppedNewestNanos.has_value()) {
                continue;
            }
            const std::string& child = transform.child_frame_id;
            if (std::ranges::find(report.restartedFrames, child) != report.restartedFrames.end()) {
                continue;
            }
            report.restartedFrames.push_back(child);
            const int64_t behind =
                *done.droppedNewestNanos - *detail::stampNanos(transform.header.stamp);
            report.restarted.push_back(
                "'" + child + "' in '" + transform.header.frame_id + "' is stamped "
                + secondsText(behind) + " s before its newest transform, more than the "
                + secondsText(this->cacheNanos_) + " s buffer: its older transforms are dropped"
            );
        }
    }

    /// @brief Forget every dynamic transform, as tf2's BufferCore::clear() does, and return
    ///        how many frames held one. Static transforms stay: their publishers send them
    ///        once. A frame's last refusal stays too.
    size_t clearDynamic()
    {
        const size_t frames = this->newest_.size();
        for (const auto& [child, stamp] : this->newest_) {
            this->tree_.erase(child);
            this->parents_.erase(child);
        }
        this->newest_.clear();
        return frames;
    }

    /// @brief The transform that maps @p source coordinates into @p target at @p atNanos,
    ///        or at the latest time common to the chain when empty (0 for an all-static
    ///        chain), which becomes the stamp. Equal names give the identity.
    /// @throws std::runtime_error when composing the chain overflows; std::out_of_range
    ///         when the stamp does not fit a RosTime.
    Lookup
    lookup(std::string_view target, std::string_view source, std::optional<int64_t> atNanos) const
    {
        const std::string_view to = detail::frameKey(target);
        const std::string_view from = detail::frameKey(source);
        if (to.empty() || from.empty()) {
            return std::unexpected(TransformError::InvalidFrame);
        }
        const std::expected<std::pair<detail::Rigid, int64_t>, TransformError> found =
            this->tree_.lookup(to, from, atNanos);
        if (!found.has_value()) {
            const TransformError error = found.error();
            const bool           refusalCanExplain = error == TransformError::UnknownFrame
                                                  || error == TransformError::NotConnected
                                                  || error == TransformError::AfterBuffer;
            return std::unexpected(
                refusalCanExplain && this->refusedOnChain(to, from) ? TransformError::Refused
                                                                    : error
            );
        }
        const auto& [rigid, stamp] = *found;
        geometry_msgs::TransformStamped answer{};
        answer.header.frame_id = std::string(target);
        answer.child_frame_id = std::string(source);
        answer.header.stamp = toRosTime(Time::fromNanos(stamp));
        answer.transform.translation.x = rigid.translation[0];
        answer.transform.translation.y = rigid.translation[1];
        answer.transform.translation.z = rigid.translation[2];
        answer.transform.rotation.x = rigid.rotation.x;
        answer.transform.rotation.y = rigid.rotation.y;
        answer.transform.rotation.z = rigid.rotation.z;
        answer.transform.rotation.w = rigid.rotation.w;
        return answer;
    }

  private:
    static detail::Rigid rigidOf(const geometry_msgs::Transform& transform)
    {
        const geometry_msgs::Quaternion& q = transform.rotation;
        return detail::Rigid{
            {transform.translation.x, transform.translation.y, transform.translation.z},
            detail::Quaternion{q.w, q.x, q.y, q.z},
        };
    }

    /// @p nanos as seconds with three decimals.
    static std::string secondsText(int64_t nanos)
    {
        const int64_t     millis = nanos / 1'000'000;
        const std::string rest = std::to_string(std::abs(millis % 1000));
        return std::to_string(millis / 1000) + "." + std::string(3 - rest.size(), '0') + rest;
    }

    Insertion refuse(const geometry_msgs::TransformStamped& transform, std::string reason)
    {
        this->refused_ += 1;
        this->refusedFrames_[std::string(detail::frameKey(transform.child_frame_id))] = reason;
        return Insertion{std::move(reason), std::nullopt};
    }

    /// True when @p target, @p source or a frame above either has a refused newest transform.
    bool refusedOnChain(std::string_view target, std::string_view source) const
    {
        for (const std::string_view start : {target, source}) {
            std::string_view name = start;
            for (size_t hop = 0; hop <= this->parents_.size(); ++hop) {
                if (this->refusedFrames_.contains(name)) {
                    return true;
                }
                const auto parent = this->parents_.find(name);
                if (parent == this->parents_.end()) {
                    break;
                }
                name = parent->second;
            }
        }
        return false;
    }

    int64_t                                         cacheNanos_;
    uint64_t                                        refused_{0};
    detail::FrameTree                               tree_;
    std::map<std::string, int64_t, std::less<>>     newest_;
    std::map<std::string, std::string, std::less<>> parents_;
    std::map<std::string, std::string, std::less<>> refusedFrames_;
};

}  // namespace hypha::tf
