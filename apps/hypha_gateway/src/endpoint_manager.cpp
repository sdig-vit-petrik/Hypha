#include "hypha_gateway/endpoint_manager.h"

#include "hypha/backend/text_readers.h"

#include <string>
#include <utility>

namespace hypha::gateway {

namespace {

/// Keeps the newest message of an outgoing route. The bytes vector keeps its capacity, so
/// a steady stream allocates nothing after its largest message.
struct KeepNewest
{
    std::shared_ptr<Inbox> inbox;

    void operator()(const RawSample& sample) const
    {
        this->inbox->bytes.assign(sample.bytes.begin(), sample.bytes.end());
        this->inbox->fresh = true;
    }
};

fieldbus::Error busRefusal(Status status, const fieldbus::Route& route, const char* what)
{
    std::string       reason = "route `" + route.name + "`: " + what + " " + route.shmTopic + ": "
                             + std::string(status.name());
    const std::string detail = backend::lastError();
    if (!detail.empty()) {
        reason += ": " + detail;
    }
    return fieldbus::Error{status, std::move(reason)};
}

}  // namespace

std::expected<RouteId, fieldbus::Error> EndpointManager::add(const fieldbus::Route& route)
{
    std::expected<fieldbus::Plan, fieldbus::Error> plan =
        fieldbus::Plan::compile(this->manifest, route);
    if (!plan.has_value()) {
        return std::unexpected(std::move(plan.error()));
    }
    auto endpoint = std::make_unique<Endpoint>(Endpoint{
        .route = route,
        .plan = std::move(*plan),
        .publisher = std::nullopt,
        .subscriber = std::nullopt,
        .inbox = nullptr,
        .dataset = {},
        .scratch = {},
        .datasetValid = false,
        .counters = {},
    });
    if (route.direction == fieldbus::Direction::In) {
        endpoint->scratch.resize(endpoint->plan.messageLen());
        std::expected<RawPublisher, Status> publisher =
            rawPublisher(route.shmTopic, endpoint->plan.rawType());
        if (!publisher.has_value()) {
            return std::unexpected(busRefusal(publisher.error(), route, "cannot publish"));
        }
        endpoint->publisher = std::move(*publisher);
    } else {
        endpoint->inbox = std::make_shared<Inbox>();
        endpoint->dataset.resize(endpoint->plan.datasetSize());
        endpoint->scratch.resize(endpoint->plan.datasetSize());
        std::expected<RawSubscriber, Status> subscriber = subscribeRawOfType(
            route.shmTopic,
            endpoint->plan.rawType(),
            KeepNewest{endpoint->inbox},
            route.qosDepth,
            defaultQos
        );
        if (!subscriber.has_value()) {
            return std::unexpected(busRefusal(subscriber.error(), route, "cannot subscribe"));
        }
        endpoint->subscriber = std::move(*subscriber);
    }
    const RouteId id = this->next;
    this->next += 1;
    this->endpoints.emplace(id, std::move(endpoint));
    return id;
}

bool EndpointManager::remove(RouteId id)
{
    return this->endpoints.erase(id) == 1;
}

EndpointManager::Endpoint* EndpointManager::find(RouteId id)
{
    const auto found = this->endpoints.find(id);
    return found == this->endpoints.end() ? nullptr : found->second.get();
}

const fieldbus::Route* EndpointManager::route(RouteId id) const
{
    const auto found = this->endpoints.find(id);
    return found == this->endpoints.end() ? nullptr : &found->second->route;
}

size_t EndpointManager::datasetSize(RouteId id) const
{
    const auto found = this->endpoints.find(id);
    return found == this->endpoints.end() ? 0 : found->second->plan.datasetSize();
}

Status EndpointManager::publish(RouteId id, std::span<const uint8_t> dataset)
{
    Endpoint* endpoint = this->find(id);
    if (endpoint == nullptr || !endpoint->publisher.has_value()) {
        return Status::InvalidArgument;
    }
    // Translate before taking a shared-memory loan so refused or foreign datagrams never
    // touch the transport pool.
    std::expected<size_t, Status> written = endpoint->plan.receive(dataset, endpoint->scratch);
    if (!written.has_value()) {
        endpoint->counters.refused += 1;
        return written.error();
    }
    const Status sent = endpoint->publisher->publish(endpoint->scratch);
    if (sent == Status::Ok) {
        endpoint->counters.forwarded += 1;
    }
    return sent;
}

std::expected<std::span<const uint8_t>, fieldbus::Health> EndpointManager::output(RouteId id)
{
    Endpoint* endpoint = this->find(id);
    if (endpoint == nullptr || endpoint->inbox == nullptr) {
        return std::unexpected(fieldbus::Health::Waiting);
    }
    if (endpoint->inbox->fresh) {
        endpoint->inbox->fresh = false;
        // Translate into scratch so a refused message never corrupts the last valid dataset.
        std::expected<size_t, Status> written =
            endpoint->plan.transmit(endpoint->inbox->bytes, endpoint->scratch);
        if (written.has_value()) {
            std::swap(endpoint->dataset, endpoint->scratch);
            endpoint->datasetValid = true;
            endpoint->counters.received += 1;
        } else {
            endpoint->counters.refused += 1;
        }
    }
    const fieldbus::Health health =
        endpoint->datasetValid ? endpoint->plan.health() : fieldbus::Health::Waiting;
    if (health != fieldbus::Health::Fresh) {
        endpoint->counters.stale += 1;
        return std::unexpected(health);
    }
    return std::span<const uint8_t>(endpoint->dataset);
}

void EndpointManager::invalidate(RouteId id)
{
    Endpoint* endpoint = this->find(id);
    if (endpoint != nullptr) {
        endpoint->datasetValid = false;
        if (endpoint->inbox != nullptr) {
            endpoint->inbox->fresh = false;
        }
    }
}

void EndpointManager::countForwarded(RouteId id)
{
    Endpoint* endpoint = this->find(id);
    if (endpoint != nullptr) {
        endpoint->counters.forwarded += 1;
    }
}

void EndpointManager::countRefused(RouteId id)
{
    Endpoint* endpoint = this->find(id);
    if (endpoint != nullptr) {
        endpoint->counters.refused += 1;
    }
}

void EndpointManager::countStale(RouteId id)
{
    Endpoint* endpoint = this->find(id);
    if (endpoint != nullptr) {
        endpoint->counters.stale += 1;
    }
}

RouteCounters EndpointManager::counters(RouteId id) const
{
    const auto found = this->endpoints.find(id);
    return found == this->endpoints.end() ? RouteCounters{} : found->second->counters;
}

}  // namespace hypha::gateway
