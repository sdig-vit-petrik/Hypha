#pragma once

#include "hypha_base/bridge.h"

#include <algorithm>
#include <concepts>
#include <cstdint>
#include <format>
#include <initializer_list>
#include <stdexcept>
#include <string>
#include <string_view>
#include <type_traits>
#include <utility>
#include <vector>

namespace hypha {

namespace constraints {

struct Number
{
    bridge::NumberKind kind;
    double             minimum{0.0};
    double             maximum{0.0};
    std::string        description;

    template <std::floating_point T>
    bool accepts(T value) const
    {
        return bridge::param_validate_number(value, this->kind, this->minimum, this->maximum);
    }
};

inline Number finite()
{
    return {bridge::NumberKind::Finite, 0, 0, "must be finite"};
}

inline Number positive()
{
    return {bridge::NumberKind::Positive, 0, 0, "must be finite and positive"};
}

inline Number nonNegative()
{
    return {bridge::NumberKind::NonNegative, 0, 0, "must be finite and non-negative"};
}

inline Number negative()
{
    return {bridge::NumberKind::Negative, 0, 0, "must be finite and negative"};
}

inline Number nonPositive()
{
    return {bridge::NumberKind::NonPositive, 0, 0, "must be finite and non-positive"};
}

inline Number range(double minimum, double maximum)
{
    return {
        bridge::NumberKind::Range,
        minimum,
        maximum,
        std::format("must be finite and in [{}, {}]", minimum, maximum)
    };
}

/// Inclusive integer bounds, compared exactly whatever the integer width and signedness.
struct IntegerRange
{
    std::int64_t minimum{0};
    std::int64_t maximum{0};
    std::string  description;

    template <std::integral T>
    bool accepts(T value) const
    {
        const bool atLeastMinimum = std::cmp_greater_equal(value, this->minimum);
        const bool atMostMaximum = std::cmp_less_equal(value, this->maximum);
        return atLeastMinimum && atMostMaximum;
    }

    template <std::floating_point T>
    bool accepts(T value) const
    {
        const Number bounds =
            range(static_cast<double>(this->minimum), static_cast<double>(this->maximum));
        return bounds.accepts(value);
    }
};

/// @brief The inclusive range [@p minimum, @p maximum] for an integer parameter:
///        `required<uint8_t>("channels", constraints::range(1, 8))`.
/// @throws std::invalid_argument when a bound does not fit int64_t.
template <std::integral Minimum, std::integral Maximum>
IntegerRange range(Minimum minimum, Maximum maximum)
{
    const bool boundsFit =
        std::in_range<std::int64_t>(minimum) && std::in_range<std::int64_t>(maximum);
    if (!boundsFit) {
        throw std::invalid_argument("hypha: an integer range bound does not fit int64_t");
    }
    return {
        static_cast<std::int64_t>(minimum),
        static_cast<std::int64_t>(maximum),
        std::format("must be in [{}, {}]", minimum, maximum)
    };
}

struct Nonempty
{
    const char* description{"must not be empty"};

    bool accepts(const std::string& value) const
    {
        return bridge::param_validate_nonempty(bridge::bytes(value));
    }
};

inline Nonempty nonempty()
{
    return {};
}

}  // namespace constraints

namespace detail {
struct Unconstrained
{
    const char* description{""};

    template <typename T>
    bool accepts(const T&) const
    {
        return true;
    }
};
}  // namespace detail

}  // namespace hypha
