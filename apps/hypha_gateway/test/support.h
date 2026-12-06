#pragma once

// What the gateway tests share: a manifest written for one test, a bus pump, and the
// messages of examples/gateway/msg.

#include "hypha/fieldbus.h"
#include "hypha/node.h"
#include "hypha/raw_api.h"

#include <gtest/gtest.h>

#include <cstddef>
#include <cstdint>
#include <expected>
#include <filesystem>
#include <fstream>
#include <functional>
#include <memory>
#include <string>
#include <vector>

namespace gateway_test {

/// The test's own bus topic.
inline std::string topic(const std::string& name)
{
    const auto* running = ::testing::UnitTest::GetInstance()->current_test_info();
    return std::string("/") + running->test_suite_name() + "/" + running->name() + name;
}

/// A manifest of @p routes, with the example and standard .msg directories, loaded. An
/// `out` route needs a silence limit: the default is an hour, which no test reaches.
inline std::expected<hypha::fieldbus::Manifest, hypha::fieldbus::Error> manifest(
    const std::string& routes,
    const std::string& supervision = "[supervision]\nsilence_ms = 3600000\n"
)
{
    const std::filesystem::path path = std::filesystem::temp_directory_path() / "gateway.toml";
    {
        std::ofstream file(path);
        file << "msg_paths = [\"" HYPHA_GATEWAY_EXAMPLE_MSG "\"]\n"
             << "[cycle]\nrate_hz = 100\n"
             << supervision << "\n"
             << routes;
    }
    auto loaded = hypha::fieldbus::Manifest::load(path.string());
    std::filesystem::remove(path);
    return loaded;
}

/// Collects the payloads of a raw subscriber.
struct Collector
{
    std::shared_ptr<std::vector<std::vector<uint8_t>>> seen =
        std::make_shared<std::vector<std::vector<uint8_t>>>();

    void operator()(const hypha::RawSample& sample) const
    {
        this->seen->emplace_back(sample.bytes.begin(), sample.bytes.end());
    }
};

/// The ROS type of @p route, as its plan resolves it.
inline hypha::RawType
rawTypeOf(const hypha::fieldbus::Manifest& manifest, const hypha::fieldbus::Route& route)
{
    auto plan = hypha::fieldbus::Plan::compile(manifest, route);
    return plan.has_value() ? plan->rawType() : hypha::RawType{};
}

/// Run @p node in short slices until @p done holds; false when it never does. A slice
/// on a loaded machine can end before a sample arrives, so the count is generous.
inline bool pumpUntil(hypha::Node& node, const std::function<bool()>& done)
{
    constexpr int SLICES = 500;
    for (int slice = 0; slice < SLICES; ++slice) {
        if (done()) {
            return true;
        }
        static_cast<void>(node.runFor(hypha::Duration::fromMillis(2)));
    }
    return done();
}

/// train_msgs/DoorCommand: door_id, release, life_sign, ROS 1 little-endian.
inline std::vector<uint8_t> doorCommand(uint16_t door, bool release, uint32_t life)
{
    return {
        static_cast<uint8_t>(door & 0xFFU),
        static_cast<uint8_t>(door >> 8U),
        static_cast<uint8_t>(release ? 1 : 0),
        static_cast<uint8_t>(life & 0xFFU),
        static_cast<uint8_t>((life >> 8U) & 0xFFU),
        static_cast<uint8_t>((life >> 16U) & 0xFFU),
        static_cast<uint8_t>(life >> 24U),
    };
}

/// train_msgs/DoorStatus with an empty header: door_id, open, speed_kmh, life_sign.
inline std::vector<uint8_t> doorStatus(uint16_t door, bool open, float speed, uint32_t life)
{
    std::vector<uint8_t> bytes(16, 0);
    const auto           append = [&bytes](const void* value, size_t size) {
        const auto* first = static_cast<const uint8_t*>(value);
        bytes.insert(bytes.end(), first, first + size);
    };
    const uint8_t flag = open ? 1 : 0;
    append(&door, sizeof(door));
    append(&flag, sizeof(flag));
    append(&speed, sizeof(speed));
    append(&life, sizeof(life));
    return bytes;
}

/// The fields of a door_command route: door_id u16 at 0, release bit 7 of 2, life_sign at 4.
inline constexpr const char* DOOR_COMMAND_FIELDS =
    "dataset_size = 8\nalive_field = \"life_sign\"\n"
    "[[routes.fields]]\nmsg = \"door_id\"\noffset = 0\ntype = \"u16\"\n"
    "[[routes.fields]]\nmsg = \"release\"\noffset = 2\nbit = 7\nbits = 1\ntype = \"u8\"\n"
    "[[routes.fields]]\nmsg = \"life_sign\"\noffset = 4\ntype = \"u32\"\n";

}  // namespace gateway_test
