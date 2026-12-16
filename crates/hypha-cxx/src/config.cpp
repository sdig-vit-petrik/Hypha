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

const bridge::Config* configOr(const bridge::Config* own)
{
    return own != nullptr ? own : configHandle();
}

bridge::ConfigValue readConfigValue(const std::string& name, const bridge::Config* own)
{
    const bridge::Config* config = configOr(own);
    if (config == nullptr) {
        bridge::ConfigValue none{};
        none.status.code = HYPHA_STATUS_NOT_AVAILABLE;
        return none;
    }
    return bridge::config_value(*config, bridge::bytes(name));
}

bridge::ConfigValue readListConfigValue(
    const std::string& name, size_t index, const std::string& field, const bridge::Config* own
)
{
    const bridge::Config* config = configOr(own);
    if (config == nullptr) {
        bridge::ConfigValue none{};
        none.status.code = HYPHA_STATUS_NOT_AVAILABLE;
        return none;
    }
    return bridge::config_list_value(*config, bridge::bytes(name), index, bridge::bytes(field));
}

::HyphaStatus paramListLength(const std::string& name, size_t* outLen, const bridge::Config* own)
{
    const bridge::Config* config = configOr(own);
    if (config == nullptr) {
        return HYPHA_STATUS_INVALID_ARGUMENT;
    }
    const bridge::ConfigLen length = bridge::config_list_len(*config, bridge::bytes(name));
    *outLen = length.len;
    return bridge::code(length.status);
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

std::vector<std::string> unreadParameterKeys(const std::string& prefix, const bridge::Config* own)
{
    const bridge::Config* config = configOr(own);
    if (config == nullptr) {
        return {};
    }
    const std::expected<std::string, Status> text = readUnreadKeys(*config, prefix);
    return text ? splitLines(*text) : std::vector<std::string>{};
}

std::string withKeyHint(std::string text, const std::string& key, const bridge::Config* own)
{
    const bridge::Config* config = configOr(own);
    if (config == nullptr) {
        return text;
    }
    const std::expected<std::string, Status> hint = readKeyHint(*config, key);
    if (hint && !hint->empty()) {
        text += " (" + *hint + ")";
    }
    return text;
}

bool ignoreParameter(const std::string& key, const std::string& reason, const bridge::Config* own)
{
    const bridge::Config* config = configOr(own);
    if (config == nullptr) {
        return true;
    }
    return bridge::config_ignore(*config, bridge::bytes(key), bridge::bytes(reason));
}

std::expected<std::string, Status>
resolveConfigKey(const std::string& key, const bridge::Config* own)
{
    const bridge::Config* config = configOr(own);
    if (config == nullptr) {
        return std::unexpected(Status(HYPHA_STATUS_INVALID_STATE));
    }
    return textOf(bridge::config_resolve_key(*config, bridge::bytes(key)));
}

std::expected<rust::Box<bridge::Config>, Status> loadConfigFile(const std::string& path)
{
    if (path.empty()) {
        return std::unexpected(Status(HYPHA_STATUS_INVALID_ARGUMENT));
    }
    bridge::ConfigCreated                    created = bridge::config_create(bridge::bytes(path));
    std::optional<rust::Box<bridge::Config>> config = bridge::adopt(created.config);
    if (!config) {
        return std::unexpected(Status(bridge::code(created.status)));
    }
    return std::move(*config);
}

std::expected<std::string, Status>
paramTopic(const std::string& name, bridge::TopicRule rule, bool output, std::string* reason)
{
    const bridge::Node* node = sessionNode();
    if (node == nullptr) {
        return std::unexpected(Status(HYPHA_STATUS_INVALID_STATE));
    }
    const bridge::PortDirection direction =
        output ? bridge::PortDirection::Output : bridge::PortDirection::Input;
    return readParamTopic(*node, direction, name, rule, reason);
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

std::expected<size_t, Status> paramListLength(const std::string& name, const bridge::Config* own)
{
    size_t              length = 0;
    const ::HyphaStatus result = backend::paramListLength(name, &length, own);
    if (result != HYPHA_STATUS_OK) {
        return std::unexpected(listReadStatus(result));
    }
    return length;
}

std::string storedValueText(const bridge::ConfigValue& value)
{
    // The arguments of this read are valid, so a table element read as a value is what the
    // library refused.
    if (value.status.code == HYPHA_STATUS_INVALID_ARGUMENT) {
        return "a table";
    }
    if (value.status.code != HYPHA_STATUS_OK) {
        return "no value";
    }
    switch (value.kind) {
        case bridge::ConfigKind::Bool:
            return value.bool_value ? "true" : "false";
        case bridge::ConfigKind::Int:
            return std::format("{}", value.int_value);
        case bridge::ConfigKind::Float:
            return std::format("{}", value.float_value);
        case bridge::ConfigKind::Text:
            return "\"" + static_cast<std::string>(value.text) + "\"";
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
    if (backend::sessionNode() != nullptr) {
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

std::expected<std::string, Status> TopicSource::resolve(std::string* reason) const
{
    if (this->fromParam()) {
        return backend::paramTopic(
            this->paramName,
            this->paramOptional ? bridge::TopicRule::Optional : bridge::TopicRule::Required,
            this->paramIsOutput,
            reason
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
    std::string                              reason;
    const std::expected<std::string, Status> topic = this->resolve(&reason);
    if (topic) {
        return *topic;
    }
    const std::string text = failureText(this->describe(), topic.error(), reason);
    if (this->fromParam()) {
        throw ConfigError(text, topic.error(), std::move(reason));
    }
    throw StatusError(topic.error(), text, std::move(reason));
}

}  // namespace detail

Status validateTopicName(std::string_view topic)
{
    return bridge::topic_validate_public_name(bridge::bytes(topic)) ? Status::Ok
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

namespace {

rust::Box<bridge::Config> loadOrThrow(const std::string& path)
{
    std::expected<rust::Box<bridge::Config>, Status> loaded = backend::loadConfigFile(path);
    if (!loaded) {
        throw ConfigError(
            "hypha: '" + path + "' cannot be read as a TOML file (the reason is logged above)"
        );
    }
    return std::move(*loaded);
}

}  // namespace

ConfigFile::ConfigFile(const std::string& path) : config_(loadOrThrow(path))
{
}

ConfigFile::~ConfigFile() = default;

ConfigView ConfigFile::view(const std::string& prefix) const
{
    return ConfigView(&*this->config_, prefix);
}

}  // namespace hypha
