#include "hypha_gateway/bridge.h"

#include "hypha/node.h"

#include <cstdint>
#include <cstdio>
#include <string>

namespace hypha::gateway {

namespace {

void report(const char* name, const fieldbus::Error& error)
{
    static_cast<void>(std::fprintf(stderr, "%s: %s\n", name, error.reason.c_str()));
}

}  // namespace

int runBridge(int argc, char** argv, const char* name, BridgeFactory factory)
{
    if (argc < 2 || argc > 3) {
        static_cast<void>(std::fprintf(stderr, "usage: %s <manifest.toml> [node name]\n", name));
        return 2;
    }
    hypha::Node                                        node(argc == 3 ? argv[2] : name);
    std::expected<fieldbus::Manifest, fieldbus::Error> manifest = fieldbus::Manifest::load(argv[1]);
    if (!manifest.has_value()) {
        report(name, manifest.error());
        return 1;
    }
    EndpointManager                                         endpoints(*manifest);
    std::expected<std::unique_ptr<Bridge>, fieldbus::Error> bridge = factory(endpoints);
    if (!bridge.has_value()) {
        report(name, bridge.error());
        return 1;
    }
    size_t added = 0;
    for (const fieldbus::Route& route : manifest->routes()) {
        if (route.endpoint != (*bridge)->kind()) {
            continue;
        }
        std::expected<RouteId, fieldbus::Error> id = (*bridge)->add(route);
        if (!id.has_value()) {
            report(name, id.error());
            return 1;
        }
        added += 1;
    }
    if (added == 0) {
        report(
            name,
            fieldbus::Error{
                Status::InvalidArgument, std::string(argv[1]) + " has no route for this bridge"
            }
        );
        return 1;
    }
    const int64_t   period = 1'000'000'000 / static_cast<int64_t>(manifest->rateHz());
    Bridge*         running = bridge->get();
    hypha::Timer    timer = node.timer(Duration::fromNanos(period), [running] {
        running->cycle();
    });
    const RunResult result = node.run();
    return result.ok() ? 0 : 1;
}

}  // namespace hypha::gateway
