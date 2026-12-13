// The gateway of the Rust test tests/adapter.rs: every function of the C++ plugin headers
// behind one process. Its custom bridge `probe` calls each function of `Endpoints` and
// `EndpointParams` and writes what it saw into its health message. Its TRDP and CANopen
// drivers are loops in memory, and they refuse a port or a node that is not the test's.
// `HYPHA_GATEWAY_FAULT` names one place that throws or refuses. Each close and each
// destructor writes one line to standard error, so the test sees that the gateway gave
// every object back.
//
// Run: gateway_probe_adapter <manifest.toml> [node name]

#include <hypha_gateway/bridge.h>
#include <hypha_gateway/can_driver.h>
#include <hypha_gateway/trdp_driver.h>

#include <algorithm>
#include <array>
#include <cstdio>
#include <cstdlib>
#include <map>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>

namespace gw = hypha::gateway;

namespace {

bool wanted(std::string_view where)
{
    const char* fault = std::getenv("HYPHA_GATEWAY_FAULT");
    return fault != nullptr && where == fault;
}

/// Throw when the fault of this run is `where`.
void fault(std::string_view where)
{
    if (wanted(where)) {
        throw std::runtime_error("boom");
    }
}

std::string_view said(gw::Status status)
{
    static constexpr std::array<std::string_view, 9> NAMES{
        "ok", "config", "not_ready", "backend", "invalid", "refused", "waiting", "stale", "stagnant"
    };
    const auto index = static_cast<size_t>(status);
    return index < NAMES.size() ? NAMES.at(index) : "unknown";
}

/// Carries each dataset of its outgoing route to its incoming route, and on the way calls
/// every function of `Endpoints` once. The health message lists what each call returned.
class ProbeBridge final : public gw::Bridge
{
  public:
    ~ProbeBridge() override
    {
        std::fputs("probe: destroyed the bridge\n", stderr);
    }

    std::expected<gw::RouteId, gw::Error>
    add(gw::Endpoints& endpoints, const gw::Route& route) override
    {
        fault("add");
        if (wanted("add_refused")) {
            return std::unexpected(gw::Error{gw::Status::Config, "the probe refuses the route"});
        }
        gw::EndpointParams params(route, "probe");
        const std::string  label = params.requiredString("label");
        const int64_t      channel = params.requiredInt("channel", 0, 255);
        const auto         note = params.optionalString("note");
        const auto         limit = params.optionalInt("limit", 0, 10);
        const auto         gain = params.optionalFloat("gain");
        const auto         flag = params.optionalBool("flag");
        if (auto done = params.finish(); !done.has_value()) {
            return std::unexpected(std::move(done.error()));
        }
        // An endpoint closes once, and the route opens again.
        const auto first = endpoints.add(route);
        if (!first.has_value()) {
            return first;
        }
        const bool closed = endpoints.remove(*first);
        const bool again = endpoints.remove(*first);
        const auto id = endpoints.add(route);
        if (!id.has_value()) {
            return id;
        }
        const bool incoming = route.direction == gw::Direction::In;
        (incoming ? this->in : this->out) = *id;

        std::string& seen = this->routes[label];
        seen = "route=" + route.name + " topic=" + route.topic + " kind=" + route.kind;
        seen += incoming ? " dir=in" : " dir=out";
        seen += " be=" + std::to_string(route.bigEndian);
        seen += " size=" + std::to_string(route.datasetSize);
        seen += " min=" + std::to_string(route.minLen);
        seen += " dataset=" + std::to_string(endpoints.datasetSize(*id));
        seen += " channel=" + std::to_string(channel);
        seen += " note=" + note.value_or("-");
        seen += " limit=" + (limit.has_value() ? std::to_string(*limit) : "-");
        seen += " gain=" + (gain.has_value() ? std::to_string(*gain) : "-");
        seen += " flag=" + (flag.has_value() ? std::to_string(*flag) : "-");
        seen += " closed=" + std::to_string(closed) + std::to_string(again);
        seen += " fields=";
        for (const gw::Field& field : route.fields) {
            seen += field.msg + "@" + std::to_string(field.offset) + "+";
            seen += std::to_string(field.size) + ":" + std::to_string(field.bit) + "/";
            seen += std::to_string(field.bits) + "[" + field.address.value_or("-") + "],";
        }
        return id;
    }

