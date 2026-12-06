#include "hypha_gateway/trdp.h"

#include <algorithm>
#include <limits>
#include <string>
#include <utility>
#include <variant>

namespace hypha::gateway {

namespace {

trdp::ElementType elementOf(fieldbus::Scalar scalar)
{
    switch (scalar) {
        case fieldbus::Scalar::Bool:
            return trdp::ElementType::Bool8;
        case fieldbus::Scalar::U8:
            return trdp::ElementType::UInt8;
        case fieldbus::Scalar::U16:
            return trdp::ElementType::UInt16;
        case fieldbus::Scalar::U32:
            return trdp::ElementType::UInt32;
        case fieldbus::Scalar::U64:
            return trdp::ElementType::UInt64;
        case fieldbus::Scalar::I8:
            return trdp::ElementType::Int8;
        case fieldbus::Scalar::I16:
            return trdp::ElementType::Int16;
        case fieldbus::Scalar::I32:
            return trdp::ElementType::Int32;
        case fieldbus::Scalar::I64:
            return trdp::ElementType::Int64;
        case fieldbus::Scalar::F32:
            return trdp::ElementType::Real32;
        case fieldbus::Scalar::F64:
            return trdp::ElementType::Real64;
    }
    return trdp::ElementType::UInt8;
}

void addBytes(trdp::DataSet& dataset, size_t count)
{
    if (count != 0) {
        dataset.elements.push_back({trdp::ElementType::UInt8, static_cast<uint32_t>(count)});
    }
}

fieldbus::Error driverRefusal(const fieldbus::Route& route, const std::string& reason)
{
    return fieldbus::Error{Status::Backend, "route `" + route.name + "`: " + reason};
}

}  // namespace

trdp::DataSet dataSetOf(const fieldbus::Route& route)
{
    std::vector<const fieldbus::Field*> fields;
    fields.reserve(route.fields.size());
    for (const fieldbus::Field& field : route.fields) {
        fields.push_back(&field);
    }
    // Sort by offset, widest container first so a narrower bit field never shadows a wider
    // container at the same offset.
    std::ranges::stable_sort(fields, [](const fieldbus::Field* lhs, const fieldbus::Field* rhs) {
        if (lhs->offset != rhs->offset) {
            return lhs->offset < rhs->offset;
        }
        return lhs->size > rhs->size;
    });
    uint32_t comId = 0;
    if (const auto found = route.endpoint.params.find("com_id");
        found != route.endpoint.params.end()) {
        if (const auto* value = std::get_if<int64_t>(&found->second);
            value != nullptr && *value >= 0 && *value <= std::numeric_limits<uint32_t>::max()) {
            comId = static_cast<uint32_t>(*value);
        }
    }
    trdp::DataSet dataset{.id = comId, .elements = {}, .size = route.datasetSize};
    size_t        next = 0;
    for (const fieldbus::Field* field : fields) {
        // Bit fields share their container: it is listed once.
        if (field->offset < next) {
            const size_t end = field->offset + field->size;
            if (end > next) {
                addBytes(dataset, end - next);
                next = end;
            }
            continue;
        }
        addBytes(dataset, field->offset - next);
        dataset.elements.push_back({elementOf(field->scalar), 1});
        next = field->offset + field->size;
    }
    addBytes(dataset, route.datasetSize - std::min(next, route.datasetSize));
    return dataset;
}

TrdpBridge::~TrdpBridge()
{
    if (this->driver == nullptr) {
        return;
    }
    for (const Port& port : this->ports) {
        this->driver->close(port.comId);
    }
}

std::expected<RouteId, fieldbus::Error> TrdpBridge::add(const fieldbus::Route& route)
{
    if (route.endpoint.kind != this->kind()) {
        return std::unexpected(
            fieldbus::Error{
                Status::InvalidArgument, "route `" + route.name + "` is not a TRDP route"
            }
        );
    }
    EndpointParams params(route);
    auto comIdValue = params.requiredInt("com_id", 0, std::numeric_limits<uint32_t>::max());
    if (!comIdValue.has_value()) {
        return std::unexpected(std::move(comIdValue.error()));
    }
    auto ip = params.requiredString("ip");
    if (!ip.has_value()) {
        return std::unexpected(std::move(ip.error()));
    }
    if (ip->empty()) {
        return std::unexpected(
            fieldbus::Error{
                Status::InvalidArgument,
                "route `" + route.name + "` endpoint: `ip` must not be empty"
            }
        );
    }
    auto periodValue = params.requiredInt("period_ms", 1, std::numeric_limits<uint32_t>::max());
    if (!periodValue.has_value()) {
        return std::unexpected(std::move(periodValue.error()));
    }
    if (auto done = params.finish(); !done.has_value()) {
        return std::unexpected(std::move(done.error()));
    }
    const auto comId = static_cast<uint32_t>(*comIdValue);
    const auto periodMs = static_cast<uint32_t>(*periodValue);
    for (const Port& existing : this->ports) {
        if (existing.comId == comId) {
            return std::unexpected(
                fieldbus::Error{
                    Status::InvalidArgument,
                    "route `" + route.name + "`: ComId " + std::to_string(comId)
                        + " is already open"
                }
            );
        }
    }
    std::expected<RouteId, fieldbus::Error> id = this->endpoints.add(route);
    if (!id.has_value()) {
        return id;
    }
    const size_t datasetSize = this->endpoints.datasetSize(*id);
    const trdp::DataSet dataset =
        route.fields.empty()
            ? trdp::DataSet{
                  .id = comId,
                  .elements = {{trdp::ElementType::UInt8, static_cast<uint32_t>(datasetSize)}},
                  .size = datasetSize,
              }
            : dataSetOf(route);
    const bool                       sink = route.direction == fieldbus::Direction::In;
    const trdp::PdPort               port{comId, std::move(*ip), periodMs};
    std::expected<void, std::string> opened =
        sink ? this->driver->openSink(port, dataset) : this->driver->openSource(port, dataset);
    if (!opened.has_value()) {
        static_cast<void>(this->endpoints.remove(*id));
        return std::unexpected(driverRefusal(route, opened.error()));
    }
    Port entry{
        .id = *id,
        .comId = comId,
        .sink = sink,
        .sending = false,
        .seen = false,
        .sequence = 0,
        .lastState = trdp::PdState::NoData,
        .putFailed = false,
        .buffer = std::vector<uint8_t>(sink ? datasetSize : 0),
    };
    this->ports.push_back(std::move(entry));
    return id;
}

bool TrdpBridge::remove(RouteId id)
{
    const auto found = std::ranges::find_if(this->ports, [id](const Port& port) {
        return port.id == id;
    });
    if (found == this->ports.end()) {
        return false;
    }
    this->driver->close(found->comId);
    this->ports.erase(found);
    return this->endpoints.remove(id);
}

void TrdpBridge::cycle()
{
    this->driver->process();
    for (Port& port : this->ports) {
        if (!port.sink) {
            continue;
        }
        const trdp::PdReceive received = this->driver->get(port.comId, port.buffer);
        port.lastState = received.state;
        switch (received.state) {
            case trdp::PdState::NoData:
                break;
            case trdp::PdState::TimedOut:
                port.seen = false;
                this->endpoints.countStale(port.id);
                break;
            case trdp::PdState::Corrupt:
                this->endpoints.countRefused(port.id);
                break;
            case trdp::PdState::Fresh:
                if (port.seen && received.sequence == port.sequence) {
                    break;
                }
                port.seen = true;
                port.sequence = received.sequence;
                // A telegram longer than the buffer is refused before any byte is read.
                if (received.size > port.buffer.size()) {
                    this->endpoints.countRefused(port.id);
                    break;
                }
                // A refused dataset is counted by the manager.
                static_cast<void>(this->endpoints.publish(
                    port.id, std::span<const uint8_t>(port.buffer).first(received.size)
                ));
                break;
        }
    }
    for (Port& port : this->ports) {
        if (port.sink) {
            continue;
        }
        std::expected<std::span<const uint8_t>, fieldbus::Health> dataset =
            this->endpoints.output(port.id);
        if (dataset.has_value()) {
            std::expected<void, std::string> sent = this->driver->put(port.comId, *dataset);
            if (sent.has_value()) {
                port.sending = true;
                port.putFailed = false;
                this->endpoints.countForwarded(port.id);
                continue;
            }
            port.putFailed = true;
            this->lastPutError = std::move(sent.error());
            this->endpoints.countRefused(port.id);
        } else {
            port.putFailed = false;
        }
        if (port.sending) {
            this->driver->stop(port.comId);
            port.sending = false;
        }
    }
}

hypha::HealthCheck TrdpBridge::health() const
{
    size_t sinks = 0;
    size_t sources = 0;
    size_t timedOut = 0;
    size_t corrupt = 0;
    size_t noData = 0;
    size_t putErrors = 0;
    for (const Port& port : this->ports) {
        if (port.sink) {
            sinks += 1;
            switch (port.lastState) {
                case trdp::PdState::TimedOut:
                    timedOut += 1;
                    break;
                case trdp::PdState::Corrupt:
                    corrupt += 1;
                    break;
                case trdp::PdState::NoData:
                    noData += 1;
                    break;
                case trdp::PdState::Fresh:
                    break;
            }
        } else {
            sources += 1;
            if (port.putFailed) {
                putErrors += 1;
            }
        }
    }
    const std::string stats =
        "sinks=" + std::to_string(sinks) + " sources=" + std::to_string(sources);
    if (putErrors > 0) {
        return makeHealthCheck(
            "bridge/trdp",
            HealthLevel::Error,
            "put failed on " + std::to_string(putErrors) + " source(s): " + this->lastPutError
                + " (" + stats + ")"
        );
    }
    if (timedOut > 0) {
        return makeHealthCheck(
            "bridge/trdp",
            HealthLevel::Stale,
            std::to_string(timedOut) + " sink(s) timed out (" + stats + ")"
        );
    }
    if (corrupt > 0) {
        return makeHealthCheck(
            "bridge/trdp",
            HealthLevel::Warn,
            std::to_string(corrupt) + " sink(s) corrupt (" + stats + ")"
        );
    }
    if (noData > 0) {
        return makeHealthCheck(
            "bridge/trdp",
            HealthLevel::Warn,
            std::to_string(noData) + " sink(s) awaiting data (" + stats + ")"
        );
    }
    return makeHealthCheck("bridge/trdp", HealthLevel::Ok, "ok (" + stats + ")");
}

BridgeFactory trdpBridge(TrdpDriverFactory createDriver)
{
    return [create = std::move(createDriver)](
               EndpointManager& endpoints
           ) -> std::expected<std::unique_ptr<Bridge>, fieldbus::Error> {
        if (!create) {
            return std::unexpected(
                fieldbus::Error{Status::InvalidArgument, "TRDP driver factory is empty"}
            );
        }
        std::expected<std::unique_ptr<trdp::ITrdpDriver>, std::string> driver = create();
        if (!driver.has_value()) {
            return std::unexpected(
                fieldbus::Error{Status::Backend, "TRDP driver: " + driver.error()}
            );
        }
        if (*driver == nullptr) {
            return std::unexpected(
                fieldbus::Error{Status::Backend, "TRDP driver factory returned null"}
            );
        }
        return std::make_unique<TrdpBridge>(endpoints, std::move(*driver));
    };
}

}  // namespace hypha::gateway
