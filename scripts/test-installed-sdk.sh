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
# The companion headers of sensor_msgs sit beside the generated messages.
for header in point_cloud2_iterator point_field_conversion image_encodings distortion_models; do
  if [ ! -f "${PREFIX}/include/sensor_msgs/${header}.h" ]; then
    echo "ERROR: installed sensor_msgs/${header}.h is missing." >&2
    exit 1
  fi
done
if [ ! -f "${PREFIX}/include/sensor_msgs/impl/point_cloud2_iterator.h" ]; then
  echo "ERROR: installed sensor_msgs/impl/point_cloud2_iterator.h is missing." >&2
  exit 1
fi
if [ -e "${PREFIX}/include/sensor_msgs/vendor.toml" ] || [ -e "${PREFIX}/include/vendor.toml" ]; then
  echo "ERROR: a vendor manifest was installed." >&2
  exit 1
fi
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
readonly CLEAN_FILE="/tmp/iceoryx2/iox2-${CLEAN_DOMAIN}-x.event"
mkdir -p /tmp/iceoryx2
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
#include <hypha/metrics.h>
#include <hypha_log/hypha_log.h>

HYPHA_LOG_MODULE_INIT("log_consumer")

int main()
{
    HYPHA_LOG_INFO("consumer started: value={}", 1);
    const std::optional<uint64_t> lines = hypha::metric("log.lines_written");
    const bool written = lines.has_value() && *lines == 1;
    return written ? 0 : 1;
}
EOF_LOG_CONSUMER
cmake -S "${LOG_CONSUMER_DIR}" -B "${WORK_DIR}/log-consumer" \
  -DCMAKE_PREFIX_PATH="${PREFIX}"
cmake --build "${WORK_DIR}/log-consumer"
"${WORK_DIR}/log-consumer/hypha_log_consumer"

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

// The probe calls a service of its own and stops its run on the answer, so it needs no
// other process; any other outcome (none comes later than the 1 s timeout) fails it.
class Probe final : public hypha::CycleNode
{
  public:
    void setup(hypha::Node& node) override
    {
        this->setRate(hypha::Hz(100.0));
        this->server = node.advertiseService<std_srvs::SetBool>(
            hypha::Service{"~/set_enabled"}, [](hypha::Request<std_srvs::SetBool>& request) {
                static_cast<void>(request.reply({.success = request->data, .message = "on"}));
            });
        this->client = node.serviceClient<std_srvs::SetBool>(hypha::Service{"~/set_enabled"});
        const hypha::CallStatus status = this->client.call(
            {.data = true}, [this](const hypha::CallResult<std_srvs::SetBool>& result) {
                if (result.ok() && result.response().success) {
                    hypha::requestStop();
                } else {
                    this->failRun("set_enabled: " + hypha::describe(result));
                }
            });
        if (status != hypha::CallStatus::Sent) {
            this->failRun(std::string("set_enabled: ") + hypha::toString(status));
        }
    }

    void step(const hypha::CycleTime&) override
    {
    }

  private:
    hypha::ServiceServer                       server;
    hypha::ServiceClient<std_srvs::SetBool> client;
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

echo "==> Installed SDK: OK"
