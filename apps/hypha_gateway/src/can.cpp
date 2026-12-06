#include "hypha_gateway/can.h"

#include <algorithm>
#include <charconv>
#include <set>
#include <span>
#include <string>
#include <string_view>
#include <utility>

namespace hypha::gateway {

namespace {

struct OdAddress
{
    uint16_t index{0};
    uint8_t  subindex{0};
};

std::optional<OdAddress> parseOdAddress(std::string_view text)
{
    const size_t colon = text.find(':');
    if (colon == std::string_view::npos) {
        return std::nullopt;
    }
    std::string_view indexText = text.substr(0, colon);
    std::string_view subText = text.substr(colon + 1);
    if (!indexText.starts_with("0x")) {
        return std::nullopt;
    }
    indexText.remove_prefix(2);
    if (subText.starts_with("0x")) {
        subText.remove_prefix(2);
    }
    if (indexText.empty() || subText.empty()) {
        return std::nullopt;
    }
    uint16_t index = 0;
    const auto [indexEnd, indexErr] =
        std::from_chars(indexText.data(), indexText.data() + indexText.size(), index, 16);
    if (indexErr != std::errc{} || indexEnd != indexText.data() + indexText.size()) {
        return std::nullopt;
    }
    uint8_t subindex = 0;
    const auto [subEnd, subErr] =
        std::from_chars(subText.data(), subText.data() + subText.size(), subindex, 16);
    if (subErr != std::errc{} || subEnd != subText.data() + subText.size()) {
        return std::nullopt;
    }
    return OdAddress{index, subindex};
}

}  // namespace

CanBridge::~CanBridge()
{
    if (this->driver == nullptr) {
        return;
    }
    for (const auto& [nodeId, users] : this->openNodes) {
        if (users > 0) {
            this->driver->close(nodeId);
        }
    }
}

std::expected<RouteId, fieldbus::Error> CanBridge::add(const fieldbus::Route& route)
{
    if (route.endpoint.kind != this->kind()) {
        return std::unexpected(
            fieldbus::Error{
                Status::InvalidArgument, "route `" + route.name + "` is not a CANopen route"
            }
        );
    }
    if (route.endianness != fieldbus::Endianness::Little) {
        return std::unexpected(
            fieldbus::Error{
                Status::InvalidArgument,
                "route `" + route.name + "`: a CANopen route is little-endian"
            }
        );
    }
    EndpointParams params(route);
    auto           nodeValue = params.requiredInt("node_id", 1, 127);
    if (!nodeValue.has_value()) {
        return std::unexpected(std::move(nodeValue.error()));
    }
    if (auto done = params.finish(); !done.has_value()) {
        return std::unexpected(std::move(done.error()));
    }
    if (route.fields.empty()) {
        return std::unexpected(
            fieldbus::Error{
                Status::InvalidArgument,
                "route `" + route.name
                    + "`: a CANopen route requires `[[routes.fields]]` with `address`"
            }
        );
    }
    std::vector<OdEntry>                   entries;
    std::set<std::pair<uint16_t, uint8_t>> seen;
    entries.reserve(route.fields.size());
    for (const fieldbus::Field& field : route.fields) {
        if (!field.address.has_value()) {
            return std::unexpected(
                fieldbus::Error{
                    Status::InvalidArgument,
                    "route `" + route.name + "` field `" + field.msg + "`: `address` is required"
                }
            );
        }
        const std::optional<OdAddress> parsed = parseOdAddress(*field.address);
        if (!parsed.has_value()) {
            return std::unexpected(
                fieldbus::Error{
                    Status::InvalidArgument,
                    "route `" + route.name + "` field `" + field.msg + "`: `address` = `"
                        + *field.address + "` is not `0xIIII:SS`"
                }
            );
        }
        if (field.bits != 0) {
            return std::unexpected(
                fieldbus::Error{
                    Status::InvalidArgument,
                    "route `" + route.name + "` field `" + field.msg
                        + "`: a CANopen entry is a whole value, it takes no `bits`"
                }
            );
        }
        if (!seen.emplace(parsed->index, parsed->subindex).second) {
            return std::unexpected(
                fieldbus::Error{
                    Status::InvalidArgument,
                    "route `" + route.name + "` field `" + field.msg + "`: reuses CANopen entry `"
                        + *field.address + "`"
                }
            );
        }
        entries.push_back(OdEntry{parsed->index, parsed->subindex, field.offset, field.size});
    }
    const auto nodeId = static_cast<uint8_t>(*nodeValue);
    size_t&    users = this->openNodes[nodeId];
    if (users == 0) {
        std::expected<void, std::string> opened = this->driver->open(nodeId);
        if (!opened.has_value()) {
            this->openNodes.erase(nodeId);
            return std::unexpected(
                fieldbus::Error{Status::Backend, "route `" + route.name + "`: " + opened.error()}
            );
        }
    }
    std::expected<RouteId, fieldbus::Error> id = this->endpoints.add(route);
    if (!id.has_value()) {
        if (users == 0) {
            this->driver->close(nodeId);
            this->openNodes.erase(nodeId);
        }
        return id;
    }
    users += 1;
    Entry node{
        .routeId = *id,
        .nodeId = nodeId,
        .incoming = route.direction == fieldbus::Direction::In,
        .entries = std::move(entries),
        .dataset = std::vector<uint8_t>(this->endpoints.datasetSize(*id)),
    };
    this->routes.push_back(std::move(node));
    return id;
}

bool CanBridge::remove(RouteId id)
{
    const auto found = std::ranges::find_if(this->routes, [id](const Entry& entry) {
        return entry.routeId == id;
    });
    if (found == this->routes.end()) {
        return false;
    }
    const uint8_t nodeId = found->nodeId;
    this->routes.erase(found);
    size_t& users = this->openNodes[nodeId];
    users -= 1;
    if (users == 0) {
        this->driver->close(nodeId);
        this->openNodes.erase(nodeId);
    }
    return this->endpoints.remove(id);
}

void CanBridge::cycle()
{
    this->lastCycleIoError = false;
    if (this->driver->state() == canopen::BusState::Fault) {
        this->lastBusFault = true;
        for (Entry& node : this->routes) {
            this->endpoints.countStale(node.routeId);
            if (!node.incoming) {
                this->endpoints.invalidate(node.routeId);
            }
        }
        return;
    }
    this->lastBusFault = false;
    for (Entry& node : this->routes) {
        if (node.incoming) {
            bool read = true;
            for (const OdEntry& entry : node.entries) {
                const std::span<uint8_t> value =
                    std::span(node.dataset).subspan(entry.offset, entry.size);
                std::expected<void, std::string> got =
                    this->driver->read(node.nodeId, entry.index, entry.subindex, value);
                if (!got.has_value()) {
                    this->lastCycleIoError = true;
                    this->ioErrors += 1;
                    this->lastError = std::move(got.error());
                    read = false;
                }
            }
            if (!read) {
                this->endpoints.countRefused(node.routeId);
                continue;
            }
            // A refused dataset is counted by the manager.
            static_cast<void>(this->endpoints.publish(node.routeId, node.dataset));
            continue;
        }
        std::expected<std::span<const uint8_t>, fieldbus::Health> dataset =
            this->endpoints.output(node.routeId);
        if (!dataset.has_value()) {
            continue;
        }
        bool wrote = true;
        for (const OdEntry& entry : node.entries) {
            const std::span<const uint8_t>   value = dataset->subspan(entry.offset, entry.size);
            std::expected<void, std::string> put =
                this->driver->write(node.nodeId, entry.index, entry.subindex, value);
            if (!put.has_value()) {
                this->lastCycleIoError = true;
                this->ioErrors += 1;
                this->lastError = std::move(put.error());
                this->endpoints.countRefused(node.routeId);
                wrote = false;
                break;
            }
        }
        if (wrote) {
            this->endpoints.countForwarded(node.routeId);
        }
    }
}

hypha::HealthCheck CanBridge::health() const
{
    const bool fault =
        this->lastBusFault
        || (this->driver != nullptr && this->driver->state() == canopen::BusState::Fault);
    const std::string stats = "routes=" + std::to_string(this->routes.size())
                            + " nodes=" + std::to_string(this->openNodes.size())
                            + " io_errors=" + std::to_string(this->ioErrors);
    if (fault) {
        return makeHealthCheck("bridge/canopen", HealthLevel::Error, "bus fault (" + stats + ")");
    }
    if (this->lastCycleIoError) {
        return makeHealthCheck(
            "bridge/canopen", HealthLevel::Warn, this->lastError + " (" + stats + ")"
        );
    }
    return makeHealthCheck("bridge/canopen", HealthLevel::Ok, "ok (" + stats + ")");
}

BridgeFactory canBridge(CanDriverFactory createDriver)
{
    return [create = std::move(createDriver)](
               EndpointManager& endpoints
           ) -> std::expected<std::unique_ptr<Bridge>, fieldbus::Error> {
        if (!create) {
            return std::unexpected(
                fieldbus::Error{Status::InvalidArgument, "CANopen driver factory is empty"}
            );
        }
        std::expected<std::unique_ptr<canopen::ICanOdDriver>, std::string> driver = create();
        if (!driver.has_value()) {
            return std::unexpected(
                fieldbus::Error{Status::Backend, "CANopen driver: " + driver.error()}
            );
        }
        if (*driver == nullptr) {
            return std::unexpected(
                fieldbus::Error{Status::Backend, "CANopen driver factory returned null"}
            );
        }
        return std::make_unique<CanBridge>(endpoints, std::move(*driver));
    };
}

}  // namespace hypha::gateway
