#pragma once

#include "hypha/hypha_ffi.h"
#include "hypha/status.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <string>
#include <utility>
#include <vector>

namespace hypha::backend {

/// @brief @p own, or the active configuration of the process (configHandle()) when null.
const HyphaConfig* configOr(const HyphaConfig* own);

/// @brief The stored value of scalar parameter @p name in @p own (null: active configuration).
std::pair<::HyphaStatus, HyphaConfigValue>
readConfigValue(const std::string& name, const HyphaConfig* own = nullptr);

/// @brief The stored value of element @p index of list @p name, or of its @p field.
std::pair<::HyphaStatus, HyphaConfigValue> readListConfigValue(
    const std::string& name,
    size_t             index,
    const std::string& field,
    const HyphaConfig* own = nullptr
);

/// @brief The length of the TOML array @p name. A missing name is NOT_AVAILABLE, a scalar
///        INVALID_ARGUMENT.
::HyphaStatus
paramListLength(const std::string& name, size_t* outLen, const HyphaConfig* own = nullptr);

/// The lines of @p text, which is empty for no line.
std::vector<std::string> splitLines(const std::string& text);

/// @brief Every unread key under @p prefix in the active configuration, sorted.
std::vector<std::string>
unreadParameterKeys(const std::string& prefix, const HyphaConfig* own = nullptr);

/// @brief @p text, then ` (found in [table])` when the file sets @p key in another scope.
std::string withKeyHint(std::string text, const std::string& key, const HyphaConfig* own = nullptr);

/// @brief Marks @p key, a key or a table, as set on purpose and not read, for @p reason.
::HyphaStatus ignoreParameter(
    const std::string& key, const std::string& reason, const HyphaConfig* own = nullptr
);

/// @brief The file name that text parameter @p key holds, resolved against the file's directory.
std::expected<std::string, Status>
resolveConfigKey(const std::string& key, const HyphaConfig* own = nullptr);

/// @brief A TOML file at @p path loaded apart from the process configuration.
Status loadConfigFile(const std::string& path, HyphaConfig** out);

/// The topic of the port `name` in `ports.inputs.<name>`, or `ports.outputs.<name>`.
std::expected<std::string, Status> paramTopic(const std::string& name, uint32_t rule, bool output);

}  // namespace hypha::backend
