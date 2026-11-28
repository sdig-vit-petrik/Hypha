#pragma once

/// @file
/// tf::detail::FrameTree: the frames of a TF buffer, each with its parent and its samples, and the
/// chain a lookup composes. tf::BufferCore owns one. Not part of hypha/hypha.h.

#include "hypha/tf/rigid.h"
#include "hypha/tf/transform_check.h"

#include <algorithm>
#include <cstdint>
#include <expected>
#include <iterator>
#include <map>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace hypha::tf::detail {

/// @brief The frame tree: each child frame's edge into its parent, static or dynamic, with
///        the dynamic samples of the cache before the frame's newest one.
class FrameTree
{
  public:
    explicit FrameTree(int64_t cacheNanos) : cacheNanos_(cacheNanos)
    {
    }

    /// @brief Store @p rigid of @p child in @p parent at @p stamp, or say why the tree
    ///        refuses it: a cycle, a parent equal to the child, a second parent, a frame
    ///        both static and dynamic. The first transform of a frame pins its parent and kind.
    std::optional<std::string>
    add(const std::string& parent,
        const std::string& child,
        const Rigid&       rigid,
        int64_t            stamp,
        bool               isStatic)
    {
        auto held = this->edges_.find(child);
        if (held == this->edges_.end()) {
            if (this->createsCycle(child, parent)) {
                return "inserting the transform would create a cycle in the frame tree";
            }
            if (parent == child) {
                return "a frame cannot be its own parent";
            }
            held = this->edges_.emplace(child, Edge{parent, isStatic, {}, {}}).first;
        } else if (parent == child) {
            return "a frame cannot be its own parent";
        } else if (held->second.parent != parent) {
            return "the frame already has the parent '" + held->second.parent + "'";
        } else if (held->second.isStatic != isStatic) {
            return "cannot mix static and dynamic transforms for the same child frame";
        }
        this->store(held->second, rigid, stamp);
        return std::nullopt;
    }

    /// @brief @p source in @p target at @p atNanos, or at the latest time common to the chain,
    ///        with the time it holds for. The names have no leading `/`.
    /// @throws std::runtime_error when composing the chain overflows.
    std::expected<std::pair<Rigid, int64_t>, TransformError>
    lookup(std::string_view target, std::string_view source, std::optional<int64_t> atNanos) const
    {
        int64_t at = 0;
        if (atNanos.has_value()) {
            if (*atNanos < 0) {
                return std::unexpected(TransformError::BeforeBuffer);
            }
            at = *atNanos;
        } else {
            const auto latest = this->latestCommonTime(target, source);
            if (!latest.has_value()) {
                return std::unexpected(errorOf(latest.error()));
            }
            at = latest->value_or(0);
        }
        const std::expected<Rigid, Failure> resolved = this->resolve(target, source, at);
        if (resolved.has_value()) {
            return std::pair{*resolved, at};
        }
        // A frame that is unknown or not connected explains a failure to sample.
        const TransformError sampling = errorOf(resolved.error());
        const bool           sampled =
            sampling == TransformError::BeforeBuffer || sampling == TransformError::AfterBuffer;
        if (!sampled) {
            return std::unexpected(sampling);
        }
        const auto topology = this->latestCommonTime(target, source);
        const bool topologyFailed =
            !topology.has_value() && topology.error().kind != Failure::Kind::NoCommonTime;
        return std::unexpected(topologyFailed ? errorOf(topology.error()) : sampling);
    }

    /// @brief Forget the edge of @p child and its samples; its descendants keep theirs.
    void erase(std::string_view child)
    {
        if (const auto edge = this->edges_.find(child); edge != this->edges_.end()) {
            this->edges_.erase(edge);
        }
    }

  private:
    /// The transforms of one child frame into its parent.
    struct Edge
    {
        std::string              parent;
        bool                     isStatic{false};
        Rigid                    fixed{};
        std::map<int64_t, Rigid> samples;
    };

    /// The edges a walk crosses, each with its child frame.
    using Chain = std::vector<std::pair<std::string_view, const Edge*>>;

    /// A frame's samples cover nothing (nullopt) or [first, second], and miss a time.
    using Coverage = std::optional<std::pair<int64_t, int64_t>>;

    /// Why the chain of a lookup or of a latest-time query failed.
    struct Failure
    {
        enum class Kind { UnknownFrame, Disconnected, NotFoundAt, NoCommonTime } kind;
        Coverage covered;
        int64_t  requested{0};
    };

    struct Hop
    {
        std::string_view parent;
        std::string_view child;
        Rigid            rigid;
    };

