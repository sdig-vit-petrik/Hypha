// A gateway whose adapter code throws where `HYPHA_GATEWAY_FAULT` names it. The Rust test
// tests/adapter.rs runs it and reads what the gateway makes of the exception.
//
// Run: gateway_fault_adapter <manifest.toml> [node name]

#include <hypha_gateway/bridge.h>
#include <hypha_gateway/can_driver.h>
#include <hypha_gateway/trdp_driver.h>

#include <cstdlib>
#include <stdexcept>
#include <string_view>

namespace gw = hypha::gateway;

namespace {

/// Throw when the fault of this run is `where`.
void fault(std::string_view where)
{
    const char* wanted = std::getenv("HYPHA_GATEWAY_FAULT");
    if (wanted != nullptr && where == wanted) {
        throw std::runtime_error("boom");
    }
}

class FaultyBridge final : public gw::Bridge
{
  public:
    std::expected<gw::RouteId, gw::Error>
    add(gw::Endpoints& endpoints, const gw::Route& route) override
    {
        gw::EndpointParams params(route, "faulty");
        fault("add");
        if (auto done = params.finish(); !done.has_value()) {
            return std::unexpected(std::move(done.error()));
        }
        return endpoints.add(route);
    }

    bool remove(gw::Endpoints& endpoints, gw::RouteId id) override
    {
        return endpoints.remove(id);
    }

    void cycle(gw::Endpoints& /*endpoints*/) override
    {
        fault("cycle");
    }

    gw::HealthCheck health() const override
    {
        fault("health");
        return gw::makeHealthCheck("", gw::HealthLevel::Ok, "ok");
    }
};

class FaultyTrdp final : public gw::trdp::ITrdpDriver
{
  public:
    std::expected<void, std::string> openSink(const gw::trdp::PdPort& /*port*/) override
    {
        fault("trdp_open");
        return {};
    }

    std::expected<void, std::string> openSource(const gw::trdp::PdPort& /*port*/) override
    {
        return {};
    }

    void close(uint32_t /*comId*/) override
    {
    }

    gw::trdp::PdReceive get(uint32_t /*comId*/, std::span<uint8_t> /*buffer*/) override
    {
        return {};
    }

    std::expected<void, std::string>
    put(uint32_t /*comId*/, std::span<const uint8_t> /*dataset*/) override
    {
        return {};
    }

    void stop(uint32_t /*comId*/) override
    {
    }

    void process() override
    {
        fault("trdp_process");
    }
};

class FaultyCan final : public gw::canopen::ICanOdDriver
{
  public:
    std::expected<void, std::string> open(uint8_t /*nodeId*/) override
    {
        fault("can_open");
        return {};
    }

    void close(uint8_t /*nodeId*/) override
    {
    }

    std::expected<void, std::string> read(
        uint8_t /*nodeId*/, uint16_t /*index*/, uint8_t /*subindex*/, std::span<uint8_t> /*value*/
    ) override
    {
        return {};
    }

    std::expected<void, std::string> write(
        uint8_t /*nodeId*/,
        uint16_t /*index*/,
        uint8_t /*subindex*/,
        std::span<const uint8_t> /*value*/
    ) override
    {
        return {};
    }

    gw::canopen::BusState state() override
    {
        fault("can_state");
        return gw::canopen::BusState::Operational;
    }
};

}  // namespace

int main(int argc, char** argv)
{
    return gw::runGateway(
        argc,
        argv,
        "gateway_fault_adapter",
        {
            gw::customBridge(
                "faulty",
                []() -> std::expected<std::unique_ptr<gw::Bridge>, gw::Error> {
                    fault("create");
                    return std::make_unique<FaultyBridge>();
                }
            ),
            gw::trdpBridge(
                []() -> std::expected<std::unique_ptr<gw::trdp::ITrdpDriver>, std::string> {
                    fault("trdp_create");
                    return std::make_unique<FaultyTrdp>();
                }
            ),
            gw::canBridge(
                []() -> std::expected<std::unique_ptr<gw::canopen::ICanOdDriver>, std::string> {
                    fault("can_create");
                    return std::make_unique<FaultyCan>();
                }
            ),
        }
    );
}
