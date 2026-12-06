#include "hypha/fieldbus.h"

#include "hypha/backend/session.h"
#include "hypha/backend/text_readers.h"

#include <string>
#include <string_view>
#include <utility>

namespace hypha::fieldbus {

namespace {

/// The text of an info field, copied: the library's text is not NUL-terminated.
std::string copied(const char* text, size_t length)
{
    return length == 0 ? std::string() : std::string(text, length);
}

/// A readable address for the bytes of @p bytes: the C ABI refuses null, and an empty span
/// may have none. An empty input is then refused for its size.
const uint8_t* readable(std::span<const uint8_t> bytes)
{
    static constexpr uint8_t NOTHING = 0;
    return bytes.empty() ? &NOTHING : bytes.data();
}

Error refusal(::HyphaStatus status)
{
    return Error{Status(status), backend::lastError()};
}

std::expected<Field, Error>
readField(const HyphaFieldbusManifest* manifest, size_t route, size_t index)
{
    HyphaFieldbusFieldInfo info{};
    const ::HyphaStatus    status = hypha_fieldbus_field_info(manifest, route, index, &info);
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(refusal(status));
    }
    Field field;
    field.msg = copied(info.msg, info.msg_len);
    field.offset = info.offset;
    field.size = info.size;
    field.scalar = static_cast<Scalar>(info.scalar);
    field.bit = info.bit;
    field.bits = info.bits;
    if (info.has_od != 0) {
        field.od = OdAddress{info.od_index, info.od_subindex};
    }
    return field;
}

std::expected<Route, Error> readRoute(const HyphaFieldbusManifest* manifest, size_t index)
{
    HyphaFieldbusRouteInfo info{};
    const ::HyphaStatus    status = hypha_fieldbus_route_info(manifest, index, &info);
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(refusal(status));
    }
    Route route;
    route.index = index;
    route.name = copied(info.name, info.name_len);
    route.shmTopic = copied(info.shm_topic, info.shm_topic_len);
    route.msgType = copied(info.msg_type, info.msg_type_len);
    route.direction = static_cast<Direction>(info.direction);
    route.qosDepth = info.qos_depth;
    route.endpoint = static_cast<EndpointKind>(info.endpoint);
    route.ip = copied(info.ip, info.ip_len);
    route.port = info.port;
    route.minLen = info.min_len;
    route.comId = info.com_id;
    route.periodMs = info.period_ms;
    route.nodeId = info.node_id;
    route.datasetSize = info.dataset_size;
    for (size_t field = 0; field < info.field_count; ++field) {
        std::expected<Field, Error> read = readField(manifest, index, field);
        if (!read.has_value()) {
            return std::unexpected(std::move(read.error()));
        }
        route.fields.push_back(std::move(*read));
    }
    return route;
}

}  // namespace

std::expected<Manifest, Error> Manifest::load(const std::string& path)
{
    Manifest            manifest;
    const ::HyphaStatus status =
        hypha_fieldbus_manifest_load(path.data(), path.size(), manifest.owned.put());
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(refusal(status));
    }
    HyphaFieldbusManifestInfo info{};
    const ::HyphaStatus       read = hypha_fieldbus_manifest_info(manifest.owned.get(), &info);
    if (read != HYPHA_STATUS_OK) {
        return std::unexpected(refusal(read));
    }
    manifest.rate = info.rate_hz;
    manifest.silence = info.silence_ms;
    manifest.stagnation = info.stagnation_ms;
    for (size_t index = 0; index < info.route_count; ++index) {
        std::expected<Route, Error> route = readRoute(manifest.owned.get(), index);
        if (!route.has_value()) {
            return std::unexpected(std::move(route.error()));
        }
        manifest.routeList.push_back(std::move(*route));
    }
    return manifest;
}

std::expected<Plan, Error> Plan::compile(const Manifest& manifest, const Route& route)
{
    HyphaNode* node = backend::nodeHandle();
    if (node == nullptr) {
        return std::unexpected(Error{Status::InvalidState, "no hypha::Node exists"});
    }
    Plan                plan;
    const ::HyphaStatus status =
        hypha_fieldbus_plan_compile(node, manifest.handle(), route.index, plan.owned.put());
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(refusal(status));
    }
    HyphaFieldbusPlanInfo info{};
    const ::HyphaStatus   read = hypha_fieldbus_plan_info(plan.owned.get(), &info);
    if (read != HYPHA_STATUS_OK) {
        return std::unexpected(refusal(read));
    }
    plan.type.dataType = copied(info.data_type, info.data_type_len);
    plan.type.md5 = copied(info.md5, info.md5_len);
    plan.type.definition = copied(info.definition, info.definition_len);
    plan.messageBytes = info.message_len;
    plan.datasetBytes = info.dataset_size;
    return plan;
}

std::expected<size_t, Status>
Plan::receive(std::span<const uint8_t> dataset, std::span<uint8_t> message) const
{
    size_t              written = 0;
    uint8_t             empty = 0;
    const ::HyphaStatus status = hypha_fieldbus_execute_rx(
        this->owned.get(),
        readable(dataset),
        dataset.size(),
        message.empty() ? &empty : message.data(),
        message.size(),
        &written
    );
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(Status(status));
    }
    return written;
}

std::expected<size_t, Status>
Plan::transmit(std::span<const uint8_t> message, std::span<uint8_t> dataset)
{
    size_t              written = 0;
    uint8_t             empty = 0;
    const ::HyphaStatus status = hypha_fieldbus_execute_tx(
        this->owned.get(),
        readable(message),
        message.size(),
        dataset.empty() ? &empty : dataset.data(),
        dataset.size(),
        &written
    );
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(Status(status));
    }
    return written;
}

Health Plan::health() const
{
    HyphaFieldbusHealth health = HYPHA_FIELDBUS_HEALTH_WAITING;
    if (hypha_fieldbus_plan_health(this->owned.get(), &health) != HYPHA_STATUS_OK) {
        return Health::Waiting;
    }
    return static_cast<Health>(health);
}

}  // namespace hypha::fieldbus