    /// Keep @p rigid at @p stamp, dropping the samples more than the cache before the newest.
    void store(Edge& edge, const Rigid& rigid, int64_t stamp) const
    {
        if (edge.isStatic) {
            edge.fixed = rigid;
            return;
        }
        edge.samples[stamp] = rigid;
        const int64_t newest = edge.samples.rbegin()->first;
        if (newest >= this->cacheNanos_) {
            edge.samples.erase(
                edge.samples.begin(), edge.samples.lower_bound(newest - this->cacheNanos_)
            );
        }
    }

    bool createsCycle(std::string_view child, std::string_view parent) const
    {
        std::string_view current = parent;
        for (auto edge = this->edges_.find(current); edge != this->edges_.end();
             edge = this->edges_.find(current)) {
            if (edge->second.parent == child) {
                return true;
            }
            current = edge->second.parent;
        }
        return false;
    }

    bool frameExists(std::string_view frame) const
    {
        return this->edges_.contains(frame)
            || std::ranges::any_of(this->edges_, [frame](const auto& entry) {
                   return entry.second.parent == frame;
               });
    }

    /// The transform of @p edge at @p at, or what its samples cover.
    static std::expected<Rigid, Coverage> sample(const Edge& edge, int64_t at)
    {
        if (edge.isStatic) {
            return edge.fixed;
        }
        const auto after = edge.samples.lower_bound(at);
        if (after != edge.samples.end() && after->first == at) {
            return after->second;
        }
        if (after != edge.samples.end() && after != edge.samples.begin()) {
            const auto before = std::prev(after);
            return interpolate(before->second, after->second, before->first, after->first, at);
        }
        if (edge.samples.empty()) {
            return std::unexpected(Coverage{});
        }
        return std::unexpected(
            Coverage{{edge.samples.begin()->first, edge.samples.rbegin()->first}}
        );
    }

    /// The edges from @p frame up to its root, and the root.
    std::pair<Chain, std::string_view> ancestry(std::string_view frame) const
    {
        Chain            edges;
        std::string_view current = frame;
        for (auto edge = this->edges_.find(current); edge != this->edges_.end();
             edge = this->edges_.find(current)) {
            edges.emplace_back(edge->first, &edge->second);
            current = edge->second.parent;
        }
        return {std::move(edges), current};
    }

    /// The edges between @p target and @p source below their common ancestor, target side
    /// first; nothing when they live in different trees.
    std::optional<Chain> connectingChain(std::string_view target, std::string_view source) const
    {
        auto [targetEdges, targetRoot] = this->ancestry(target);
        auto [sourceEdges, sourceRoot] = this->ancestry(source);
        if (targetRoot != sourceRoot) {
            return std::nullopt;
        }
        size_t shared = 0;
        while (shared < targetEdges.size() && shared < sourceEdges.size()
               && targetEdges[targetEdges.size() - 1 - shared].first
                      == sourceEdges[sourceEdges.size() - 1 - shared].first) {
            ++shared;
        }
        targetEdges.resize(targetEdges.size() - shared);
        sourceEdges.resize(sourceEdges.size() - shared);
        targetEdges.insert(targetEdges.end(), sourceEdges.begin(), sourceEdges.end());
        return targetEdges;
    }

    std::optional<Failure> topologyFailure(std::string_view target, std::string_view source) const
    {
        for (const std::string_view frame : {target, source}) {
            if (!this->frameExists(frame)) {
                return Failure{Failure::Kind::UnknownFrame, {}, 0};
            }
        }
        return std::nullopt;
    }

    /// The newest time every edge between the frames serves; nothing for an all-static chain.
    std::expected<std::optional<int64_t>, Failure>
    latestCommonTime(std::string_view target, std::string_view source) const
    {
        if (target == source) {
            return std::nullopt;
        }
        const auto chain = this->connectingChain(target, source);
        if (!chain.has_value()) {
            return std::unexpected(this->topologyFailure(target, source)
                                       .value_or(Failure{Failure::Kind::Disconnected, {}, 0}));
        }
        std::optional<int64_t>                     commonEnd;
        std::optional<std::pair<int64_t, int64_t>> latestStart;
        for (const auto& [frame, edge] : *chain) {
            if (edge->isStatic) {
                continue;
            }
            if (edge->samples.empty()) {
                return std::unexpected(Failure{Failure::Kind::NoCommonTime, {}, 0});
            }
            const int64_t start = edge->samples.begin()->first;
            const int64_t end = edge->samples.rbegin()->first;
            if (!commonEnd.has_value() || end < *commonEnd) {
                commonEnd = end;
            }
            if (!latestStart.has_value() || start > latestStart->first) {
                latestStart = std::pair{start, end};
            }
        }
        if (commonEnd.has_value() && latestStart.has_value() && latestStart->first > *commonEnd) {
            return std::unexpected(Failure{Failure::Kind::NoCommonTime, latestStart, 0});
        }
        return commonEnd;
    }

