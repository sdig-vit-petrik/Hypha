#pragma once

#include "hypha/backend/config_readers.h"
#include "hypha/backend/session.h"
#include "hypha/constraints.h"
#include "hypha/detail/parameters.h"

#include <array>
#include <concepts>
#include <cstddef>
#include <cstdint>
#include <iterator>
#include <optional>
#include <stdexcept>
#include <string>
#include <type_traits>
#include <utility>
#include <vector>

namespace hypha {

class ConfigFile;
class ConfigList;

/// A scalar configuration scope, or one indexed table entry, of the process's configuration
/// or of a ConfigFile.
class ConfigView
{
  public:
    explicit ConfigView(std::string prefix = {}) : prefix_(std::move(prefix))
    {
    }

    ConfigView(std::string list, size_t index) : prefix_(std::move(list)), index_(index)
    {
    }

    std::string name(const std::string& key = {}) const
    {
        std::string result = this->prefix_;
        if (this->index_) {
            result += "[" + std::to_string(*this->index_) + "]";
        }
        if (result.empty()) {
            return key;
        }
        if (!key.empty()) {
            result += "." + key;
        }
        return result;
    }

    /// @brief The last segment of this scope's name, `cmd_vel` for
    ///        `config("ports.inputs.cmd_vel")`; the index in brackets for a list entry.
    std::string key() const
    {
        if (this->index_) {
            return "[" + std::to_string(*this->index_) + "]";
        }
        return this->prefix_.substr(this->prefix_.rfind('.') + 1);
    }

    /// @brief The value of @p key. T is bool, an integer, float, double or std::string, or an
    ///        array of these: std::vector<U>, or std::array<U, N> for exactly N elements.
    ///        @p constraint checks the value, or each element of an array.
    /// @throws ParameterError when the key is not set, holds another type or length, or is
    ///         refused by the constraint. The text names the key, and `key[index]` for an element.
    template <typename T, typename Constraint = detail::Unconstrained>
    T required(const std::string& key, const Constraint& constraint = {}) const
    {
        std::optional<T> value = this->optional<T>(key, constraint);
        if (!value) {
            throw ParameterError(
                backend::withKeyHint(
                    "hypha: required parameter not set: " + this->name(key),
                    this->name(key),
                    this->config_
                )
            );
        }
        return *std::move(value);
    }

    /// @brief required(), or no value when @p key is not set. A key that is set and malformed
    ///        throws.
    template <typename T>
    std::optional<T> optional(const std::string& key) const
    {
        return this->optional<T>(key, detail::Unconstrained{});
    }

    template <typename T, detail::ParameterConstraint<T> Constraint>
    std::optional<T> optional(const std::string& key, const Constraint& constraint) const
    {
        std::optional<T> value = this->read<T>(key);
        if (value) {
            this->validate(key, *value, constraint);
        }
        return value;
    }

    /// @brief required(), or @p defaultValue when @p key is not set. The constraint checks the
    ///        default too.
    template <typename T, typename Constraint = detail::Unconstrained>
    T optional(
        const std::string& key, const T& defaultValue, const Constraint& constraint = {}
    ) const
    {
        T value = this->read<T>(key).value_or(defaultValue);
        this->validate(key, value, constraint);
        return value;
    }

    /// @brief The required file name @p key, resolved against the directory of the file
    ///        that wrote it; an absolute name stays. @throws ParameterError when unset,
    ///        empty or not text.
    std::string path(const std::string& key) const
    {
        // Refuses a value that is unset, empty or not text; the resolved name is used.
        static_cast<void>(this->required<std::string>(key, constraints::nonempty()));
        const std::expected<std::string, Status> resolved =
            backend::resolveConfigKey(this->name(key), this->config_);
        if (!resolved) {
            throw ParameterError(
                "hypha: parameter '" + this->name(key) + "' is not a usable file name"
            );
        }
        return *resolved;
    }

    /// @brief The list @p key, of scalars or of tables, also inside a list entry.
    /// @throws ParameterError when not a list, or unset.
    ConfigList list(const std::string& key) const;

    /// @brief The keys under this view that nothing read and nothing ignored, sorted.
    std::vector<std::string> unreadKeys() const
    {
        return backend::unreadParameterKeys(this->name(), this->config_);
    }