    bool remove(gw::Endpoints& endpoints, gw::RouteId id) override
    {
        return endpoints.remove(id);
    }

    void cycle(gw::Endpoints& endpoints) override
    {
        fault("cycle");
        if (!this->out.has_value() || !this->in.has_value()) {
            return;
        }
        if (this->calls.empty()) {
            this->callOnce(endpoints);
        }
        const auto dataset = endpoints.output(*this->out);
        if (!dataset.has_value()) {
            return;
        }
        const gw::Status published = endpoints.publish(*this->in, *dataset);
        endpoints.countForwarded(*this->out);
        if (this->carried.empty()) {
            this->carried = " carried=";
            this->carried += said(published);
            // A dropped dataset waits for the next message.
            endpoints.invalidate(*this->out);
            const auto dropped = endpoints.output(*this->out);
            this->carried += " dropped=";
            this->carried += said(dropped.has_value() ? gw::Status::Ok : dropped.error());
        }
    }

    gw::HealthCheck health() const override
    {
        fault("health");
        std::string message = this->calls + this->carried;
        for (const auto& [label, seen] : this->routes) {
            message += " | " + label + ": " + seen;
        }
        const bool done = !this->carried.empty();
        return gw::makeHealthCheck(
            "bridge/probe", done ? gw::HealthLevel::Ok : gw::HealthLevel::Warn, message
        );
    }

  private:
    /// The calls that need no bus message, before the first dataset.
    void callOnce(gw::Endpoints& endpoints)
    {
        const gw::RouteId unknown = *this->out + *this->in + 1000;
        const auto        status = [](const auto& output) {
            return said(output.has_value() ? gw::Status::Ok : output.error());
        };
        const std::array<uint8_t, 1> small{0};
        const auto                   before = endpoints.counters(*this->out);
        endpoints.countForwarded(*this->out);
        endpoints.countRefused(*this->out);
        endpoints.countStale(*this->out);
        const auto after = endpoints.counters(*this->out);
        this->calls = "first=";
        this->calls += status(endpoints.output(*this->out));
        this->calls += " incoming=";
        this->calls += status(endpoints.output(*this->in));
        this->calls += " unknown=";
        this->calls += status(endpoints.output(unknown));
        this->calls += " short=";
        this->calls += said(endpoints.publish(*this->in, small));
        this->calls += " outgoing=";
        this->calls += said(endpoints.publish(*this->out, small));
        this->calls += " counted=";
        if (before.has_value() && after.has_value()) {
            this->calls += std::to_string(after->forwarded - before->forwarded);
            this->calls += std::to_string(after->refused - before->refused);
            this->calls += std::to_string(after->stale - before->stale);
        }
        this->calls += " none=" + std::to_string(endpoints.counters(unknown).has_value());
        this->calls += std::to_string(endpoints.datasetSize(unknown));
        this->calls += std::to_string(endpoints.remove(unknown));
    }

    std::optional<gw::RouteId>         out;
    std::optional<gw::RouteId>         in;
    std::map<std::string, std::string> routes;
    std::string                        calls;
    std::string                        carried;
};

/// One telegram in memory: each sink gets what the last put set. A port is the test's:
/// 8 bytes each 100 ms on 239.1.1.1, the sink ComId 1001 and the source ComId 1002.
class LoopTrdp final : public gw::trdp::ITrdpDriver
{
  public:
    ~LoopTrdp() override
    {
        std::fputs("probe: destroyed the TRDP driver\n", stderr);
    }

    std::expected<void, std::string> openSink(const gw::trdp::PdPort& port) override
    {
        fault("trdp_open");
        return expect(port, 1001);
    }

    std::expected<void, std::string> openSource(const gw::trdp::PdPort& port) override
    {
        return expect(port, 1002);
    }

    void close(uint32_t comId) override
    {
        std::fprintf(stderr, "probe: closed ComId %u\n", comId);
    }

    gw::trdp::PdReceive get(uint32_t comId, std::span<uint8_t> buffer) override
    {
        if (comId != 1001 || this->sequence == 0) {
            return {};
        }
        if (this->telegram.size() <= buffer.size()) {
            std::copy(this->telegram.begin(), this->telegram.end(), buffer.begin());
        }
        return gw::trdp::PdReceive{
            .state = gw::trdp::PdState::Fresh,
            .size = this->telegram.size(),
            .sequence = this->sequence,
        };
    }

