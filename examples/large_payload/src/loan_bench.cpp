/// Measures what sending and receiving a camera image or a lidar cloud costs in a cycle node.
///
///   hypha_loan_bench pub <image|cloud> <bytes> <hz> <seconds> <cycle-typed|cycle-loan>
///   hypha_loan_bench sub <image|cloud> <bytes> <seconds> <cycle-typed|cycle-view>
///   hypha_loan_bench memcpy <bytes>
///
/// pub cycle-typed / cycle-loan: a rate node at <hz> that sends the frame with
/// Output<M>::send(msg),
///            or writes it once into Output<M>::loan(); thread CPU per frame is step to step.
/// sub cycle-typed / cycle-view: a node triggered by Arrivals<M> or Arrivals<View<M>>, which
///            reads the message copied or in place. Its thread CPU per frame, from one frame to
///            the next, covers the receive with its CRC check, the decode or the view, and the
///            step.
/// memcpy:    what copying a frame of <bytes> costs in the memory of this host.
///
/// <bytes> of sub is not used: the publisher decides the size. hypha::runNode takes one
/// argument, the parameter file, so each run writes the two port tables it needs to a file of
/// its own (bench_util.h) and passes it on.

#include <hypha/hypha.h>

#include "bench_util.h"

#include <sensor_msgs/Image.h>
#include <sensor_msgs/PointCloud2.h>
#include <time.h>

#include <algorithm>
#include <array>
#include <chrono>
#include <cinttypes>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <string>
#include <utility>
#include <vector>

namespace {

using Clock = std::chrono::steady_clock;

/// CPU time of the calling thread: a preempted thread does not count the time it waited.
int64_t threadCpuNanos()
{
    timespec now{};
    clock_gettime(CLOCK_THREAD_CPUTIME_ID, &now);
    return static_cast<int64_t>(now.tv_sec) * 1'000'000'000 + now.tv_nsec;
}

int64_t nanosSince(Clock::time_point start)
{
    return std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now() - start).count();
}

/// The queue of the sink: its perStep().
inline constexpr uint32_t BENCH_DEPTH = 3;

// The vendor's point, as the Hesai SDK hands it over.
struct VendorPoint
{
    float    x, y, z, intensity;
    uint16_t ring;
    double   timestamp;
};

#pragma pack(push, 1)

struct CloudPoint
{
    float    x, y, z, intensity;
    uint16_t ring;
    double   timestamp;
};

#pragma pack(pop)
static_assert(sizeof(CloudPoint) == 26);

void fillFields(sensor_msgs::PointCloud2& cloud)
{
    using F = sensor_msgs::PointField;
    cloud.fields = {
        {.name = "x", .offset = offsetof(CloudPoint, x), .datatype = F::FLOAT32, .count = 1},
        {.name = "y", .offset = offsetof(CloudPoint, y), .datatype = F::FLOAT32, .count = 1},
        {.name = "z", .offset = offsetof(CloudPoint, z), .datatype = F::FLOAT32, .count = 1},
        {.name = "intensity",
         .offset = offsetof(CloudPoint, intensity),
         .datatype = F::FLOAT32,
         .count = 1},
        {.name = "ring", .offset = offsetof(CloudPoint, ring), .datatype = F::UINT16, .count = 1},
        {.name = "timestamp",
         .offset = offsetof(CloudPoint, timestamp),
         .datatype = F::FLOAT64,
         .count = 1},
    };
}

void convertPoints(const VendorPoint* in, size_t count, std::byte* out)
{
    for (size_t i = 0; i < count; ++i) {
        const CloudPoint p{in[i].x, in[i].y, in[i].z, in[i].intensity, in[i].ring, in[i].timestamp};
        std::memcpy(out + i * sizeof(CloudPoint), &p, sizeof(CloudPoint));
    }
}

// Four vendor buffers in turn, so a frame is not in the cache when it is copied (a camera's
// DMA or a lidar's packet decoder wrote it).
constexpr size_t RING = 4;

struct PubConfig
{
    bool        image{true};
    size_t      bytes{0};
    double      hz{30};
    double      seconds{10};
    std::string mode;
};

/// Image: 2448 wide, mono8 or rgb8 by size. Cloud: 26-byte points.
sensor_msgs::Image imageHead(size_t bytes)
{
    sensor_msgs::Image head;
    head.header.frame_id = "camera_optical";
    head.width = 2448;
    const bool rgb = bytes > 10'000'000;
    head.encoding = rgb ? "rgb8" : "mono8";
    head.step = head.width * (rgb ? 3U : 1U);
    head.height = static_cast<uint32_t>(bytes / head.step);
    return head;
}

size_t imageBytes(size_t bytes)
{
    const sensor_msgs::Image head = imageHead(bytes);
    return static_cast<size_t>(head.step) * head.height;
}

