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

class ConfigList;
template <typename T>
struct Matrix;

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

    template <typename T, typename Constraint = detail::Unconstrained>
    T required(const std::string& key, const Constraint& constraint = {}) const
    {
        const std::expected<T, Status> value = this->read<T>(key);
        if (!value) {
            this->refuse(key, value.error());
        }
        this->validate(key, *value, constraint);
        return *value;
    }

    template <typename T, typename Constraint = detail::Unconstrained>
        requires requires(const Constraint& constraint, const T& value) {
            constraint.accepts(value);
        }
    std::optional<T> optional(const std::string& key, const Constraint& constraint = {}) const
    {
        const std::expected<T, Status> value = this->read<T>(key);
        if (!value) {
            if (value.error() == Status::NotAvailable) {
                return std::nullopt;
            }
            this->refuse(key, value.error());
        }
        this->validate(key, *value, constraint);
        return *value;
    }

    template <typename T, typename Constraint = detail::Unconstrained>
    T optional(
        const std::string& key, const T& defaultValue, const Constraint& constraint = {}
    ) const
    {
        const std::expected<T, Status> value = this->read<T>(key);
        if (!value) {
            if (value.error() != Status::NotAvailable) {
                this->refuse(key, value.error());
            }
            this->validate(key, defaultValue, constraint);
            return defaultValue;
        }
        this->validate(key, *value, constraint);
        return *value;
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

    /// @brief The array @p key of scalars, in file order, each read as required<T> reads.
    /// @throws ParameterError when unset, when not an array, or when an element is not a T;
    ///         an element's message names `key[index]`.
    template <typename T>
        requires detail::ConfigValueType<T>
    std::vector<T> requiredArray(const std::string& key) const
    {
        std::optional<std::vector<T>> values = this->readArray<T>(key, std::nullopt);
        if (!values) {
            throw ParameterError(this->notSet(key));
        }
        return std::move(*values);
    }

    /// @brief The array @p key of exactly N scalars. @throws ParameterError as above, and
    ///        for any other length: `expected 3 elements, found 4`.
    template <typename T, size_t N>
        requires detail::ConfigValueType<T>
    std::array<T, N> requiredArray(const std::string& key) const
    {
        const std::optional<std::vector<T>> values = this->readArray<T>(key, N);
        if (!values) {
            throw ParameterError(this->notSet(key));
        }
        return detail::toArray<T, N>(*values);
    }

    /// @brief requiredArray<T>(), or no value when @p key is not set. A key that is set and
    ///        malformed throws.
    template <typename T>
        requires detail::ConfigValueType<T>
    std::optional<std::vector<T>> optionalArray(const std::string& key) const
    {
        return this->readArray<T>(key, std::nullopt);
    }

    /// @brief requiredArray<T, N>(), or no value when @p key is not set.
    template <typename T, size_t N>
        requires detail::ConfigValueType<T>
    std::optional<std::array<T, N>> optionalArray(const std::string& key) const
    {
        const std::optional<std::vector<T>> values = this->readArray<T>(key, N);
        if (!values) {
            return std::nullopt;
        }
        return detail::toArray<T, N>(*values);
    }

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

    template <typename T>
    std::optional<std::vector<T>>
    readArray(const std::string& key, std::optional<size_t> expected) const
    {
        const std::string                   listName = this->name(key);
        const std::expected<size_t, Status> length =
            detail::paramListLength(listName, this->config_);
        if (!length) {
            if (length.error() == Status::NotAvailable) {
                return std::nullopt;
            }
            throw ParameterError("hypha: parameter '" + listName + "' is not a list");
        }
        const bool wrongLength = expected.has_value() && *expected != *length;
        if (wrongLength) {
            throw ParameterError(
                "hypha: parameter '" + listName + "': expected " + std::to_string(*expected)
                + " elements, found " + std::to_string(*length)
            );
        }
        std::vector<T> values;
        values.reserve(*length);
        for (size_t index = 0; index < *length; ++index) {
            const std::expected<T, Status> element =
                detail::paramListAt<T>(listName, index, {}, this->config_);
            if (!element) {
                throw ParameterError(
                    detail::arrayElementRefusal<T>(listName, index, this->config_)
                );
            }
            values.push_back(*element);
        }
        return values;
    }

    template <typename T>
    std::expected<T, Status> read(const std::string& key) const
    {
        if (this->index_) {
            return detail::paramListAt<T>(this->prefix_, *this->index_, key, this->config_);
        }
        T                      value{};
        const HyphaParamResult result =
            detail::readParameterValue<T>(this->name(key), value, this->config_);
        if (result != HYPHA_PARAM_RESULT_OK) {
            return std::unexpected(detail::listReadStatus(result));
        }
        return value;
    }

    std::string notSet(const std::string& key) const
    {
        return backend::withKeyHint(
            "hypha: required parameter not set: " + this->name(key), this->name(key), this->config_
        );
    }

    [[noreturn]] void refuse(const std::string& key, Status status) const
    {
        if (status == Status::NotAvailable) {
            throw ParameterError(this->notSet(key));
        }
        detail::reportMalformedParameter(this->name(key));
    }

    template <typename T, typename Constraint>
    void validate(const std::string& key, const T& value, const Constraint& constraint) const
    {
        if (!constraint.accepts(value)) {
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