    std::expected<void, std::string> put(uint32_t comId, std::span<const uint8_t> dataset) override
    {
        if (comId != 1002) {
            return std::unexpected("put on ComId " + std::to_string(comId));
        }
        if (!this->processed) {
            return std::unexpected(std::string{"put before process"});
        }
        this->telegram.assign(dataset.begin(), dataset.end());
        ++this->sequence;
        return {};
    }

    void stop(uint32_t /*comId*/) override
    {
    }

    void process() override
    {
        fault("trdp_process");
        this->processed = true;
    }

  private:
    static std::expected<void, std::string> expect(const gw::trdp::PdPort& port, uint32_t comId)
    {
        if (port.comId == comId && port.ip == "239.1.1.1" && port.periodMs == 100
            && port.datasetSize == 8) {
            return {};
        }
        return std::unexpected(
            "port " + std::to_string(port.comId) + " " + port.ip + " "
            + std::to_string(port.periodMs) + " ms " + std::to_string(port.datasetSize) + " bytes"
        );
    }

    std::vector<uint8_t> telegram;
    uint32_t             sequence{0};
    bool                 processed{false};
};

/// An Object Dictionary in memory, by subindex: a read returns what the last write of that
/// subindex stored. The node is the test's: 5.
class LoopCan final : public gw::canopen::ICanOdDriver
{
  public:
    ~LoopCan() override
    {
        std::fputs("probe: destroyed the CANopen driver\n", stderr);
    }

    std::expected<void, std::string> open(uint8_t nodeId) override
    {
        fault("can_open");
        if (nodeId != 5) {
            return std::unexpected("node " + std::to_string(nodeId));
        }
        return {};
    }

    void close(uint8_t nodeId) override
    {
        std::fprintf(stderr, "probe: closed node %u\n", static_cast<unsigned>(nodeId));
    }

    std::expected<void, std::string>
    read(uint8_t nodeId, uint16_t index, uint8_t subindex, std::span<uint8_t> value) override
    {
        const auto found = this->entries.find(subindex);
        if (nodeId != 5 || index != 0x2000 || found == this->entries.end()
            || found->second.size() != value.size()) {
            return std::unexpected("no entry " + std::to_string(subindex));
        }
        std::copy(found->second.begin(), found->second.end(), value.begin());
        return {};
    }

    std::expected<void, std::string>
    write(uint8_t nodeId, uint16_t index, uint8_t subindex, std::span<const uint8_t> value) override
    {
        if (nodeId != 5 || index != 0x2100) {
            return std::unexpected("write of entry " + std::to_string(index));
        }
        this->entries[subindex].assign(value.begin(), value.end());
        return {};
    }

    gw::canopen::BusState state() override
    {
        fault("can_state");
        return gw::canopen::BusState::Operational;
    }

  private:
    std::map<uint8_t, std::vector<uint8_t>> entries;
};

}  // namespace

int main(int argc, char** argv)
{
    return gw::runGateway(
        argc,
        argv,
        "gateway_probe_adapter",
        {
            gw::udpBridge(),
            gw::customBridge(
                "probe",
                []() -> std::expected<std::unique_ptr<gw::Bridge>, gw::Error> {
                    fault("create");
                    if (wanted("create_refused")) {
                        return std::unexpected(gw::Error{gw::Status::Config, "no probe here"});
                    }
                    if (wanted("create_null")) {
                        return nullptr;
                    }
                    return std::make_unique<ProbeBridge>();
                }
            ),
            gw::trdpBridge(
                []() -> std::expected<std::unique_ptr<gw::trdp::ITrdpDriver>, std::string> {
                    fault("trdp_create");
                    if (wanted("trdp_create_refused")) {
                        return std::unexpected(std::string{"no TRDP interface"});
                    }
                    return std::make_unique<LoopTrdp>();
                }
            ),
            gw::canBridge(
                []() -> std::expected<std::unique_ptr<gw::canopen::ICanOdDriver>, std::string> {
                    fault("can_create");
                    if (wanted("can_create_refused")) {
                        return std::unexpected(std::string{"no CAN interface"});
                    }
                    return std::make_unique<LoopCan>();
                }
            ),
        }
    );
}
