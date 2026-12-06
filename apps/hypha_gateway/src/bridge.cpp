#include "hypha_gateway/bridge.h"

#include "hypha/node.h"

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <exception>
#include <string>
#include <utility>
#include <variant>

namespace hypha::gateway {

namespace {

constexpr uint64_t GATEWAY_HEALTH_OWNER = 0x4757'484C'5448'0001ULL;
constexpr size_t   MAX_CHECK_NAME_LEN = 128;
constexpr size_t   MAX_REPORTED_CHECKS = 64;

void report(const char* name, const std::string& reason)
{
    static_cast<void>(std::fprintf(stderr, "%s: %s\n", name, reason.c_str()));
}

void report(const char* name, const fieldbus::Error& error)
{
    report(name, error.reason);
}

Bridge* findBridge(const std::vector<std::unique_ptr<Bridge>>& bridges, std::string_view kind)
{
    const auto found = std::ranges::find_if(bridges, [kind](const std::unique_ptr<Bridge>& bridge) {
        return bridge->kind() == kind;
    });
    return found == bridges.end() ? nullptr : found->get();
}

}  // namespace

fieldbus::Error EndpointParams::fail(const std::string& reason) const
{
    return fieldbus::Error{
        Status::InvalidArgument, "route `" + this->route.name + "` endpoint: " + reason
    };
}

std::expected<std::optional<std::string>, fieldbus::Error>
EndpointParams::optionalString(std::string_view key)
{
    const std::string name(key);
    this->taken.insert(name);
    const auto found = this->route.endpoint.params.find(name);
    if (found == this->route.endpoint.params.end()) {
        return std::optional<std::string>{std::nullopt};
    }
    const auto* value = std::get_if<std::string>(&found->second);
    if (value == nullptr) {
        return std::unexpected(this->fail("`" + name + "` must be a string"));
    }
    return std::optional<std::string>{*value};
}

std::expected<std::string, fieldbus::Error> EndpointParams::requiredString(std::string_view key)
{
    auto value = this->optionalString(key);
    if (!value.has_value()) {
        return std::unexpected(std::move(value.error()));
    }
    std::optional<std::string> found = std::move(*value);
    if (!found.has_value()) {
        return std::unexpected(this->fail("`" + std::string(key) + "` is required"));
    }
    return std::move(*found);
}

std::expected<std::optional<int64_t>, fieldbus::Error>
EndpointParams::optionalInt(std::string_view key, int64_t min, int64_t max)
{
    const std::string name(key);
    this->taken.insert(name);
    const auto found = this->route.endpoint.params.find(name);
    if (found == this->route.endpoint.params.end()) {
        return std::optional<int64_t>{std::nullopt};
    }
    const auto* value = std::get_if<int64_t>(&found->second);
    if (value == nullptr || *value < min || *value > max) {
        return std::unexpected(this->fail(
            "`" + name + "` must be an integer in " + std::to_string(min) + ".."
            + std::to_string(max)
        ));
    }
    return std::optional<int64_t>{*value};
}

std::expected<int64_t, fieldbus::Error>
EndpointParams::requiredInt(std::string_view key, int64_t min, int64_t max)
{
    auto value = this->optionalInt(key, min, max);
    if (!value.has_value()) {
        return std::unexpected(std::move(value.error()));
    }
    const std::optional<int64_t> found = *value;
    if (!found.has_value()) {
        return std::unexpected(this->fail("`" + std::string(key) + "` is required"));
    }
    return *found;
}

std::expected<std::optional<double>, fieldbus::Error>
EndpointParams::optionalFloat(std::string_view key)
{
    const std::string name(key);
    this->taken.insert(name);
    const auto found = this->route.endpoint.params.find(name);
    if (found == this->route.endpoint.params.end()) {
        return std::optional<double>{std::nullopt};
    }
    if (const auto* value = std::get_if<double>(&found->second)) {
        return std::optional<double>{*value};
    }
    if (const auto* integer = std::get_if<int64_t>(&found->second)) {
        return std::optional<double>{static_cast<double>(*integer)};
    }
    return std::unexpected(this->fail("`" + name + "` must be a number"));
}

std::expected<std::optional<bool>, fieldbus::Error>
EndpointParams::optionalBool(std::string_view key)
{
    const std::string name(key);
    this->taken.insert(name);
    const auto found = this->route.endpoint.params.find(name);
    if (found == this->route.endpoint.params.end()) {
        return std::optional<bool>{std::nullopt};
    }
    const auto* value = std::get_if<bool>(&found->second);
    if (value == nullptr) {
        return std::unexpected(this->fail("`" + name + "` must be a boolean"));
    }
    return std::optional<bool>{*value};
}

std::expected<void, fieldbus::Error> EndpointParams::finish() const
{
    for (const auto& [key, unused] : this->route.endpoint.params) {
        static_cast<void>(unused);
        if (!this->taken.contains(key)) {
            return std::unexpected(this->fail("unknown key `" + key + "`"));
        }
    }
    return {};
}

std::expected<size_t, fieldbus::Error> bindPendingRoutes(std::vector<PendingRoute>& pending)
{
    std::vector<PendingRoute> remaining;
    remaining.reserve(pending.size());
    size_t bound = 0;
    for (const PendingRoute& item : pending) {
        if (item.bridge == nullptr || item.route == nullptr) {
            continue;
        }
        std::expected<RouteId, fieldbus::Error> id = item.bridge->add(*item.route);
        if (id.has_value()) {
            bound += 1;
            continue;
        }
        if (id.error().status == Status::NotAvailable) {
            remaining.push_back(item);
            continue;
        }
        return std::unexpected(std::move(id.error()));
    }
    pending = std::move(remaining);
    return bound;
}

std::vector<hypha::HealthCheck> collectGatewayHealth(
    const EndpointManager&        endpoints,
    std::span<Bridge* const>      bridges,
    uint64_t                      missedCycles,
    std::span<const PendingRoute> pending
)
{
    std::vector<hypha::HealthCheck> checks;
    checks.reserve(std::min(bridges.size() + 3, MAX_REPORTED_CHECKS));
    checks.push_back(endpoints.supervisionHealth());
    checks.push_back(makeHealthCheck(
        "gateway/cycle",
        missedCycles == 0 ? HealthLevel::Ok : HealthLevel::Warn,
        missedCycles == 0 ? "ok (missed=0)"
                          : "overrun (missed=" + std::to_string(missedCycles) + ")"
    ));
    if (!pending.empty()) {
        std::string names;
        for (size_t i = 0; i < pending.size(); ++i) {
            if (pending[i].route == nullptr) {
                continue;
            }
            if (!names.empty()) {
                names += ", ";
            }
            names += pending[i].route->name;
        }
        checks.push_back(
            makeHealthCheck("gateway/pending", HealthLevel::Warn, "awaiting schema: " + names)
        );
    }
    for (const Bridge* bridge : bridges) {
        if (bridge == nullptr || checks.size() >= MAX_REPORTED_CHECKS) {
            continue;
        }
        hypha::HealthCheck check = bridge->health();
        if (check.name.empty()) {
            check.name = "bridge/" + std::string(bridge->kind());
        }
        if (check.name.size() > MAX_CHECK_NAME_LEN) {
            check.name.resize(MAX_CHECK_NAME_LEN);
        }
        if (check.level > static_cast<uint8_t>(HealthLevel::Stale)) {
            check.level = static_cast<uint8_t>(HealthLevel::Error);
        }
        checks.push_back(std::move(check));
    }
    return checks;
}

int runGateway(int argc, char** argv, const char* name, const std::vector<BridgeFactory>& factories)
{
    if (argc < 2 || argc > 3) {
        static_cast<void>(std::fprintf(stderr, "usage: %s <manifest.toml> [node name]\n", name));
        return 2;
    }
    if (factories.empty()) {
        report(name, "no bridge was registered");
        return 1;
    }
    std::expected<fieldbus::Manifest, fieldbus::Error> manifest = fieldbus::Manifest::load(argv[1]);
    if (!manifest.has_value()) {
        report(name, manifest.error());
        return 1;
    }
    try {
        hypha::Node                          node(argc == 3 ? argv[2] : name);
        EndpointManager                      endpoints(*manifest);
        std::vector<std::unique_ptr<Bridge>> bridges;
        bridges.reserve(factories.size());
        for (const BridgeFactory& factory : factories) {
            if (!factory) {
                report(name, "an empty bridge factory was registered");
                return 1;
            }
            std::expected<std::unique_ptr<Bridge>, fieldbus::Error> built = factory(endpoints);
            if (!built.has_value()) {
                report(name, built.error());
                return 1;
            }
            if (*built == nullptr) {
                report(name, "a bridge factory returned no bridge");
                return 1;
            }
            if ((*built)->kind().empty()) {
                report(name, "a bridge returned an empty endpoint kind");
                return 1;
            }
            if (findBridge(bridges, (*built)->kind()) != nullptr) {
                report(
                    name,
                    "two bridges registered for endpoint kind `" + std::string((*built)->kind())
                        + "`"
                );
                return 1;
            }
            bridges.push_back(std::move(*built));
        }
        std::vector<PendingRoute> pending;
        for (const fieldbus::Route& route : manifest->routes()) {
            Bridge* bridge = findBridge(bridges, route.endpoint.kind);
            if (bridge == nullptr) {
                // Another gateway process may own this route; say so, a typo looks the same.
                report(
                    name,
                    "route `" + route.name + "` skipped: no bridge here for endpoint kind `"
                        + route.endpoint.kind + "`"
                );
                continue;
            }
            pending.push_back(PendingRoute{.bridge = bridge, .route = &route});
        }
        if (pending.empty()) {
            report(name, std::string(argv[1]) + " has no route for any registered bridge");
            return 1;
        }
        if (auto initial = bindPendingRoutes(pending); !initial.has_value()) {
            report(name, initial.error());
            return 1;
        }
        const int64_t        period = 1'000'000'000 / static_cast<int64_t>(manifest->rateHz());
        std::vector<Bridge*> running;
        running.reserve(bridges.size());
        for (const std::unique_ptr<Bridge>& bridge : bridges) {
            running.push_back(bridge.get());
        }
        hypha::Timer cycleTimer = node.timer(Duration::fromNanos(period), [running] {
            for (Bridge* bridge : running) {
                bridge->cycle();
            }
        });
        // The cycles missed since the last report, so one overrun does not warn for ever.
        uint64_t   reportedMissed = 0;
        const auto publishHealth = [&endpoints, &running, &cycleTimer, &pending, &reportedMissed] {
            const uint64_t missed = cycleTimer.missedCount();
            static_cast<void>(hypha::reportChecks(
                GATEWAY_HEALTH_OWNER,
                collectGatewayHealth(endpoints, running, missed - reportedMissed, pending)
            ));
            reportedMissed = missed;
        };
        publishHealth();
        hypha::Timer healthTimer = node.timer(Duration::fromSeconds(1), publishHealth);
        while (hypha::ok() && !pending.empty()) {
            const RunResult slice = node.runFor(Duration::fromMillis(100));
            if (!slice.ok()) {
                static_cast<void>(hypha::reportChecks(GATEWAY_HEALTH_OWNER, {}));
                return 1;
            }
            if (!hypha::ok()) {
                break;
            }
            std::expected<size_t, fieldbus::Error> bound = bindPendingRoutes(pending);
            if (!bound.has_value()) {
                report(name, bound.error());
                static_cast<void>(hypha::reportChecks(GATEWAY_HEALTH_OWNER, {}));
                return 1;
            }
            if (*bound > 0) {
                publishHealth();
            }
        }
        bool ok = true;
        if (hypha::ok()) {
            ok = node.run().ok();
        }
        static_cast<void>(hypha::reportChecks(GATEWAY_HEALTH_OWNER, {}));
        return ok ? 0 : 1;
    } catch (const std::exception& error) {
        report(name, error.what());
        return 1;
    }
}

int runGateway(int argc, char** argv, const char* name, BridgeFactory factory)
{
    const std::vector<BridgeFactory> factories{std::move(factory)};
    return runGateway(argc, argv, name, factories);
}

}  // namespace hypha::gateway