/// The thread CPU between one frame and the next: what one frame cost the receiving thread.
struct FrameCpu
{
    std::vector<int64_t> perFrame;
    int64_t              last{0};

    void mark()
    {
        const int64_t now = threadCpuNanos();
        if (this->last != 0) {
            this->perFrame.push_back(now - this->last);
        }
        this->last = now;
    }
};

/// The port tables of a bench run, each on `/bench`. The input steps the node; after 100 ms
/// without a frame a step runs with none, so the sink sees its time end.
inline constexpr const char* PUB_PORTS = "[ports.outputs.out]\ntopic = '/bench'\n";
inline constexpr const char* SUB_PORTS = "[ports.inputs.in]\ntopic = '/bench'\nsilence_ms = 100\n";

/// The span of a run, from the start of the node to the step that ends it, with the process CPU
/// time over it.
struct Window
{
    hypha_bench::RusageSample before;
    hypha_bench::RusageSample after;
    Clock::time_point         began;
    Clock::time_point         ended;
    bool                      closed{false};

    void open()
    {
        this->before = hypha_bench::sampleRusage();
        this->began = Clock::now();
    }

    /// Ends the window once; the steps after the first call leave it as it is.
    void close()
    {
        if (this->closed) {
            return;
        }
        this->after = hypha_bench::sampleRusage();
        this->ended = Clock::now();
        this->closed = true;
    }

    double secondsSoFar() const
    {
        return static_cast<double>(nanosSince(this->began)) / 1e9;
    }

    double seconds() const
    {
        return std::chrono::duration<double>(this->ended - this->began).count();
    }

    double cpuSeconds() const
    {
        return (this->after.userSeconds - this->before.userSeconds)
             + (this->after.systemSeconds - this->before.systemSeconds);
    }
};

/// What a publisher run measured. The node writes it and the caller reads it after runNode
/// returns.
struct PubRun
{
    FrameCpu cpu;
    Window   window;
};

/// A rate node that sends one frame per step on `out`: with send(msg), as a node that fills a
/// message does, or written into a loan of the output.
template <typename M>
class SourceNode final : public hypha::Node
{
  public:
    struct Args
    {
        size_t                                 bound;
        double                                 hz;
        int                                    limit;
        std::function<void(hypha::Output<M>&)> fill;
        PubRun*                                run;
    };

    explicit SourceNode(const Args& args)
        : out(*this, "out", maxPayloadDynamic(args.bound)), args_(args)
    {
    }

    Output<M> out;

    void setup() override
    {
        this->setRate(hypha::Hz(this->args_.hz));
    }

    void started() override
    {
        this->args_.run->window.open();
    }

    void step(const hypha::CycleTime& /*time*/) override
    {
        this->args_.run->cpu.mark();
        if (++this->steps_ > this->args_.limit) {
            this->args_.run->window.close();
            hypha::requestStop();
            return;
        }
        this->args_.fill(this->out);
    }

  private:
    Args args_;
    int  steps_{0};
};

template <typename M>
int runSource(char* program, const typename SourceNode<M>::Args& args)
{
    hypha_bench::ParameterFile ports("loan_bench_pub", PUB_PORTS);
    std::array<char*, 2>       arguments = ports.arguments(program);
    return hypha::runNode<SourceNode<M>>(
        static_cast<int>(arguments.size()), arguments.data(), "loan_bench_pub", args
    );
}

