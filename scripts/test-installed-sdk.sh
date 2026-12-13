#!/usr/bin/env bash
# usage: scripts/test-installed-sdk.sh <prefix>
#
# Builds and runs consumers against an SDK that `cmake --install` put in
# <prefix>, the way ./install.sh and an application see it: find_package(hypha),
# hypha_generate_messages(), logging, runNode, and the
# loader refusing a missing versioned library.

set -e
set -u
set -o pipefail

cd "$(dirname "$0")/.."

PREFIX="$(cd "${1:?usage: $0 <prefix>}" && pwd)"
readonly PREFIX
WORK_DIR="$(mktemp -d)"
readonly WORK_DIR
trap 'rm -rf "${WORK_DIR}"' EXIT

abi_revision="$(tr -d '[:space:]' < abi.revision)"
if [ "$(uname -s)" = "Darwin" ]; then
  ffi_name="libhypha_ffi.${abi_revision}.dylib"
else
  ffi_name="libhypha_ffi.so.${abi_revision}"
fi
installed_ffi="$(find "${PREFIX}" -name "${ffi_name}" -type f -print -quit)"
if [ -z "${installed_ffi}" ]; then
  echo "ERROR: installed versioned library ${ffi_name} is missing." >&2
  exit 1
fi
installed_lib_dir="$(dirname "${installed_ffi}")"
if [ -e "${installed_lib_dir}/libhypha_ffi.so" ] || [ -e "${installed_lib_dir}/libhypha_ffi.dylib" ]; then
  echo "ERROR: install prefix contains an unversioned runtime library alias." >&2
  exit 1
fi

echo "==> Building a consumer with its own messages against the installed prefix..."
cmake -S test/package_consumer -B "${WORK_DIR}/consumer" \
  -DCMAKE_PREFIX_PATH="${PREFIX}"
cmake --build "${WORK_DIR}/consumer"
"${WORK_DIR}/consumer/hypha_package_consumer"

# Message headers sit at their ROS 1 path, <package>/<Name>.h, with no prefix.
echo "==> Checking the installed message header layout..."
for header in include/std_msgs/Header.h include/hypha_msgs/NodeState.h include/hypha_msgs/ros_time.h \
    include/std_srvs/SetBool.h include/std_srvs/Trigger.h include/std_srvs/Empty.h \
    include/nav_msgs/GetMap.h include/nav_msgs/GetMapResponse.h include/nav_msgs/LoadMap.h \
    include/sensor_msgs/SetCameraInfo.h include/diagnostic_msgs/SelfTest.h \
    include/tf2_msgs/FrameGraph.h share/hypha/msg/nav_msgs/GetMap.srv \
    share/hypha/msg/sensor_msgs/SetCameraInfo.srv; do
  if [ ! -f "${PREFIX}/${header}" ]; then
    echo "ERROR: installed ${header} is missing." >&2
    exit 1
  fi
done
if [ -e "${PREFIX}/include/hypha_msgs/std_msgs" ]; then
  echo "ERROR: message headers are still installed under the hypha_msgs/ prefix." >&2
  exit 1
fi
# The install names the headers this build generated: a file an older build left in
# the generated tree (test.sh plants this one) is not installed (#161).
if [ -e "${PREFIX}/include/std_msgs/RemovedMessage.h" ]; then
  echo "ERROR: a stale header of the build tree was installed." >&2
  exit 1
fi

# The SDK owns the definitions of each standard package: a call that names std_msgs with
# a definition of a name the package has is refused at configure time. A call with names of
# its own adds to the package (the consumer above does, to sensor_msgs).
echo "==> Checking that a second declaration of a standard package is refused..."
readonly REDECLARE_DIR="${WORK_DIR}/redeclare-src"
mkdir -p "${REDECLARE_DIR}/std_msgs"
printf 'float64 data\n' >"${REDECLARE_DIR}/std_msgs/Float64.msg"
cat >"${REDECLARE_DIR}/CMakeLists.txt" <<'EOF_REDECLARE'
cmake_minimum_required(VERSION 3.20)
project(hypha_redeclare LANGUAGES CXX)
find_package(hypha CONFIG REQUIRED)
hypha_generate_messages(PACKAGE std_msgs MSG_DIR "${CMAKE_CURRENT_SOURCE_DIR}/std_msgs")
EOF_REDECLARE
set +e
redeclare_output="$(cmake -S "${REDECLARE_DIR}" -B "${WORK_DIR}/redeclare" \
  -DCMAKE_PREFIX_PATH="${PREFIX}" 2>&1)"