    /// The hops from @p from toward its root at @p at, ending at @p to or at the first edge
    /// that cannot serve @p at, whose failure goes to @p walkFailure unless one is there.
    std::vector<Hop> walk(
        std::string_view from, std::string_view to, int64_t at, std::optional<Coverage>& walkFailure
    ) const
    {
        std::vector<Hop> hops;
        std::string_view current = from;
        for (auto edge = this->edges_.find(current); edge != this->edges_.end();
             edge = this->edges_.find(current)) {
            const std::expected<Rigid, Coverage> sampled = sample(edge->second, at);
            if (!sampled.has_value()) {
                if (!walkFailure.has_value()) {
                    walkFailure = sampled.error();
                }
                break;
            }
            hops.push_back(Hop{edge->second.parent, edge->first, *sampled});
            current = edge->second.parent;
            if (current == to) {
                break;
            }
        }
        return hops;
    }

    /// Why no transform connects the frames at @p at: an unknown frame, the first edge on
    /// the chain that misses @p at, the walk's failure, or no chain at all.
    Failure diagnose(
        std::string_view        target,
        std::string_view        source,
        int64_t                 at,
        std::optional<Coverage> walkFailure
    ) const
    {
        if (const std::optional<Failure> unknown = this->topologyFailure(target, source)) {
            return *unknown;
        }
        if (const auto chain = this->connectingChain(target, source)) {
            for (const auto& [frame, edge] : *chain) {
                const std::expected<Rigid, Coverage> sampled = sample(*edge, at);
                if (!sampled.has_value()) {
                    return Failure{Failure::Kind::NotFoundAt, sampled.error(), at};
                }
            }
        }
        if (walkFailure.has_value()) {
            return Failure{Failure::Kind::NotFoundAt, *walkFailure, at};
        }
        return Failure{Failure::Kind::Disconnected, {}, 0};
    }

    /// A chain walked up from a frame, composed into that frame in the chain's top.
    static std::optional<Rigid> composeUp(const std::vector<Hop>& chain)
    {
        if (chain.empty()) {
            return std::nullopt;
        }
        Rigid composed = chain.front().rigid;
        for (size_t index = 1; index < chain.size(); ++index) {
            composed = compose(chain[index].rigid, composed);
        }
        return composed;
    }

    /// @p source in @p target at @p at.
    std::expected<Rigid, Failure>
    resolve(std::string_view target, std::string_view source, int64_t at) const
    {
        if (target == source) {
            return Rigid{};
        }
        const auto reached = [](const std::vector<Hop>& chain, std::string_view goal) {
            return !chain.empty() && chain.back().parent == goal;
        };
        std::optional<Coverage> walkFailure;
        std::vector<Hop>        up = this->walk(target, source, at, walkFailure);
        std::vector<Hop>        down;
        if (!reached(up, source)) {
            down = this->walk(source, target, at, walkFailure);
            if (reached(down, target)) {
                up.clear();
            }
        }
        while (!up.empty() && !down.empty() && up.back().child == down.back().child) {
            up.pop_back();
            down.pop_back();
        }
        const std::string_view upTop = up.empty() ? target : up.back().parent;
        const std::string_view downTop = down.empty() ? source : down.back().parent;
        if (upTop != downTop) {
            return std::unexpected(this->diagnose(target, source, at, walkFailure));
        }
        const std::optional<Rigid> sourceInTop = composeUp(down);
        if (up.empty()) {
            return sourceInTop.value_or(Rigid{});
        }
        const Rigid topInTarget = inverseOrThrow(*composeUp(up));
        return sourceInTop.has_value() ? compose(topInTarget, *sourceInTop) : topInTarget;
    }

    static TransformError errorOf(const Failure& failure)
    {
        switch (failure.kind) {
            case Failure::Kind::UnknownFrame:
                return TransformError::UnknownFrame;
            case Failure::Kind::Disconnected:
                return TransformError::NotConnected;
            case Failure::Kind::NotFoundAt:
                return failure.covered.has_value() && failure.requested < failure.covered->first
                         ? TransformError::BeforeBuffer
                         : TransformError::AfterBuffer;
            case Failure::Kind::NoCommonTime:
                return failure.covered.has_value() ? TransformError::BeforeBuffer
                                                   : TransformError::AfterBuffer;
        }
        return TransformError::AfterBuffer;
    }

    int64_t                                  cacheNanos_;
    std::map<std::string, Edge, std::less<>> edges_;
};

}  // namespace hypha::tf::detail