int runPub(const PubConfig& config, char* program)
{
    const size_t payload = config.image ? imageBytes(config.bytes) : config.bytes / 26 * 26;
    const size_t points = payload / 26;
    const size_t bound = payload + 4096;
    const bool   loan = config.mode == "cycle-loan";
    std::vector<std::vector<uint8_t>>     frames(RING, std::vector<uint8_t>(payload));
    std::vector<std::vector<VendorPoint>> clouds(RING, std::vector<VendorPoint>(points));
    for (size_t r = 0; r < RING; ++r) {
        for (size_t i = 0; i < payload; ++i) {
            frames[r][i] = static_cast<uint8_t>(i * 7 + r);
        }
        for (size_t i = 0; i < points; ++i) {
            const float f = static_cast<float>(i + r);
            clouds[r][i] = {
                f, f + 1, f + 2, f + 3, static_cast<uint16_t>(i % 64), static_cast<double>(f) * 1e-6
            };
        }
    }
    sensor_msgs::PointCloud2 cloudHead;
    cloudHead.header.frame_id = "lidar";
    cloudHead.height = 1;
    fillFields(cloudHead);
    cloudHead.point_step = 26;
    cloudHead.width = static_cast<uint32_t>(points);
    cloudHead.row_step = static_cast<uint32_t>(points * 26);
    size_t     frame = 0;
    uint64_t   failed = 0;
    const auto fillImage = [&](hypha::Output<sensor_msgs::Image>& out) {
        const std::vector<uint8_t>& pixels = frames[frame++ % RING];
        if (!loan) {
            sensor_msgs::Image message = imageHead(config.bytes);
            message.data.assign(pixels.begin(), pixels.end());
            out.send(message);
            return;
        }
        auto loaned = out.loan(imageHead(config.bytes), payload);
        if (!loaned) {
            ++failed;
            return;
        }
        std::memcpy(loaned->data().data(), pixels.data(), payload);
        out.send(std::move(*loaned));
    };
    const auto fillCloud = [&](hypha::Output<sensor_msgs::PointCloud2>& out) {
        const std::vector<VendorPoint>& in = clouds[frame++ % RING];
        if (!loan) {
            sensor_msgs::PointCloud2 message = cloudHead;
            message.data.resize(points * 26);
            convertPoints(in.data(), points, reinterpret_cast<std::byte*>(message.data.data()));
            out.send(message);
            return;
        }
        sensor_msgs::PointCloud2 head = cloudHead;
        auto                     loaned = out.loan(head, payload);
        if (!loaned) {
            ++failed;
            return;
        }
        convertPoints(in.data(), points, loaned->data().data());
        out.send(std::move(*loaned));
    };
    PubRun    run;
    const int limit = static_cast<int>(config.seconds * config.hz) + 5;
    const int exitCode =
        config.image
            ? runSource<sensor_msgs::Image>(program, {bound, config.hz, limit, fillImage, &run})
            : runSource<sensor_msgs::PointCloud2>(
                  program, {bound, config.hz, limit, fillCloud, &run}
              );
    if (exitCode != hypha::kExitClean) {
        return exitCode;
    }
    // The first steps warm the slots: they are left out.
    std::vector<int64_t> perFrame = run.cpu.perFrame;
    if (perFrame.size() > 5) {
        perFrame.erase(perFrame.begin(), perFrame.begin() + 5);
    }
    std::sort(perFrame.begin(), perFrame.end());
    std::printf(
        "RESULT pub %s %zu B %.0f Hz %s sent=%zu failed=%" PRIu64
        " cpu_pct=%.1f thread_cpu_us: frame_p50=%.0f frame_p99=%.0f\n",
        config.image ? "image" : "cloud",
        payload,
        config.hz,
        config.mode.c_str(),
        frame,
        failed,
        100.0 * run.window.cpuSeconds() / run.window.seconds(),
        hypha_bench::percentileNs(perFrame, 0.5) / 1e3,
        hypha_bench::percentileNs(perFrame, 0.99) / 1e3
    );
    return 0;
}

template <typename M>
uint8_t lastByte(const M& message)
{
    return message.data.empty() ? 0 : message.data.back();
}

template <typename M>
uint8_t lastByte(const hypha::ViewPtr<M>& view)
{
    return view->data.empty() ? 0 : view->data.back();
}

/// What a subscriber run measured. The node writes it and the caller reads it after runNode
/// returns.
struct SubRun
{
    FrameCpu cpu;
    Window   window;
    uint64_t received{0};
    uint64_t checksum{0};
};

/// A node triggered by each frame of `/bench`: Arrivals<M>, or Arrivals<View<M>> in place. It
/// ends the run when its time is up.
template <typename Port>
class SinkNode final : public hypha::Node
{
  public:
    struct Args
    {
        double  seconds;
        SubRun* run;
    };

    explicit SinkNode(const Args& args) : args_(args)
    {
    }

    Arrivals<Port> input{*this, "in", perStep(BENCH_DEPTH)};

    void setup() override
    {
        this->setTrigger(this->input);
    }

    void started() override
    {
        this->args_.run->window.open();
    }

    void step(const hypha::CycleTime& /*time*/) override
    {
        SubRun& run = *this->args_.run;
        for (const auto& sample : this->input.samples()) {
            ++run.received;
            run.checksum += lastByte(sample);
            run.cpu.mark();
        }
        if (run.window.secondsSoFar() > this->args_.seconds) {
            run.window.close();
            hypha::requestStop();
        }
    }

  private:
    Args args_;
};

template <typename Port>
int runSink(char* program, double seconds, SubRun& run)
{
    hypha_bench::ParameterFile          ports("loan_bench_sub", SUB_PORTS);
    std::array<char*, 2>                arguments = ports.arguments(program);
    const typename SinkNode<Port>::Args args{seconds, &run};
    return hypha::runNode<SinkNode<Port>>(
        static_cast<int>(arguments.size()), arguments.data(), "loan_bench_sub", args
    );
}