    /// @brief Marks the key or table @p keyOrPrefix as read by a branch the code did not
    ///        take, for @p reason: it leaves unreadKeys(), logged once at info. An
    ///        absent key is fine. @throws ParameterError for an empty key or reason.
    void ignore(const std::string& keyOrPrefix, const std::string& reason) const
    {
        const std::string key = this->name(keyOrPrefix);
        if (backend::ignoreParameter(key, reason, this->config_) != HYPHA_STATUS_OK) {
            throw ParameterError(
                "hypha: parameter '" + key + "' needs a key and a reason to ignore"
            );
        }
    }

  private:
    friend class ConfigFile;
    friend class ConfigList;

    ConfigView(const HyphaConfig* config, std::string prefix, std::optional<size_t> index = {})
        : prefix_(std::move(prefix)), index_(index), config_(config)
    {
    }

    /// The value of @p key, or none when it is not set. @throws ParameterError when malformed.
    template <typename T>
    std::optional<T> read(const std::string& key) const
    {
        static_assert(
            detail::ConfigValueType<detail::ParameterElement<T>>,
            "a parameter is bool, an integer, float, double or std::string, or a std::vector or "
            "std::array of these"
        );
        if constexpr (detail::ParameterShape<T>::isArray) {
            return this->readArray<T>(key);
        } else {
            const std::expected<T, Status> value = this->readScalar<T>(key);
            if (value) {
                return *value;
            }
            if (value.error() == Status::NotAvailable) {
                return std::nullopt;
            }
            detail::reportMalformedParameter(this->name(key));
        }
    }

    template <typename T>
    std::expected<T, Status> readScalar(const std::string& key) const
    {
        if (this->index_) {
            return detail::paramListAt<T>(this->prefix_, *this->index_, key, this->config_);
        }
        T                   value{};
        const ::HyphaStatus result =
            detail::readParameterValue<T>(this->name(key), value, this->config_);
        if (result != HYPHA_STATUS_OK) {
            return std::unexpected(detail::listReadStatus(result));
        }
        return value;
    }

    template <typename T>
    std::optional<T> readArray(const std::string& key) const
    {
        using Element = detail::ParameterElement<T>;
        const std::string                   listName = this->name(key);
        const std::expected<size_t, Status> length =
            detail::paramListLength(listName, this->config_);
        if (!length) {
            if (length.error() == Status::NotAvailable) {
                return std::nullopt;
            }
            throw ParameterError("hypha: parameter '" + listName + "' is not a list");
        }
        T values{};
        if constexpr (std::is_same_v<T, std::vector<Element>>) {
            values.resize(*length);
        }
        if (values.size() != *length) {
            throw ParameterError(
                "hypha: parameter '" + listName + "': expected " + std::to_string(values.size())
                + " elements, found " + std::to_string(*length)
            );
        }
        for (size_t index = 0; index < *length; ++index) {
            const std::expected<Element, Status> element =
                detail::paramListAt<Element>(listName, index, {}, this->config_);
            if (!element) {
                throw ParameterError(
                    detail::arrayElementRefusal<Element>(listName, index, this->config_)
                );
            }
            values[index] = *element;
        }
        return values;
    }

    template <typename T, typename Constraint>
    void validate(const std::string& key, const T& value, const Constraint& constraint) const
    {
        if constexpr (detail::ParameterShape<T>::isArray) {
            for (size_t index = 0; index < value.size(); ++index) {
                const detail::ParameterElement<T>& element = value[index];
                this->validate(key + "[" + std::to_string(index) + "]", element, constraint);
            }
        } else if (!constraint.accepts(value)) {
            throw ParameterError(
                "hypha: parameter '" + this->name(key) + "' " + constraint.description
            );
        }
    }

    std::string           prefix_;
    std::optional<size_t> index_;
    /// The ConfigFile read, or null for the configuration of the process.
    const HyphaConfig* config_{nullptr};
};

inline ConfigView config(const std::string& prefix = {})
{
    return ConfigView(prefix);
}

}  // namespace hypha

#include "hypha/config_file.h"
#include "hypha/config_list.h"
