#include "hypha_gateway/bridge.h"

#include "hypha/node.h"

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <exception>
#include <string>
#include <utility>

namespace hypha::gateway {

namespace {

void report(const char* name, const std::string& reason)
{
    static_cast<void>(std::fprintf(stderr, "%s: %s\n", name, reason.c_str()));
}

void report(const char* name, const fieldbus::Error& error)
{
    report(name, error.reason);
}

Bridge* findBridge(const std::vector<std::unique_ptr<Bridge>>& bridges, fieldbus::EndpointKind kind)
{
    const auto found = std::ranges::find_if(bridges, [kind](const std::unique_ptr<Bridge>& bridge) {
        return bridge->kind() == kind;
    });
    return found == bridges.end() ? nullptr : found->get();
}

}  // namespace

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
            if (findBridge(bridges, (*built)->kind()) != nullptr) {
                report(name, "two bridges registered for the same endpoint kind");
                return 1;
            }
            bridges.push_back(std::move(*built));
        }
        size_t added = 0;
        for (const fieldbus::Route& route : manifest->routes()) {
            Bridge* bridge = findBridge(bridges, route.endpoint);
            if (bridge == nullptr) {
                continue;
            }
            std::expected<RouteId, fieldbus::Error> id = bridge->add(route);
            if (!id.has_value()) {
                report(name, id.error());
                return 1;
            }
            added += 1;
        }
        if (added == 0) {
            report(name, std::string(argv[1]) + " has no route for any registered bridge");
            return 1;
        }
        const int64_t        period = 1'000'000'000 / static_cast<int64_t>(manifest->rateHz());
        std::vector<Bridge*> running;
        running.reserve(bridges.size());
        for (const std::unique_ptr<Bridge>& bridge : bridges) {
            running.push_back(bridge.get());
        }
        hypha::Timer    timer = node.timer(Duration::fromNanos(period), [running] {
            for (Bridge* bridge : running) {
                bridge->cycle();
            }
        });
        const RunResult result = node.run();
        return result.ok() ? 0 : 1;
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
