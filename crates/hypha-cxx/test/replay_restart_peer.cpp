// The C++ participant of the playback scenarios (apps/hypha_tools/tests/playback_scenarios.rs):
// a 50 Hz cycle node on simulated time that reads `/restart_data` and prints what it saw, so a
// test asserts on counts, never on speed (#149).
//
//   replay_restart_peer: ready                       once its input is subscribed
//   replay_restart_peer: first step, rejoined <0|1>  at its first step (1 after a backward
//                                                     /clock built the node again)
//   replay_restart_peer: received <n>                each step the count of samples changes
//
// HYPHA_TEST_STEP_MS=<ms> makes every step sleep that long: a node slower than the rate.

#include "hypha/cycle_node.h"
#include "hypha/hypha.h"

#include <std_msgs/UInt8.h>

#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <thread>

namespace {

class RestartPeer final : public hypha::CycleNode
{
  public:
    Arrivals<std_msgs::UInt8> data{*this, hypha::Topic{"/restart_data"}, unsupervised};

    RestartPeer()
    {
        ++kBuilds;
        this->setRate(hypha::Hz(50.0));
        if (const char* ms = std::getenv("HYPHA_TEST_STEP_MS")) {
            this->stepMillis_ = std::stoi(ms);
        }
    }

    void started(hypha::Node&) override
    {
        std::printf("replay_restart_peer: ready\n");
        std::fflush(stdout);
    }

    hypha::State step(const hypha::CycleTime&) override
    {
        if (!this->printed_) {
            this->printed_ = true;
            std::printf("replay_restart_peer: first step, rejoined %d\n", kBuilds > 1 ? 1 : 0);
        }
        const uint64_t before = this->received_;
        this->received_ += this->data.samples().size();
        if (this->received_ != before) {
            std::printf(
                "replay_restart_peer: received %llu\n",
                static_cast<unsigned long long>(this->received_)
            );
        }
        std::fflush(stdout);
        if (this->stepMillis_ > 0) {
            std::this_thread::sleep_for(std::chrono::milliseconds(this->stepMillis_));
        }
        return hypha::ready();
    }

  private:
    /// The applications this process has built: one, and one more per backward /clock.
    static inline int kBuilds = 0;

    bool     printed_{false};
    uint64_t received_{0};
    int      stepMillis_{0};
};

}  // namespace

int main(int argc, char** argv)
{
    return hypha::runNode<RestartPeer>(argc, argv, "replay_restart_peer");
}