redeclare_status=$?
set -e
if [ "${redeclare_status}" -eq 0 ]; then
  echo "ERROR: a second declaration of std_msgs was accepted." >&2
  exit 1
fi
# CMake wraps a long message, so the lines are joined before the match.
if ! tr -s '[:space:]' ' ' <<<"${redeclare_output}" | grep -q "std_msgs/Float64 is already defined by the SDK"; then
  echo "ERROR: the second declaration of std_msgs failed for another reason:" >&2
  echo "${redeclare_output}" >&2
  exit 1
fi

# Several ports of one build may each declare a package they share (#397): a second call
# from the same directory adds nothing, and one from another directory is refused with
# what to do.
echo "==> Checking that a shared package is declared once and two directories are refused..."
readonly SHARED_DIR="${WORK_DIR}/shared-src"
mkdir -p "${SHARED_DIR}/shared_msgs" "${SHARED_DIR}/copy/shared_msgs"
printf 'bool data\n' >"${SHARED_DIR}/shared_msgs/Flag.msg"
cp "${SHARED_DIR}/shared_msgs/Flag.msg" "${SHARED_DIR}/copy/shared_msgs/Flag.msg"
cat >"${SHARED_DIR}/CMakeLists.txt" <<'EOF_SHARED'
cmake_minimum_required(VERSION 3.20)
project(hypha_shared LANGUAGES CXX)
find_package(hypha CONFIG REQUIRED)
hypha_generate_messages(PACKAGE shared_msgs MSG_DIR "${CMAKE_CURRENT_SOURCE_DIR}/shared_msgs")
hypha_generate_messages(PACKAGE shared_msgs MSG_DIR "${CMAKE_CURRENT_SOURCE_DIR}/shared_msgs")
if(SECOND_DIRECTORY)
  hypha_generate_messages(PACKAGE shared_msgs MSG_DIR "${CMAKE_CURRENT_SOURCE_DIR}/copy/shared_msgs")
endif()
EOF_SHARED
cmake -S "${SHARED_DIR}" -B "${WORK_DIR}/shared" -DCMAKE_PREFIX_PATH="${PREFIX}" >/dev/null
set +e
shared_output="$(cmake -S "${SHARED_DIR}" -B "${WORK_DIR}/shared-two" -DSECOND_DIRECTORY=ON \
  -DCMAKE_PREFIX_PATH="${PREFIX}" 2>&1)"
shared_status=$?
set -e
if [ "${shared_status}" -eq 0 ]; then
  echo "ERROR: a package declared from two directories was accepted." >&2
  exit 1
fi
if ! tr -s '[:space:]' ' ' <<<"${shared_output}" | grep -q "declared from two directories"; then
  echo "ERROR: the second directory failed for another reason:" >&2
  echo "${shared_output}" >&2
  exit 1
fi

# An installed tool is a target too: hypha::topic runs the prefix's hypha topic.
echo "==> Running hypha::topic from the installed package..."
mkdir -p "${WORK_DIR}/tools"
cat > "${WORK_DIR}/tools/CMakeLists.txt" <<'CMAKE'
cmake_minimum_required(VERSION 3.20)
project(hypha_tools_consumer LANGUAGES CXX)
find_package(hypha CONFIG REQUIRED)
add_custom_target(topic_help ALL COMMAND hypha::topic --help VERBATIM)
CMAKE
cmake -S "${WORK_DIR}/tools" -B "${WORK_DIR}/tools/build" -DCMAKE_PREFIX_PATH="${PREFIX}"
cmake --build "${WORK_DIR}/tools/build"

# The short names: hy is hypha, and every tool `hypha --help` lists has its link
# hy<tool>; no old hypha_<tool> link is installed.
echo "==> Checking the installed short names hy and hy<tool>..."
for tool in $("${PREFIX}/bin/hypha" --help | sed -n '/^Tools:$/,/^$/s/^  \([a-z]*\) .*/\1/p'); do
  if [ ! -L "${PREFIX}/bin/hy${tool}" ]; then
    echo "ERROR: the installed link hy${tool} is missing." >&2
    exit 1
  fi