int runSub(char* program, bool image, double seconds, const std::string& mode)
{
    SubRun run;
    run.cpu.perFrame.reserve(4096);
    int exitCode = 0;
    if (mode == "cycle-typed") {
        exitCode = image ? runSink<sensor_msgs::Image>(program, seconds, run)
                         : runSink<sensor_msgs::PointCloud2>(program, seconds, run);
    } else {
        exitCode = image ? runSink<hypha::View<sensor_msgs::Image>>(program, seconds, run)
                         : runSink<hypha::View<sensor_msgs::PointCloud2>>(program, seconds, run);
    }
    if (exitCode != hypha::kExitClean) {
        return exitCode;
    }
    std::sort(run.cpu.perFrame.begin(), run.cpu.perFrame.end());
    std::printf(
        "RESULT sub %s %s received=%" PRIu64 " cpu_pct=%.1f cpu_ms_per_msg=%.2f "
        "thread_cpu_us: frame_p50=%.0f frame_p99=%.0f (checksum %" PRIu64 ")\n",
        image ? "image" : "cloud",
        mode.c_str(),
        run.received,
        100.0 * run.window.cpuSeconds() / run.window.seconds(),
        run.received ? 1e3 * run.window.cpuSeconds() / static_cast<double>(run.received) : 0.0,
        hypha_bench::percentileNs(run.cpu.perFrame, 0.5) / 1e3,
        hypha_bench::percentileNs(run.cpu.perFrame, 0.99) / 1e3,
        run.checksum
    );
    return 0;
}

int runMemcpy(size_t bytes)
{
    // A frame of 1 byte to 1 GiB: what a camera or a lidar sends.
    if (bytes == 0 || bytes > (size_t{1} << 30)) {
        std::fprintf(stderr, "memcpy: the frame size must be 1 byte to 1 GiB\n");
        return 2;
    }
    std::vector<std::vector<uint8_t>> src(RING, std::vector<uint8_t>(bytes, 1));
    std::vector<uint8_t>              dst(bytes, 0);
    std::vector<int64_t>              copyNs;
    std::vector<int64_t>              zeroNs;
    std::vector<int64_t>              freshNs;
    for (int i = 0; i < 64; ++i) {
        const Clock::time_point a = Clock::now();
        std::memcpy(dst.data(), src[static_cast<size_t>(i) % RING].data(), bytes);
        copyNs.push_back(nanosSince(a));
        const Clock::time_point b = Clock::now();
        std::memset(dst.data(), 0, bytes);
        zeroNs.push_back(nanosSince(b));
        // A new vector of the frame's size, filled: what make_shared<M> + decode does.
        const Clock::time_point c = Clock::now();
        std::vector<uint8_t>    fresh(bytes);
        std::memcpy(fresh.data(), src[static_cast<size_t>(i) % RING].data(), bytes);
        freshNs.push_back(nanosSince(c));
        if (fresh[bytes - 1] != 1) {
            return 1;
        }
    }
    std::sort(copyNs.begin(), copyNs.end());
    std::sort(zeroNs.begin(), zeroNs.end());
    std::sort(freshNs.begin(), freshNs.end());
    std::printf(
        "RESULT memcpy %zu B: memcpy_p50_us=%.0f (%.1f GB/s) memset_p50_us=%.0f "
        "new_vector_and_copy_p50_us=%.0f\n",
        bytes,
        hypha_bench::percentileNs(copyNs, 0.5) / 1e3,
        static_cast<double>(bytes) / static_cast<double>(hypha_bench::percentileNs(copyNs, 0.5)),
        hypha_bench::percentileNs(zeroNs, 0.5) / 1e3,
        hypha_bench::percentileNs(freshNs, 0.5) / 1e3
    );
    return 0;
}

}  // namespace

int main(int argc, char** argv)
{
    if (argc < 3) {
        std::fprintf(stderr, "usage: see the file comment\n");
        return 2;
    }
    const std::string verb = argv[1];
    try {
        if (verb == "memcpy") {
            return runMemcpy(std::strtoull(argv[2], nullptr, 10));
        }
        const bool image = std::string(argv[2]) == "image";
        if (verb == "pub" && argc == 7) {
            const std::string mode = argv[6];
            if (mode == "cycle-typed" || mode == "cycle-loan") {
                return runPub(
                    {image,
                     std::strtoull(argv[3], nullptr, 10),
                     std::atof(argv[4]),
                     std::atof(argv[5]),
                     mode},
                    argv[0]
                );
            }
        }
        if (verb == "sub" && argc == 6) {
            const std::string mode = argv[5];
            if (mode == "cycle-typed" || mode == "cycle-view") {
                return runSub(argv[0], image, std::atof(argv[4]), mode);
            }
        }
    } catch (const std::exception& error) {
        std::fprintf(stderr, "loan_bench: %s\n", error.what());
        return 1;
    }
    std::fprintf(stderr, "usage: see the file comment\n");
    return 2;
}
