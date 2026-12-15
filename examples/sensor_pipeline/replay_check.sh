#!/usr/bin/env bash
# usage: replay_check.sh [--hypha <hypha>] [--processor <hypha_cloud_processor>]
#                        [--compare <sensor_pipeline_compare>] [--fixture <inputs.mcap>]
#                        [--work <directory>]
#
# Replays the recorded inputs into hypha_cloud_processor twice on simulated time, from
# the build tree of ./build.sh, and records the output of each run. The processor is a
# triggered node whose own thread rings a bell, so each cloud steps in the replay lockstep.
# The worker's reply is not recorded (a bell is not): it comes back as the worker finishes,
# and each centroid carries the stamp of its cloud.
#   run_a, run_b  processor.toml: both outputs must match by header stamp
# The run uses its own bus domain, sp_<pid>, and stops only the processes it started.
# Exit 0 when every check passes, 1 otherwise.
set -euo pipefail

example_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_dir="$(cd "${example_dir}/../.." && pwd)"
hypha_bin="${repo_dir}/target/release/hypha"
processor_bin="${repo_dir}/build/examples/sensor_pipeline/hypha_cloud_processor"
compare_bin="${repo_dir}/build/examples/sensor_pipeline/sensor_pipeline_compare"
fixture="${example_dir}/fixture/sensor_inputs.mcap"
work_dir=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --hypha) hypha_bin="$2"; shift 2 ;;
        --processor) processor_bin="$2"; shift 2 ;;
        --compare) compare_bin="$2"; shift 2 ;;
        --fixture) fixture="$2"; shift 2 ;;
        --work) work_dir="$2"; shift 2 ;;
        -h|--help) sed -n '2,13p' "$0"; exit 0 ;;
        *) echo "replay_check: unknown argument '$1'" >&2; exit 2 ;;
    esac
done

for program in "${hypha_bin}" "${processor_bin}" "${compare_bin}"; do
    if [ ! -x "${program}" ]; then
        echo "replay_check: ${program} is not an executable; build with ./build.sh --tests" >&2
        exit 2
    fi
done
if [ ! -f "${fixture}" ]; then
    echo "replay_check: no fixture ${fixture}" >&2
    exit 2
fi
if [ -z "${work_dir}" ]; then
    work_dir="$(mktemp -d)"
fi
mkdir -p "${work_dir}"

config_dir="${example_dir}/config"
input_topics=(/imu /lidar/points)
output_topic="/cloud_processor/centroid"
# The worker's arithmetic is the same on every run, so the outputs are equal; the
# tolerance only absorbs a reordering of floating-point sums.
tolerance_m="1e-9"
# The longest wait for a ready line, in seconds of host time. A bound, not a pace.
start_limit_s=30
# A domain of its own under the test root, which `hypha clean --domain t_` clears.
domain="t_$$_sp"
export HYPHA_DOMAIN="${domain}"
# The replay lockstep, the default, for the player, the recorder and the node.
unset HYPHA_OPEN_LOOP

started_pids=()

# Stops, with SIGTERM, every process this script started that still runs, and waits for it.
stop_started() {
    local pid
    for pid in "${started_pids[@]+"${started_pids[@]}"}"; do
        if kill -0 "${pid}" 2>/dev/null; then
            kill -TERM "${pid}" 2>/dev/null || true
            wait "${pid}" 2>/dev/null || true
        fi
    done
    started_pids=()
}

# Removes the shared-memory directory of this run's domain (/dev/shm/hypha-<domain>,
# /tmp/hypha-<domain> on macOS), unless a process still holds a file of it.
remove_domain_files() {
    local files=()
    local file
    while IFS= read -r file; do
        files+=("${file}")
    done < <(find /dev/shm /tmp -maxdepth 1 -type d -name "hypha-${domain}" 2>/dev/null || true)
    if [ "${#files[@]}" -eq 0 ]; then
        return 0
    fi
    if command -v lsof >/dev/null 2>&1; then
        local holders
        holders="$(lsof -t +D "${files[@]}" 2>/dev/null || true)"
        if [ -n "${holders}" ]; then
            echo "replay_check: domain ${domain} is still in use by: ${holders}; left in place" >&2
            return 1
        fi
    fi
    rm -rf "${files[@]}"
}

on_exit() {
    local status=$?
    stop_started
    remove_domain_files || status=1
    exit "${status}"
}
trap on_exit EXIT

# Waits until file $2 holds a line that starts with $3, while process $1 runs.
wait_for_line() {
    local pid="$1"
    local file="$2"
    local prefix="$3"
    local deadline=$((SECONDS + start_limit_s))
    while ! grep -q "^${prefix}" "${file}" 2>/dev/null; do
        if ! kill -0 "${pid}" 2>/dev/null; then
            echo "replay_check: the process that writes ${file} ended before '${prefix}'" >&2
            cat "${file}" >&2 || true
            return 1
        fi
        if [ "${SECONDS}" -ge "${deadline}" ]; then
            echo "replay_check: no '${prefix}' in ${file} after ${start_limit_s} s" >&2
            return 1
        fi
        sleep 0.05
    done
}