done
old_links="$(find "${PREFIX}/bin" -type l -name 'hypha_*' -print)"
if [ -n "${old_links}" ]; then
  echo "ERROR: old tool links are installed: ${old_links}" >&2
  exit 1
fi
readonly SHORT_DOMAIN="t_$$_sdk_hy"
HYPHA_DOMAIN="${SHORT_DOMAIN}" "${PREFIX}/bin/hy" topic list
HYPHA_DOMAIN="${SHORT_DOMAIN}" "${PREFIX}/bin/hytopic" list
"${PREFIX}/bin/hy" clean --domain "${SHORT_DOMAIN}"

# The installed hypha clean removes a domain nobody uses, then has nothing to remove.
echo "==> Running the installed hypha clean on a scratch test domain..."
readonly CLEAN_DOMAIN="t_$$_sdk_clean"
# Linux keeps a domain in /dev/shm (hypha_shm); macOS in /tmp.
if [ "$(uname -s)" = "Linux" ]; then
  readonly CLEAN_FILE="/dev/shm/hypha-${CLEAN_DOMAIN}/x"
else
  readonly CLEAN_FILE="/tmp/hypha-${CLEAN_DOMAIN}/x"
fi
mkdir -p "$(dirname "${CLEAN_FILE}")"
: >"${CLEAN_FILE}"
"${PREFIX}/bin/hypha" clean --domain "${CLEAN_DOMAIN}"
if [ -e "${CLEAN_FILE}" ]; then
  echo "ERROR: the installed hypha clean left ${CLEAN_FILE}." >&2
  exit 1
fi
clean_output="$("${PREFIX}/bin/hypha" clean --domain "${CLEAN_DOMAIN}")"
if [[ "${clean_output}" != *"nothing to remove"* ]]; then
  echo "ERROR: a second hypha clean did not report nothing to remove: ${clean_output}" >&2
  exit 1
fi

# The installed package finds Threads itself. A consumer that links only
# hypha::sdk must build and run without naming a Threads target.
echo "==> Building and running a consumer that links only hypha::sdk..."
readonly SDK_ONLY_DIR="${WORK_DIR}/sdk-only-src"
mkdir -p "${SDK_ONLY_DIR}"
cat >"${SDK_ONLY_DIR}/CMakeLists.txt" <<'EOF_SDK_ONLY'
cmake_minimum_required(VERSION 3.20)
project(hypha_sdk_only LANGUAGES CXX)
find_package(hypha CONFIG REQUIRED)
add_executable(hypha_sdk_only main.cpp)
target_link_libraries(hypha_sdk_only PRIVATE hypha::sdk)
EOF_SDK_ONLY
cat >"${SDK_ONLY_DIR}/main.cpp" <<'EOF_SDK_ONLY'
#include <hypha_base/clock.h>

int main()
{
    // The clock is a C ABI call, so the program loads libhypha_ffi.so at run time.
    (void)hypha::steadyNow();
    return 0;
}
EOF_SDK_ONLY
cmake -S "${SDK_ONLY_DIR}" -B "${WORK_DIR}/sdk-only" -DCMAKE_PREFIX_PATH="${PREFIX}"
cmake --build "${WORK_DIR}/sdk-only"
"${WORK_DIR}/sdk-only/hypha_sdk_only"

# The consumer's dependency names the ABI revision in its loader metadata. With
# that exact artifact missing, the loader must refuse to start the executable.
mv "${installed_ffi}" "${installed_ffi}.hidden"
set +e
"${WORK_DIR}/sdk-only/hypha_sdk_only" >/dev/null 2>&1
missing_library_status=$?
set -e
mv "${installed_ffi}.hidden" "${installed_ffi}"
if [ "${missing_library_status}" -eq 0 ]; then
  echo "ERROR: SDK consumer ran without its versioned hypha library." >&2
  exit 1
fi

echo "==> Building a logging consumer that links no Threads target itself..."
readonly LOG_CONSUMER_DIR="${WORK_DIR}/log-consumer-src"
mkdir -p "${LOG_CONSUMER_DIR}"
cat >"${LOG_CONSUMER_DIR}/CMakeLists.txt" <<'EOF_LOG_CONSUMER'
cmake_minimum_required(VERSION 3.20)
project(hypha_log_consumer LANGUAGES CXX)
find_package(hypha CONFIG REQUIRED)
add_executable(hypha_log_consumer main.cpp)
target_link_libraries(hypha_log_consumer PRIVATE hypha::sdk)
EOF_LOG_CONSUMER
cat >"${LOG_CONSUMER_DIR}/main.cpp" <<'EOF_LOG_CONSUMER'
#include <hypha_log/hypha_log.h>

