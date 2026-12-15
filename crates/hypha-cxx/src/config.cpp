#include "hypha/config.h"

#include "hypha/backend/config_readers.h"
#include "hypha/backend/session.h"
#include "hypha/backend/text_readers.h"
#include "hypha/config_file.h"
#include "hypha/detail/parameters.h"
#include "hypha/hypha_ffi.h"
#include "hypha/status.h"
#include "hypha/topic.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <format>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace hypha::backend {

const HyphaConfig* configOr(const HyphaConfig* own)
{
    return own != nullptr ? own : configHandle();
}

std::pair<::HyphaStatus, HyphaConfigValue>
readConfigValue(const std::string& name, const HyphaConfig* own)
{
    HyphaConfigValue   value{};
    const HyphaConfig* config = configOr(own);
    if (config == nullptr) {
        return {HYPHA_STATUS_NOT_AVAILABLE, value};
    }
    const ::HyphaStatus result = ::hypha_config_value(config, name.data(), name.size(), &value);
    return {result, value};
}

std::pair<::HyphaStatus, HyphaConfigValue> readListConfigValue(
    const std::string& name, size_t index, const std::string& field, const HyphaConfig* own
)
{
    HyphaConfigValue   value{};
    const HyphaConfig* config = configOr(own);
    if (config == nullptr) {
        return {HYPHA_STATUS_NOT_AVAILABLE, value};
    }
    const ::HyphaStatus result = ::hypha_config_list_value(
        config, name.data(), name.size(), index, field.data(), field.size(), &value
    );
    return {result, value};
}

::HyphaStatus paramListLength(const std::string& name, size_t* outLen, const HyphaConfig* own)
{
    return ::hypha_config_list_len(configOr(own), name.data(), name.size(), outLen);
}

std::vector<std::string> splitLines(const std::string& text)
{
    std::vector<std::string> lines;
    if (text.empty()) {
        return lines;
    }
    size_t start = 0;
    while (start <= text.size()) {
        const size_t newline = text.find('\n', start);
        if (newline == std::string::npos) {
            lines.push_back(text.substr(start));
            break;
        }
        lines.push_back(text.substr(start, newline - start));
        start = newline + 1;
    }
    return lines;
}

std::vector<std::string> unreadParameterKeys(const std::string& prefix, const HyphaConfig* own)
{
    const HyphaConfig* config = configOr(own);
    if (config == nullptr) {
        return {};
    }
    const std::expected<std::string, Status> text = readUnreadKeys(config, prefix);
    return text ? splitLines(*text) : std::vector<std::string>{};
}

std::string withKeyHint(std::string text, const std::string& key, const HyphaConfig* own)
{
    const HyphaConfig* config = configOr(own);
    if (config == nullptr) {
        return text;
    }
    const std::expected<std::string, Status> hint = readKeyHint(config, key);
    if (hint && !hint->empty()) {
        text += " (" + *hint + ")";
    }
    return text;
}

::HyphaStatus
ignoreParameter(const std::string& key, const std::string& reason, const HyphaConfig* own)
{
    const HyphaConfig* config = configOr(own);
    if (config == nullptr) {
        return HYPHA_STATUS_OK;
    }
    return ::hypha_config_ignore(config, key.data(), key.size(), reason.data(), reason.size());
}

std::expected<std::string, Status> resolveConfigKey(const std::string& key, const HyphaConfig* own)
{
    const HyphaConfig* config = configOr(own);
    if (config == nullptr) {
        return std::unexpected(Status(HYPHA_STATUS_INVALID_STATE));
    }
    return readSizedText(::hypha_config_resolve_key, config, key.data(), key.size());
}

Status loadConfigFile(const std::string& path, HyphaConfig** out)
{
    if (path.empty()) {
        return Status(HYPHA_STATUS_INVALID_ARGUMENT);
    }
    return Status(::hypha_config_create(path.data(), path.size(), out));
}

std::expected<std::string, Status> paramTopic(const std::string& name, uint32_t rule, bool output)
{
    HyphaNode* node = nodeHandle();
    if (node == nullptr) {
        return std::unexpected(Status(HYPHA_STATUS_INVALID_STATE));
    }
    const uint32_t direction = output ? HYPHA_PORT_OUTPUT : HYPHA_PORT_INPUT;
    return readParamTopic(node, direction, name, rule);
}

}  // namespace hypha::backend

