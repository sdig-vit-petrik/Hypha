#pragma once

/// @file
/// The arithmetic of rigid transforms behind the TF companion's buffer: composition,
/// inversion and interpolation of a translation and a unit quaternion. Not part of
/// hypha/hypha.h.

#include <array>
#include <cmath>
#include <cstdint>
#include <limits>
#include <optional>
#include <stdexcept>

namespace hypha::tf::detail {

/// @brief A rotation: w + xi + yj + zk.
struct Quaternion
{
    double w{1.0};
    double x{0.0};
    double y{0.0};
    double z{0.0};
};

/// @brief Where a child frame sits in its parent: its origin and its orientation.
struct Rigid
{
    std::array<double, 3> translation{};
    Quaternion            rotation{};
};

inline Quaternion multiply(const Quaternion& a, const Quaternion& b)
{
    return Quaternion{
        a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
        a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
        a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
        a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
    };
}

inline Quaternion scaled(const Quaternion& q, double factor)
{
    return Quaternion{q.w * factor, q.x * factor, q.y * factor, q.z * factor};
}

inline double norm(const Quaternion& q)
{
    return std::sqrt(q.w * q.w + q.x * q.x + q.y * q.y + q.z * q.z);
}

/// @brief @p v turned by @p q: the vector part of q * v * conj(q).
inline std::array<double, 3> rotate(const Quaternion& q, const std::array<double, 3>& v)
{
    const Quaternion conjugate{q.w, -q.x, -q.y, -q.z};
    const Quaternion turned = multiply(multiply(q, Quaternion{0.0, v[0], v[1], v[2]}), conjugate);
    return {turned.x, turned.y, turned.z};
}

/// @brief @p outer after @p inner: the child of @p inner in the parent of @p outer.
inline Rigid compose(const Rigid& outer, const Rigid& inner)
{
    const std::array<double, 3> turned = rotate(outer.rotation, inner.translation);
    return Rigid{
        {turned[0] + outer.translation[0],
         turned[1] + outer.translation[1],
         turned[2] + outer.translation[2]},
        multiply(outer.rotation, inner.rotation),
    };
}

/// @brief The parent in the child, or nothing when the rotation has no length or the
///        result is not finite.
inline std::optional<Rigid> inverse(const Rigid& rigid)
{
    const double length = norm(rigid.rotation);
    const bool   degenerate =
        !std::isfinite(length) || length < std::numeric_limits<double>::epsilon();
    if (degenerate) {
        return std::nullopt;
    }
    const Quaternion            unit = scaled(rigid.rotation, 1.0 / length);
    const Quaternion            back{unit.w, -unit.x, -unit.y, -unit.z};
    const std::array<double, 3> turned = rotate(back, rigid.translation);
    const std::array<double, 3> translation{-turned[0], -turned[1], -turned[2]};
    for (const double value : translation) {
        if (!std::isfinite(value)) {
            return std::nullopt;
        }
    }
    return Rigid{translation, back};
}

/// @brief inverse(), or a std::runtime_error for a lookup whose chain overflowed.
inline Rigid inverseOrThrow(const Rigid& rigid)
{
    const std::optional<Rigid> back = inverse(rigid);
    if (!back.has_value()) {
        throw std::runtime_error("hypha: a TF lookup overflowed composing the chain");
    }
    return *back;
}

/// @brief The spherical blend of @p from and @p to at @p t in [0, 1], the shorter way.
inline Quaternion slerp(const Quaternion& from, const Quaternion& to, double t)
{
    constexpr double EPSILON = std::numeric_limits<double>::epsilon();
    const double     at = std::fmin(std::fmax(t, 0.0), 1.0);
    Quaternion       other = to;
    double dot = from.w * other.w + from.x * other.x + from.y * other.y + from.z * other.z;
    if (dot < 0.0) {
        other = scaled(other, -1.0);
        dot = -dot;
    }
    dot = std::fmin(std::fmax(dot, -1.0), 1.0);
    const auto blend = [&from, &other](double wFrom, double wOther) {
        return Quaternion{
            from.w * wFrom + other.w * wOther,
            from.x * wFrom + other.x * wOther,
            from.y * wFrom + other.y * wOther,
            from.z * wFrom + other.z * wOther,
        };
    };
    if (dot > 1.0 - EPSILON) {
        const Quaternion blended = blend(1.0 - at, at);
        const double     length = norm(blended);
        return length < EPSILON ? blended : scaled(blended, 1.0 / length);
    }
    const double theta = std::acos(dot);
    const double sinTheta = std::sin(theta);
    return blend(std::sin((1.0 - at) * theta) / sinTheta, std::sin(at * theta) / sinTheta);
}

/// @brief @p nanos as seconds: the whole seconds and the rest converted apart.
inline double secondsOf(int64_t nanos)
{
    constexpr int64_t NANOS_PER_SECOND = 1'000'000'000;
    return static_cast<double>(nanos / NANOS_PER_SECOND)
         + static_cast<double>(nanos % NANOS_PER_SECOND) / 1e9;
}

/// @brief The transform at @p atNanos between @p from at @p fromNanos and @p to at
///        @p toNanos: the translation linearly, the rotation by slerp. The caller keeps
///        fromNanos <= atNanos <= toNanos.
inline Rigid
interpolate(const Rigid& from, const Rigid& to, int64_t fromNanos, int64_t toNanos, int64_t atNanos)
{
    const int64_t range = toNanos - fromNanos;
    if (range == 0) {
        return from;
    }
    const double ratio = secondsOf(atNanos - fromNanos) / secondsOf(range);
    Rigid        result{};
    for (size_t axis = 0; axis < result.translation.size(); ++axis) {
        result.translation[axis] =
            (1.0 - ratio) * from.translation[axis] + ratio * to.translation[axis];
    }
    result.rotation = slerp(from.rotation, to.rotation, ratio);
    return result;
}

}  // namespace hypha::tf::detail