HYPHA_LOG_MODULE_INIT("log_consumer")

int main()
{
    HYPHA_LOG_INFO("consumer started: value={}", 1);
    return 0;
}
EOF_LOG_CONSUMER
cmake -S "${LOG_CONSUMER_DIR}" -B "${WORK_DIR}/log-consumer" \
  -DCMAKE_PREFIX_PATH="${PREFIX}"
cmake --build "${WORK_DIR}/log-consumer"
log_consumer_output="$("${WORK_DIR}/log-consumer/hypha_log_consumer" 2>&1)"
if ! grep -q 'consumer started: value=1' <<<"${log_consumer_output}"; then
  echo "the logging consumer wrote no line: ${log_consumer_output}" >&2
  exit 1
fi

echo "==> Building, installing, and running a hypha_add_node() program from the install prefix..."
readonly RUN_NODE_DIR="${WORK_DIR}/run-node-src"
mkdir -p "${RUN_NODE_DIR}"
cat >"${RUN_NODE_DIR}/CMakeLists.txt" <<'EOF_RUN_NODE'
cmake_minimum_required(VERSION 3.20)
project(hypha_run_node_probe LANGUAGES CXX)
find_package(hypha CONFIG REQUIRED)
hypha_add_node(run_node_probe main.cpp)
install(TARGETS run_node_probe RUNTIME DESTINATION bin)
EOF_RUN_NODE
cat >"${RUN_NODE_DIR}/main.cpp" <<'EOF_RUN_NODE'
#include <hypha/hypha.h>
#include <std_srvs/SetBool.h>

// The probe sends a std_srvs/SetBool request on a topic of its own and stops its run when
// the request arrives, so it needs no other process. A .srv half is a plain message.
class Probe final : public hypha::CycleNode
{
  public:
    void setup(hypha::Node& node) override
    {
        this->setRate(hypha::Hz(100.0));
        this->requests = node.subscribe<std_srvs::SetBool::Request>(
            hypha::Topic{"~/set_enabled/request"},
            [](const hypha::Subscriber<std_srvs::SetBool::Request>::ConstPtr& request) {
                if (request->data) {
                    hypha::requestStop();
                }
            });
        this->sender = node.advertise<std_srvs::SetBool::Request>(
            hypha::Topic{"~/set_enabled/request"});
    }

    void step(const hypha::CycleTime&) override
    {
        static_cast<void>(this->sender.publish({.data = true}));
    }

  private:
    hypha::Subscriber<std_srvs::SetBool::Request> requests;
    hypha::Publisher<std_srvs::SetBool::Request>  sender;
};

int main(int argc, char** argv)
{
    return hypha::runNode<Probe>(argc, argv, "integrator_probe_node");
}
EOF_RUN_NODE
cmake -S "${RUN_NODE_DIR}" -B "${WORK_DIR}/run-node" -DCMAKE_PREFIX_PATH="${PREFIX}"
cmake --build "${WORK_DIR}/run-node"
cmake --install "${WORK_DIR}/run-node" --prefix "${WORK_DIR}/run-node-installed"
"${WORK_DIR}/run-node-installed/bin/run_node_probe"
set +e
"${WORK_DIR}/run-node-installed/bin/run_node_probe" first.toml extra.toml >/dev/null 2>&1
readonly RUN_NODE_USAGE=$?
set -e
if [ "${RUN_NODE_USAGE}" -ne 2 ]; then
  echo "ERROR: runNode with two arguments returned ${RUN_NODE_USAGE}, expected 2." >&2
  exit 1
fi

if [ -f "${PREFIX}/lib/cmake/hypha/hyphaGatewayTargets.cmake" ]; then
  echo "==> Building a custom gateway against installed hypha::gateway..."
  readonly GATEWAY_DIR="${WORK_DIR}/gateway-src"
  mkdir -p "${GATEWAY_DIR}"
  # No hypha_add_node and no hypha::sdk: the gateway's static library holds the node.
  cat >"${GATEWAY_DIR}/CMakeLists.txt" <<'EOF_GATEWAY'
