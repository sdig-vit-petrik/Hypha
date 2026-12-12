#pragma once

// What the gateway tests share: a manifest written for one test, a bus pump, and live
// schema records for train_msgs/DoorCommand and train_msgs/DoorStatus.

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

/// The health of an outgoing route's bus input before its first message, once it is silent,
/// and while its alive field stands.
inline constexpr hypha::fieldbus::Health WAITING{hypha::InputVerdict::NeverArrived, false};
inline constexpr hypha::fieldbus::Health SILENT{hypha::InputVerdict::Stale, false};
inline constexpr hypha::fieldbus::Health STAGNANT{hypha::InputVerdict::Usable, true};

/// The test's own bus topic.
inline std::string topic(const std::string& name)
{
    const auto* running = ::testing::UnitTest::GetInstance()->current_test_info();
    return std::string("/") + running->test_suite_name() + "/" + running->name() + name;
}

/// A manifest of @p routes, loaded. An `out` route needs a silence limit: the default is
/// an hour, which no test reaches.
inline std::expected<hypha::fieldbus::Manifest, hypha::fieldbus::Error> manifest(
    const std::string& routes,
    const std::string& supervision = "[supervision]\nsilence_ms = 3600000\n"
)
{
    const std::filesystem::path path = std::filesystem::temp_directory_path() / "gateway.toml";
    {
        std::ofstream file(path);
        file << "[cycle]\nrate_hz = 100\n" << supervision << "\n" << routes;
    }
    auto loaded = hypha::fieldbus::Manifest::load(path.string());
    std::filesystem::remove(path);
    return loaded;
}

/// Live schema identity of `train_msgs/DoorCommand`.
inline hypha::RawType doorCommandType()
{
    return hypha::RawType{
        .dataType = "train_msgs/DoorCommand",
        .md5 = "463afa8e607c5c1ba4db5cef92b85527",
        .definition = "uint16 door_id\nbool release\nuint32 life_sign\n",
    };
}

/// Live schema identity of `train_msgs/DoorStatus`.
inline hypha::RawType doorStatusType()
{
    return hypha::RawType{
        .dataType = "train_msgs/DoorStatus",
        .md5 = "736fe693fd956cddc7574700c38f478f",
        .definition =
            "std_msgs/Header header\n"
            "uint16 door_id\n"
            "bool open\n"
            "float32 speed_kmh\n"
            "uint32 life_sign\n"
            "================================================================================\n"
            "MSG: std_msgs/Header\n"
            "uint32 seq\n"
            "time stamp\n"
            "string frame_id\n",
    };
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