# The value of key $3 on the line of $1 that starts with "final" and names $2.
final_value() {
    local file="$1"
    local subject="$2"
    local key="$3"
    grep "^final .* ${subject} " "${file}" | tr ' ' '\n' | sed -n "s/^${key}=//p"
}

# Replays the fixture into the processor with config $2; the output goes to $1.mcap.
replay_once() {
    local run="$1"
    local config="$2"
    local node_out="${work_dir}/${run}.processor.out"
    local node_err="${work_dir}/${run}.processor.err"
    local record_out="${work_dir}/${run}.record.out"
    local recording="${work_dir}/${run}.mcap"
    rm -f "${recording}"

    # 1. The node first: its subscribers are ready before the player sends.
    HYPHA_USE_SIM_TIME=1 "${processor_bin}" "${config}" >"${node_out}" 2>"${node_err}" &
    local node_pid=$!
    started_pids+=("${node_pid}")
    wait_for_line "${node_pid}" "${node_out}" "cloud_processor: ready"

    # 2. The recorder, a participant of the replay: the player waits for it each chunk.
    "${hypha_bin}" record --sync --topics "${output_topic}" --compression none \
        -o "${recording}" >"${record_out}" 2>&1 &
    local record_pid=$!
    started_pids+=("${record_pid}")
    wait_for_line "${record_pid}" "${record_out}" "Following"

    # 3. The player, in the foreground: /clock, the inputs only, at the recorded pace, and
    #    no faster than the recorder answers.
    echo "replay_check: ${run}: hypha play --clock --rate 1 --nodes hypha_record"
    "${hypha_bin}" play --input "${fixture}" --clock --rate 1 --settle 0.5 \
        --nodes hypha_record --topics "${input_topics[@]}" \
        </dev/null >"${work_dir}/${run}.play.out" 2>&1
    grep "effective rate" "${work_dir}/${run}.play.out" || true

    # 4. Stop the node, then the recorder, which then finishes its file.
    kill -TERM "${node_pid}"
    local node_status=0
    wait "${node_pid}" || node_status=$?
    kill -TERM "${record_pid}"
    local record_status=0
    wait "${record_pid}" || record_status=$?
    started_pids=()
    grep "^final" "${node_out}"
    if [ "${node_status}" -ne 0 ] || [ "${record_status}" -ne 0 ]; then
        echo "replay_check: ${run}: node exit ${node_status}, recorder exit ${record_status}" >&2
        return 1
    fi
}

clouds="$("${compare_bin}" clouds "${fixture}" /lidar/points)"
echo "replay_check: fixture ${fixture}: ${clouds} clouds; domain ${domain}; work ${work_dir}"

failures=0

# A normal run accounts for every cloud it received: processed or dropped at the hand-over,
# and every processed cloud published or still pending in the result queue when the node
# stopped. The worker is not paced by the replay, so a loaded host may make the hand-over
# drop; that is counted.
check_clean_run() {
    local run="$1"
    local out="${work_dir}/${run}.processor.out"
    local received processed dropped published pending result_dropped bad
    received="$(final_value "${out}" cloud received)"
    processed="$(final_value "${out}" node processed)"
    dropped="$(final_value "${out}" node handover_dropped)"
    published="$(final_value "${out}" node published)"
    pending="$(final_value "${out}" node pending)"
    result_dropped="$(final_value "${out}" node result_dropped)"
    bad="$(final_value "${out}" node bad_cloud)"
    if [ "${received:-x}" != "$((processed + dropped))" ] ||
        [ "${processed}" != "$((published + pending + result_dropped))" ] ||
        [ "${result_dropped}" != 0 ] || [ "${bad}" != 0 ] || [ "${received}" -eq 0 ]; then
        echo "replay_check: ${run}: received ${received}, processed ${processed}, dropped" \
            "${dropped}, published ${published}, pending ${pending}, result_dropped" \
            "${result_dropped}, bad ${bad}" >&2
        failures=$((failures + 1))
    fi
}

# A run that lost no cloud: every cloud of the fixture published.
complete_run() {
    local out="${work_dir}/$1.processor.out"
    [ "$(final_value "${out}" cloud received)" = "${clouds}" ] &&
        [ "$(final_value "${out}" node published)" = "${clouds}" ]
}

replay_once run_a "${config_dir}/processor.toml"
check_clean_run run_a
replay_once run_b "${config_dir}/processor.toml"
check_clean_run run_b

# Two runs on one fixture: identical when neither lost a cloud; otherwise every centroid
# that both runs published is the same.
if complete_run run_a && complete_run run_b; then
    comparison=compare
else
    comparison=common
fi
if ! "${compare_bin}" "${comparison}" "${work_dir}/run_a.mcap" "${work_dir}/run_b.mcap" \
    "${output_topic}" "${tolerance_m}"; then
    failures=$((failures + 1))
fi

if [ "${failures}" -ne 0 ]; then
    echo "replay_check: FAILED (${failures} check(s)); logs in ${work_dir}" >&2
    exit 1
fi
echo "replay_check: passed"