cmake_minimum_required(VERSION 3.20)
project(hypha_gateway_probe LANGUAGES CXX)
find_package(hypha CONFIG REQUIRED)
add_executable(custom_gateway main.cpp)
target_link_libraries(custom_gateway PRIVATE hypha::gateway)
EOF_GATEWAY
  cat >"${GATEWAY_DIR}/main.cpp" <<'EOF_GATEWAY'
#include <hypha_gateway/bridge.h>
#include <hypha_gateway/can_driver.h>
#include <hypha_gateway/trdp_driver.h>

namespace gw = hypha::gateway;

class StubTrdp final : public gw::trdp::ITrdpDriver
{
  public:
    std::expected<void, std::string> openSink(const gw::trdp::PdPort&) override { return {}; }
    std::expected<void, std::string> openSource(const gw::trdp::PdPort&) override { return {}; }
    void close(uint32_t) override {}
    gw::trdp::PdReceive get(uint32_t, std::span<uint8_t>) override { return {}; }
    std::expected<void, std::string> put(uint32_t, std::span<const uint8_t>) override
    {
        return {};
    }
    void stop(uint32_t) override {}
    void process() override {}
};

class StubCan final : public gw::canopen::ICanOdDriver
{
  public:
    std::expected<void, std::string> open(uint8_t) override { return {}; }
    void close(uint8_t) override {}
    std::expected<void, std::string> read(uint8_t, uint16_t, uint8_t, std::span<uint8_t>) override
    {
        return {};
    }
    std::expected<void, std::string>
    write(uint8_t, uint16_t, uint8_t, std::span<const uint8_t>) override
    {
        return {};
    }
    gw::canopen::BusState state() override { return gw::canopen::BusState::Operational; }
};

class CustomBusBridge final : public gw::Bridge
{
  public:
    std::expected<gw::RouteId, gw::Error> add(gw::Endpoints& endpoints, const gw::Route& route) override
    {
        gw::EndpointParams params(route, "my_proprietary_bus");
        static_cast<void>(params.requiredInt("channel", 0, 255));
        if (auto done = params.finish(); !done.has_value()) {
            return std::unexpected(std::move(done.error()));
        }
        return endpoints.add(route);
    }
    bool remove(gw::Endpoints& endpoints, gw::RouteId id) override { return endpoints.remove(id); }
    void cycle(gw::Endpoints&) override {}
    gw::HealthCheck health() const override
    {
        return gw::makeHealthCheck("bridge/my_proprietary_bus", gw::HealthLevel::Ok, "ok");
    }
};

int main(int argc, char** argv)
{
    return gw::runGateway(argc, argv, "custom_gateway", {
        gw::udpBridge(),
        gw::trdpBridge([]() -> std::expected<std::unique_ptr<gw::trdp::ITrdpDriver>, std::string> {
            return std::make_unique<StubTrdp>();
        }),
        gw::canBridge([]() -> std::expected<std::unique_ptr<gw::canopen::ICanOdDriver>, std::string> {
            return std::make_unique<StubCan>();
        }),
        gw::customBridge("my_proprietary_bus", []() -> std::expected<std::unique_ptr<gw::Bridge>, gw::Error> {
            return std::make_unique<CustomBusBridge>();
        }),
    });
}
EOF_GATEWAY
  cmake -S "${GATEWAY_DIR}" -B "${WORK_DIR}/gateway" -DCMAKE_PREFIX_PATH="${PREFIX}"
  cmake --build "${WORK_DIR}/gateway"
  set +e
  "${WORK_DIR}/gateway/custom_gateway" >/dev/null 2>&1
  readonly GW_USAGE=$?
  "${WORK_DIR}/gateway/custom_gateway" /nonexistent/manifest.toml >/dev/null 2>&1
  readonly GW_MISSING=$?
  set -e
  if [ "${GW_USAGE}" -ne 2 ] || [ "${GW_MISSING}" -ne 78 ]; then
    echo "ERROR: custom_gateway returned usage=${GW_USAGE} missing=${GW_MISSING}, expected 2 and 78." >&2
    exit 1
  fi
  # The adapter process holds one runtime: the static library's, not the C++ SDK's.
  if command -v ldd >/dev/null && ldd "${WORK_DIR}/gateway/custom_gateway" | grep -q hypha_ffi; then
    echo "ERROR: custom_gateway loads libhypha_ffi; a gateway must not load the C++ SDK." >&2
    exit 1
  fi
fi

echo "==> Installed SDK: OK"
