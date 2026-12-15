#pragma once

/// @file The frame of `/large_frames`, the queue of its sinks and the port tables of both
///       programs. Both programs include it; either one may start first.

#include <sensor_msgs/Image.h>

#include <algorithm>
#include <cstddef>
#include <cstdint>

namespace hypha_bench {

/// A short queue: a frame is megabytes, and the pool of the source holds a queue of this
/// depth for every sink.
inline constexpr size_t LARGE_FRAME_DEPTH = 4;

/// The width of a frame in pixels, one byte each (mono8).
inline constexpr size_t LARGE_FRAME_WIDTH = 2048;

/// The room a frame's header, its two strings and the length of its array may take beyond
/// the pixels, for the payload bound of the output.
inline constexpr size_t LARGE_FRAME_HEAD_ROOM = 4096;

/// The port table of the source: its one output.
inline constexpr const char* SOURCE_PORTS = "[ports.outputs.frames]\ntopic = \"/large_frames\"\n";

/// The port table of the sink: its one input, which steps the node. After 100 ms without a
/// frame a step runs with none, so the sink sees its deadline while the source is silent.
inline constexpr const char* SINK_PORTS =
    "[ports.inputs.frames]\ntopic = \"/large_frames\"\nsilence_ms = 100\n";

/// The head of a frame of at most @p bytes: whole rows of mono8 pixels. Its array is empty;
/// the pixels are the loaned field.
inline sensor_msgs::Image frameHead(size_t bytes)
{
    sensor_msgs::Image head;
    head.header.frame_id = "large_camera";
    head.width = static_cast<uint32_t>(std::min(bytes, LARGE_FRAME_WIDTH));
    head.height = head.width == 0U ? 0U : static_cast<uint32_t>(bytes / head.width);
    head.encoding = "mono8";
    head.step = head.width;
    return head;
}

/// @return The bytes of the pixels that frameHead(@p bytes) describes.
inline size_t frameBytes(size_t bytes)
{
    const sensor_msgs::Image head = frameHead(bytes);
    return static_cast<size_t>(head.step) * head.height;
}

}  // namespace hypha_bench