namespace hypha {

namespace detail {

void reportMalformedParameter(const std::string& name)
{
    throw ParameterError(
        "hypha: parameter '" + name
        + "' is set, but its value has another type than the node asked for, or "
          "is out of that type's range"
    );
}

Status listReadStatus(::HyphaStatus result)
{
    switch (result) {
        case HYPHA_STATUS_OK:
            return Status::Ok;
        case HYPHA_STATUS_NOT_AVAILABLE:
            return Status::NotAvailable;
        default:
            break;
    }
    return Status::InvalidArgument;
}

std::expected<size_t, Status> paramListLength(const std::string& name, const HyphaConfig* own)
{
    size_t              length = 0;
    const ::HyphaStatus result = backend::paramListLength(name, &length, own);
    if (result != HYPHA_STATUS_OK) {
        return std::unexpected(listReadStatus(result));
    }
    return length;
}

std::string storedValueText(const std::pair<::HyphaStatus, HyphaConfigValue>& read)
{
    // The arguments of this read are valid, so a table element read as a value is what the
    // library refused.
    if (read.first == HYPHA_STATUS_INVALID_ARGUMENT) {
        return "a table";
    }
    if (read.first != HYPHA_STATUS_OK) {
        return "no value";
    }
    const HyphaConfigValue& value = read.second;
    switch (value.kind) {
        case HYPHA_CONFIG_VALUE_BOOL:
            return value.bool_value != 0 ? "true" : "false";
        case HYPHA_CONFIG_VALUE_INT:
            return std::format("{}", value.int_value);
        case HYPHA_CONFIG_VALUE_FLOAT:
            return std::format("{}", value.float_value);
        case HYPHA_CONFIG_VALUE_TEXT:
            return "\"" + std::string(value.text, value.text_len) + "\"";
        default:
            break;
    }
    return "an unknown value";
}

std::string TopicSource::describe() const
{
    if (this->fromParam()) {
        return std::string(this->paramIsOutput ? "ports.outputs." : "ports.inputs.")
             + this->paramName;
    }
    return "topic '" + this->literal + "'";
}

void TopicSource::requireSession() const
{
    if (backend::nodeHandle() != nullptr) {
        return;
    }
    const std::string reason = "no session exists; runNode() joins one, and a test can create a "
                               "named hypha::testing::Bus first";
    const std::string text = failureText(this->describe(), Status::InvalidState, reason);
    if (this->fromParam()) {
        throw ConfigError(text, Status::InvalidState, reason);
    }
    throw StatusError(Status::InvalidState, text, reason);
}

std::expected<std::string, Status> TopicSource::resolve() const
{
    if (this->fromParam()) {
        return backend::paramTopic(
            this->paramName,
            this->paramOptional ? HYPHA_PORT_TOPIC_OPTIONAL : HYPHA_PORT_TOPIC_REQUIRED,
            this->paramIsOutput
        );
    }
    if (this->literal.empty()) {
        return std::unexpected(Status::InvalidArgument);
    }
    return this->literal;
}

std::string TopicSource::resolveOrThrow() const
{
    this->requireSession();
    const std::expected<std::string, Status> topic = this->resolve();
    if (topic) {
        return *topic;
    }
    std::string       reason = backend::lastError();
    const std::string text = failureText(this->describe(), topic.error(), reason);
    if (this->fromParam()) {
        throw ConfigError(text, topic.error(), std::move(reason));
    }
    throw StatusError(topic.error(), text, std::move(reason));
}

}  // namespace detail

Status validateTopicName(std::string_view topic)
{
    return hypha_topic_validate_public_name(topic.data(), topic.size()) == HYPHA_STATUS_OK
             ? Status::Ok
             : Status::InvalidTopic;
}

ConfigContext::ConfigContext(const std::string& parameterFile)
{
    bool         created = false;
    std::string  refusal;
    const Status status = backend::initConfig(parameterFile, &created, &refusal);
    this->ownsConfig_ = created;
    if (status != Status::Ok) {
        const std::string context = "configuration '" + parameterFile + "' loading";
        throw StatusError(status, detail::failureText(context, status, refusal), refusal);
    }
}

ConfigContext::~ConfigContext()
{
    if (!this->ownsConfig_) {
        return;
    }
    backend::shutdownConfig();
}

ConfigFile::ConfigFile(const std::string& path)
{
    const Status status = backend::loadConfigFile(path, &this->config_);
    if (status != Status::Ok) {
        throw ConfigError(
            "hypha: '" + path + "' cannot be read as a TOML file (the reason is logged above)"
        );
    }
}

ConfigFile::~ConfigFile()
{
    hypha_config_destroy(this->config_);
}

ConfigView ConfigFile::view(const std::string& prefix) const
{
    return ConfigView(this->config_, prefix);
}

}  // namespace hypha
