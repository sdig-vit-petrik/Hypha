#pragma once

/// @file
/// The typed reads and validation under hypha::config(). Internal: config.h is the API.

#include "hypha/backend/config_readers.h"
#include "hypha/backend/session.h"
#include "hypha/backend/text_readers.h"
#include "hypha/status.h"

#include <array>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <expected>
#include <format>
#include <limits>
#include <optional>
#include <stdexcept>
#include <string>
#include <type_traits>
#include <utility>
#include <vector>

namespace hypha {

/// @brief A parameter that is missing, of the wrong type or outside its constraint.
class ParameterError : public ConfigError
{
  public:
    using ConfigError::ConfigError;
};

namespace detail {

/// An integer type config() reads: not bool and not a character type.
template <typename T>
concept ParamInteger = std::is_integral_v<T> && !std::is_same_v<T, bool> && !std::is_same_v<T, char>
                    && !std::is_same_v<T, wchar_t> && !std::is_same_v<T, char8_t>
                    && !std::is_same_v<T, char16_t> && !std::is_same_v<T, char32_t>;

/// The types a parameter read converts to: bool, an integer, float, double or std::string.
template <typename T>
concept ConfigValueType =
    std::is_same_v<T, bool> || std::is_same_v<T, float> || std::is_same_v<T, double>
    || std::is_same_v<T, std::string> || ParamInteger<T>;

/// The scalar that a parameter of type T holds: T itself, or the element of an array.
template <typename T>
struct ParameterShape
{
    using Element = T;
    static constexpr bool isArray = false;
};

template <typename T>
struct ParameterShape<std::vector<T>>
{
    using Element = T;
    static constexpr bool isArray = true;
};

template <typename T, size_t N>
struct ParameterShape<std::array<T, N>>
{
    using Element = T;
    static constexpr bool isArray = true;
};

template <typename T>
using ParameterElement = typename ParameterShape<T>::Element;

/// A constraint on a parameter of type T; it checks the scalar, or each element.
template <typename C, typename T>
concept ParameterConstraint =
    requires(const C& constraint, const ParameterElement<T>& value) { constraint.accepts(value); };

/// @brief The stored value as T, or std::nullopt for another kind or a value out of the
///        range of T. A double also reads a whole number.
template <typename T>
std::optional<T> convertConfigValue(const HyphaConfigValue& value)
{
    static_assert(
        ConfigValueType<T>, "parameters read bool, an integer, float, double or std::string"
    );
    if constexpr (std::is_same_v<T, bool>) {
        if (value.kind == HYPHA_CONFIG_VALUE_BOOL) {
            return value.bool_value != 0;
        }
        return std::nullopt;
    } else if constexpr (ParamInteger<T>) {
        const bool fits = value.kind == HYPHA_CONFIG_VALUE_INT && std::in_range<T>(value.int_value);
        if (fits) {
            return static_cast<T>(value.int_value);
        }
        return std::nullopt;
    } else if constexpr (std::is_same_v<T, double>) {
        if (value.kind == HYPHA_CONFIG_VALUE_FLOAT) {
            return value.float_value;
        }
        if (value.kind == HYPHA_CONFIG_VALUE_INT) {
            return static_cast<double>(value.int_value);
        }
        return std::nullopt;
    } else if constexpr (std::is_same_v<T, float>) {
        const std::optional<double> number = convertConfigValue<double>(value);
        if (!number) {
            return std::nullopt;
        }
        const float narrowed = static_cast<float>(*number);
        const bool  overflowed = std::isfinite(*number) && !std::isfinite(narrowed);
        if (overflowed) {
            return std::nullopt;
        }
        return narrowed;
    } else {
        static_assert(std::is_same_v<T, std::string>);
        if (value.kind != HYPHA_CONFIG_VALUE_TEXT) {
            return std::nullopt;
        }
        if (value.text_len == 0) {
            return std::string{};
        }
        return std::string(value.text, value.text_len);
    }
}

[[noreturn]] void reportMalformedParameter(const std::string& name);

/// A missing list, index or field is NotAvailable; a wrong kind is InvalidArgument.
Status listReadStatus(::HyphaStatus result);

/// @brief Read the scalar parameter @p name into @p out. A value of another type, or out of
///        the range of T, is INVALID_ARGUMENT and leaves @p out unchanged; a missing one is
///        NOT_AVAILABLE.
template <typename T>
::HyphaStatus readParameterValue(const std::string& name, T& out, const HyphaConfig* own = nullptr)
{
    using Read = std::pair<::HyphaStatus, HyphaConfigValue>;
    const Read              read = backend::readConfigValue(name, own);
    const ::HyphaStatus     result = read.first;
    const HyphaConfigValue& stored = read.second;
    if (result != HYPHA_STATUS_OK) {
        return result;
    }
    const std::optional<T> converted = convertConfigValue<T>(stored);
    if (!converted) {
        return HYPHA_STATUS_INVALID_ARGUMENT;
    }
    out = *converted;
    return HYPHA_STATUS_OK;
}

/// @brief Read element @p index of the list @p name, or its @p field, as readParameterValue.
template <typename T>
::HyphaStatus readListValue(
    const std::string& name,
    size_t             index,
    const std::string& field,
    T&                 out,
    const HyphaConfig* own = nullptr
)
{
    using Read = std::pair<::HyphaStatus, HyphaConfigValue>;
    const Read              read = backend::readListConfigValue(name, index, field, own);
    const ::HyphaStatus     result = read.first;
    const HyphaConfigValue& stored = read.second;
    if (result != HYPHA_STATUS_OK) {
        return result;
    }
    const std::optional<T> converted = convertConfigValue<T>(stored);
    if (!converted) {
        return HYPHA_STATUS_INVALID_ARGUMENT;
    }
    out = *converted;
    return HYPHA_STATUS_OK;
}

/// @brief Number of elements in the TOML array `name`. A missing name is NotAvailable, a
///        scalar InvalidArgument.
std::expected<size_t, Status>
paramListLength(const std::string& name, const HyphaConfig* own = nullptr);

/// @brief Element `index` of the TOML array `name`, typed as T. A table element is read
///        through `field`, a dotted name such as "limits.max". Nested arrays are not
///        supported. A missing index or field is NotAvailable; a wrong kind or range
///        InvalidArgument.
template <typename T>
std::expected<T, Status> paramListAt(
    const std::string& name,
    size_t             index,
    const std::string& field = {},
    const HyphaConfig* own = nullptr
)
{
    static_assert(
        ConfigValueType<T>,
        "ConfigView element reads take bool, an integer, float, double or std::string"
    );
    T                   value{};
    const ::HyphaStatus result = readListValue<T>(name, index, field, value, own);
    if (result != HYPHA_STATUS_OK) {
        return std::unexpected(listReadStatus(result));
    }
    return value;
}

template <typename T>
std::string expectedKindText()
{
    static_assert(ConfigValueType<T>);
    if constexpr (std::is_same_v<T, bool>) {
        return "a boolean";
    } else if constexpr (std::is_same_v<T, std::string>) {
        return "text";
    } else if constexpr (std::is_same_v<T, double>) {
        return "a number";
    } else if constexpr (std::is_same_v<T, float>) {
        return "a number that fits a float";
    } else if constexpr (std::is_signed_v<T>) {
        return std::format(
            "an integer in [{}, {}]",
            static_cast<int64_t>(std::numeric_limits<T>::min()),
            static_cast<int64_t>(std::numeric_limits<T>::max())
        );
    } else {
        return std::format(
            "an integer in [{}, {}]",
            static_cast<uint64_t>(std::numeric_limits<T>::min()),
            static_cast<uint64_t>(std::numeric_limits<T>::max())
        );
    }
}

std::string storedValueText(const std::pair<::HyphaStatus, HyphaConfigValue>& read);

template <typename T>
std::string
arrayElementRefusal(const std::string& list, size_t index, const HyphaConfig* own = nullptr)
{
    const std::pair<::HyphaStatus, HyphaConfigValue> read =
        backend::readListConfigValue(list, index, std::string{}, own);
    return "hypha: parameter '" + list + "[" + std::to_string(index) + "]': expected "
         + expectedKindText<T>() + ", found " + storedValueText(read);
}

}  // namespace detail

}  // namespace hypha
