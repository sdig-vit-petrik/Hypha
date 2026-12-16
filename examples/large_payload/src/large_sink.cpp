/// Receives what large_source sends and reports latency and loss.
///
///   large_sink --expect 2000
///
/// A triggered hypha::Node: one step for each frame, which it reads in place from the slot
/// the frame arrived in. The sink stops after --expect frames, or after 60 s. hypha::runNode
/// takes one argument, the parameter file, so main parses the flag itself and gives runNode a
/// small parameter file of the port table (bench_util.h).
///
/// The latency of a frame is the time from the stamp the source wrote just before the send
/// to the start of the step that reads it.

#include <hypha/hypha.h>

#include "bench_util.h"
#include "large_frame_type.h"

#include <sensor_msgs/Image.h>

#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdlib>
#include <exception>
#include <string>
#include <vector>

namespace {

struct Options
{
    uint64_t warmup{50};
    uint64_t expectedFrames{2000};
};

/// What a run counted. The node writes it and main reads it after runNode returns.
struct Report
{
    std::vector<int64_t> latencyNs;
    uint64_t             received{0};
    uint64_t             gaps{0};
    uint64_t             frameBytes{0};
};

class Sink final : public hypha::Node
{
  public:
    Arrivals<hypha::View<sensor_msgs::Image>> frames{
        *this, "frames", perStep(hypha_bench::LARGE_FRAME_DEPTH)
    };

    Sink(const Options& options, Report* report) : options_(options), report_(report)
    {
    }

    void setup() override
    {
        this->setTrigger(this->frames);
    }

    void started() override
    {
        this->deadline_ = hypha_bench::wallNowNanos() + 60'000'000'000;
    }

    void step(const hypha::CycleTime& /*time*/) override
    {
        const int64_t arrivedAt = hypha_bench::wallNowNanos();
        for (const hypha::ViewPtr<sensor_msgs::Image>& frame : this->frames.samples()) {
            this->count(*frame, arrivedAt);
        }
        const bool enoughFrames = this->report_->received >= this->options_.expectedFrames;
        const bool deadlinePassed = arrivedAt >= this->deadline_;
        if (enoughFrames || deadlinePassed) {
            hypha::requestStop();
        }
    }

  private:
    void count(const hypha::View<sensor_msgs::Image>& frame, int64_t arrivedAt)
    {
        const uint32_t sequence = frame.header.seq;
        // The sequence numbers wrap, so the gap is taken modulo 2^32.
        const bool skipped = this->hasLastSeen_ && sequence != this->lastSeen_ + 1;
        if (skipped) {
            this->report_->gaps += sequence - this->lastSeen_ - 1;
        }
        this->lastSeen_ = sequence;
        this->hasLastSeen_ = true;
        this->report_->frameBytes = frame.data.size();

        const std::optional<hypha::Time> sentAt = hypha::fromRosTime(frame.header.stamp);
        const bool pastWarmup = this->report_->received >= this->options_.warmup;
        if (pastWarmup && sentAt.has_value()) {
            this->report_->latencyNs.push_back(arrivedAt - sentAt->nanos());
        }
        ++this->report_->received;
    }

    Options  options_;
    Report*  report_;
    int64_t  deadline_{0};
    bool     hasLastSeen_{false};
    uint32_t lastSeen_{0};
};

}  // namespace

int main(int argc, char** argv)
{
    int expected = 2000;
    for (int i = 1; i + 1 < argc; i += 2) {
        if (std::string(argv[i]) == "--expect") {
            expected = std::atoi(argv[i + 1]);
        }
    }
    Options options;
    // A non-positive --expect means no frame is awaited. The run then ends at its first step.
    options.expectedFrames = expected > 0 ? static_cast<uint64_t>(expected) : 0;

    Report report;
    report.latencyNs.reserve(static_cast<size_t>(options.expectedFrames));

    int exitCode = 1;
    try {
        hypha_bench::ParameterFile ports("large_sink", hypha_bench::SINK_PORTS);
        std::array<char*, 2>       arguments = ports.arguments(argv[0]);
        exitCode = hypha::runNode<Sink>(
            static_cast<int>(arguments.size()), arguments.data(), "large_sink", options, &report
        );
    } catch (const std::exception& error) {
        HYPHA_LOG_ERROR("large_sink: {}", error.what());
        return 1;
    }
    if (exitCode != hypha::kExitClean) {
        return exitCode;
    }

    std::sort(report.latencyNs.begin(), report.latencyNs.end());
    HYPHA_LOG_INFO(
        "large_sink: received={} gaps={} bytes={} p50={}us p99={}us p999={}us",
        report.received,
        report.gaps,
        report.frameBytes,
        hypha_bench::percentileUs(report.latencyNs, 0.50),
        hypha_bench::percentileUs(report.latencyNs, 0.99),
        hypha_bench::percentileUs(report.latencyNs, 0.999)
    );

    return report.received > 0 ? 0 : 1;
}
