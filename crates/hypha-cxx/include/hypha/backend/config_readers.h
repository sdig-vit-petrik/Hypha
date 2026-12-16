#pragma once

#include "hypha/hypha_ffi.h"
#include "hypha/status.h"
#include "hypha_base/bridge.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <string>
#include <vector>

namespace hypha::backend {

/// @brief @p own, or the active configuration of the process (configHandle()) when null.
const bridge::Config* configOr(const bridge::Config* own);

/// @brief The stored value of scalar parameter @p name in @p own (null: active configuration).
///        Without a configuration the status is NOT_AVAILABLE.
bridge::ConfigValue readConfigValue(const std::string& name, const bridge::Config* own = nullptr);

/// @brief The stored value of element @p index of list @p name, or of its @p field.
bridge::ConfigValue readListConfigValue(
    const std::string&    name,
    size_t                index,
    const std::string&    field,
    const bridge::Config* own = nullptr
);

/// @brief The length of the TOML array @p name. A missing name is NOT_AVAILABLE, a scalar
///        INVALID_ARGUMENT.
::HyphaStatus
paramListLength(const std::string& name, size_t* outLen, const bridge::Config* own = nullptr);

/// The lines of @p text, which is empty for no line.
std::vector<std::string> splitLines(const std::string& text);

/// @brief Every unread key under @p prefix in the active configuration, sorted.
std::vector<std::string>
unreadParameterKeys(const std::string& prefix, const bridge::Config* own = nullptr);

/// @brief @p text, then ` (found in [table])` when the file sets @p key in another scope.
std::string
withKeyHint(std::string text, const std::string& key, const bridge::Config* own = nullptr);

/// @brief Marks @p key, a key or a table, as set on purpose and not read, for @p reason. False
///        for an empty key or reason.
bool ignoreParameter(
    const std::string& key, const std::string& reason, const bridge::Config* own = nullptr
);

/// @brief The file name that text parameter @p key holds, resolved against the file's directory.
std::expected<std::string, Status>
resolveConfigKey(const std::string& key, const bridge::Config* own = nullptr);

/// @brief A TOML file at @p path loaded apart from the process configuration, owned by the box.
std::expected<rust::Box<bridge::Config>, Status> loadConfigFile(const std::string& path);

/// The topic of the port `name` in `ports.inputs.<name>`, or `ports.outputs.<name>`. A refusal
/// also writes its reason to @p reason when that is not null.
std::expected<std::string, Status>
paramTopic(const std::string& name, bridge::TopicRule rule, bool output, std::string* reason);

}  // namespace hypha::backend
