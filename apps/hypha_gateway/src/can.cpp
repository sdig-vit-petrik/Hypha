#include "hypha_gateway/can.h"

#include <span>
#include <string>
#include <utility>

namespace hypha::gateway {

std::expected<RouteId, fieldbus::Error> CanBridge::add(const fieldbus::Route& route)
{
    if (route.endpoint != fieldbus::EndpointKind::CanOpen) {
        return std::unexpected(
            fieldbus::Error{
                Status::InvalidArgument, "route `" + route.name + "` is not a CANopen route"
            }
        );
    }
    size_t& users = this->openNodes[route.nodeId];
    if (users == 0) {
        std::expected<void, std::string> opened = this->driver->open(route.nodeId);
        if (!opened.has_value()) {
            this->openNodes.erase(route.nodeId);
            return std::unexpected(
                fieldbus::Error{Status::Backend, "route `" + route.name + "`: " + opened.error()}
            );
        }
    }
    std::expected<RouteId, fieldbus::Error> id = this->endpoints.add(route);
    if (!id.has_value()) {
        if (users == 0) {
            this->driver->close(route.nodeId);
            this->openNodes.erase(route.nodeId);
        }
        return id;
    }
    users += 1;
    Entry node{
        .id = route.nodeId,
        .incoming = route.direction == fieldbus::Direction::In,
        .dataset = std::vector<uint8_t>(route.datasetSize),
    };
    this->routes.emplace(*id, std::move(node));
    return id;
}

bool CanBridge::remove(RouteId id)
{
    const auto found = this->routes.find(id);
    if (found == this->routes.end()) {
        return false;
    }
    const uint8_t nodeId = found->second.id;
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
    if (this->driver->state() == canopen::BusState::Fault) {
        for (auto& [id, node] : this->routes) {
            this->endpoints.countStale(id);
            if (!node.incoming) {
                this->endpoints.invalidate(id);
            }
        }
        return;
    }
    for (auto& [id, node] : this->routes) {
        const fieldbus::Route* route = this->endpoints.route(id);
        if (route == nullptr) {
            continue;
        }
        if (node.incoming) {
            bool read = true;
            for (const fieldbus::Field& field : route->fields) {
                const std::span<uint8_t> value =
                    std::span(node.dataset).subspan(field.offset, field.size);
                read = read && field.od.has_value()
                    && this->driver->read(node.id, field.od->index, field.od->subindex, value)
                           .has_value();
            }
            if (!read) {
                this->endpoints.countRefused(id);
                continue;
            }
            // A refused dataset is counted by the manager.
            static_cast<void>(this->endpoints.publish(id, node.dataset));
            continue;
        }
        std::expected<std::span<const uint8_t>, fieldbus::Health> dataset =
            this->endpoints.output(id);
        if (!dataset.has_value()) {
            continue;
        }
        for (const fieldbus::Field& field : route->fields) {
            const std::span<const uint8_t> value = dataset->subspan(field.offset, field.size);
            if (!field.od.has_value()
                || !this->driver->write(node.id, field.od->index, field.od->subindex, value)
                        .has_value()) {
                this->endpoints.countRefused(id);
                break;
            }
        }
    }
}

}  // namespace hypha::gateway
