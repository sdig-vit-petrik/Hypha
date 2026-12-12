#include "hypha_gateway/endpoint_manager.h"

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

/// The endpoint of @p result, or the refusal as the route's error: its status and the reason
/// the library gave, read from the exception that require() throws.
template <typename Endpoint>
std::expected<Endpoint, fieldbus::Error>
required(std::expected<Endpoint, Status>&& result, const fieldbus::Route& route, const char* what)
{
    try {
        return require(std::move(result), what);
    } catch (const StatusError& refused) {
        std::string reason = "route `" + route.name + "`: " + what + " " + route.shmTopic + ": "
                           + std::string(refused.status().name());
        if (!refused.reason().empty()) {
            reason += ": " + refused.reason();
        }
        return std::unexpected(fieldbus::Error{refused.status(), std::move(reason)});
    }
}

/// No message was accepted yet.
constexpr fieldbus::Health kWaiting{.verdict = InputVerdict::NeverArrived, .stagnant = false};

/// The health of an outgoing route's bus input: waiting while it holds no valid dataset. A
/// health the library refuses (a verdict this build does not know) stands for no usable
/// input, so the route forwards nothing and shows as waiting.
fieldbus::Health healthOf(bool datasetValid, const fieldbus::Plan& plan)
{
    return datasetValid ? plan.health().value_or(kWaiting) : kWaiting;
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
        std::expected<RawPublisher, fieldbus::Error> publisher = required(
            rawPublisher(route.shmTopic, endpoint->plan.rawType()), route, "cannot publish"
        );
        if (!publisher.has_value()) {
            return std::unexpected(std::move(publisher.error()));
        }
        endpoint->publisher = std::move(*publisher);
    } else {
        endpoint->inbox = std::make_shared<Inbox>();
        endpoint->dataset.resize(endpoint->plan.datasetSize());
        endpoint->scratch.resize(endpoint->plan.datasetSize());
        std::expected<RawSubscriber, Status> subscriber = subscribeRawOfType(
            route.shmTopic, endpoint->plan.rawType(), KeepNewest{endpoint->inbox}, route.qosDepth
        );
        if (!subscriber.has_value() && subscriber.error() == Status::ResourceLimit
            && route.qosDepth != 0U) {
            subscriber = subscribeRawOfType(
                route.shmTopic, endpoint->plan.rawType(), KeepNewest{endpoint->inbox}, 0U
            );
        }
        std::expected<RawSubscriber, fieldbus::Error> checked =
            required(std::move(subscriber), route, "cannot subscribe");
        if (!checked.has_value()) {
            return std::unexpected(std::move(checked.error()));
        }
        endpoint->subscriber = std::move(*checked);
    }
    const RouteId id = this->endpoints.size();
    this->endpoints.push_back(std::move(endpoint));
    this->activeCount += 1;
    return id;
}

bool EndpointManager::remove(RouteId id)
{
    if (id >= this->endpoints.size() || this->endpoints[id] == nullptr) {
        return false;
    }
    this->endpoints[id].reset();
    this->activeCount -= 1;
    return true;
}

EndpointManager::Endpoint* EndpointManager::find(RouteId id)
{
    return id < this->endpoints.size() ? this->endpoints[id].get() : nullptr;
}

const EndpointManager::Endpoint* EndpointManager::find(RouteId id) const
{
    return id < this->endpoints.size() ? this->endpoints[id].get() : nullptr;
}

const fieldbus::Route* EndpointManager::route(RouteId id) const
{
    const Endpoint* found = this->find(id);
    return found == nullptr ? nullptr : &found->route;
}

size_t EndpointManager::datasetSize(RouteId id) const
{
    const Endpoint* found = this->find(id);
    return found == nullptr ? 0 : found->plan.datasetSize();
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
        return std::unexpected(kWaiting);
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
            // The newest message is not sendable, so the older dataset no longer stands
            // for the topic: the route waits for the next accepted message.
            endpoint->datasetValid = false;
            endpoint->counters.refused += 1;
        }
    }
    const fieldbus::Health health = healthOf(endpoint->datasetValid, endpoint->plan);
    if (!health.usable()) {
        if (health.verdict != InputVerdict::NeverArrived) {
            endpoint->counters.stale += 1;
        }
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
    const Endpoint* found = this->find(id);
    return found == nullptr ? RouteCounters{} : found->counters;
}

hypha::HealthCheck EndpointManager::supervisionHealth() const
{
    uint64_t                 totalForwarded = 0;
    uint64_t                 totalRefused = 0;
    uint64_t                 totalStale = 0;
    std::vector<std::string> staleNames;
    std::vector<std::string> waitingNames;
    for (const std::unique_ptr<Endpoint>& endpoint : this->endpoints) {
        if (endpoint == nullptr) {
            continue;
        }
        totalForwarded += endpoint->counters.forwarded;
        totalRefused += endpoint->counters.refused;
        totalStale += endpoint->counters.stale;
        if (endpoint->inbox == nullptr) {
            continue;
        }
        const fieldbus::Health state = healthOf(endpoint->datasetValid, endpoint->plan);
        if (state.verdict == InputVerdict::Stale) {
            staleNames.push_back(endpoint->route.name + "(silent)");
        } else if (state.stagnant) {
            staleNames.push_back(endpoint->route.name + "(stagnant)");
        } else if (state.verdict == InputVerdict::NeverArrived) {
            waitingNames.push_back(endpoint->route.name);
        }
    }
    const auto join = [](const std::vector<std::string>& items) {
        std::string text;
        for (size_t i = 0; i < items.size(); ++i) {
            if (i != 0) {
                text += ", ";
            }
            text += items[i];
        }
        return text;
    };
    const std::string stats =
        "routes=" + std::to_string(this->activeCount) + " fwd=" + std::to_string(totalForwarded)
        + " ref=" + std::to_string(totalRefused) + " stale=" + std::to_string(totalStale);
    if (!staleNames.empty()) {
        return hypha::HealthCheck{
            .name = "gateway/routes",
            .level = 3,
            .message = "unhealthy: " + join(staleNames) + " (" + stats + ")",
        };
    }
    if (!waitingNames.empty()) {
        return hypha::HealthCheck{
            .name = "gateway/routes",
            .level = 1,
            .message = "waiting: " + join(waitingNames) + " (" + stats + ")",
        };
    }
    return hypha::HealthCheck{
        .name = "gateway/routes",
        .level = 0,
        .message = "ok (" + stats + ")",
    };
}

}  // namespace hypha::gateway
