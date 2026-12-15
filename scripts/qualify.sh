#!/usr/bin/env bash
# usage: scripts/qualify.sh [fuzz-seconds-per-target]
#
# Runs the qualification of this tree and writes target/qualification/report.md: the
# result of every requirement of docs/requirements-specification.md from the tests
# docs/traceability.toml names for it. The runs, each with its log beside the report:
# check.sh, the build, the Rust tests, the C++ tests, the vehicle build
# (scripts/check-vehicle.sh), clang-tidy over the C++ SDK
# (scripts/clang-tidy.sh), the coverage gate, Miri, the loom models, the Kani proofs, the
# fuzz targets (default 60 s each), AddressSanitizer with UndefinedBehaviorSanitizer,
# ThreadSanitizer, and, after the C++ tests, the measurements of hypha load: the rated
# load (scripts/rated-load.sh) and the overload with its latency variant
# (scripts/overload.sh), each report beside the others. A failed run does not stop the
# next one; the report states it. A measurement verifies no requirement yet: its limits
# failing changes no exit status, the run failing does.
#
# Exit status: 0 every requirement is verified, 3 every one is verified but those with no
# test yet and a recorded gap (CI accepts 0 and 3), 1 a test or a
# run failed or did not run, or an open requirement has no gap, 2 the build failed or a
# test run left no result file.
set -uo pipefail

cd "$(dirname "$0")/.." || exit 2

fuzz_seconds="${1:-60}"
out=target/qualification
rm -rf "$out"
mkdir -p "$out"

# Runs "$@" with its output in $out/$name.log; prints and returns its exit status.
run_step() {
  local name="$1"
  shift
  local status=0
  "$@" >"$out/$name.log" 2>&1 || status=$?
  echo "$name: exit $status"
  return "$status"
}

outcome_of() {
  if [[ "$1" -eq 0 ]]; then
    echo pass
  else
    echo fail
  fi
}

# The outcome of a hypha load measurement from its exit status and its report: 1 is a
# limit that failed; any other failure, or no report, is a run that failed.
measurement_of() {
  if [[ ! -f "$2" ]]; then
    echo fail
  elif [[ "$1" -eq 0 ]]; then
    echo pass
  elif [[ "$1" -eq 1 ]]; then
    echo limits-fail
  else
    echo fail
  fi
}

run_step check ./check.sh
check_status=$?

if ! run_step build ./build.sh --tests; then
  echo "Error: the build failed, see $out/build.log" >&2
  exit 2
fi

# Their failures reach the report through the result files, test by test.
run_step rust cargo nextest run --locked --workspace
if ! cp target/nextest/default/junit.xml "$out/nextest-junit.xml"; then
  echo "Error: the Rust tests left no result file, see $out/rust.log" >&2
  exit 2
fi
# A result file of an earlier run would count as a result of this one.
rm -rf build/gtest-xml
run_step cxx ctest --test-dir build -j "$(getconf _NPROCESSORS_ONLN)" --output-on-failure
# The release hypha of the build above, before a later step builds again.
run_step rated_load scripts/rated-load.sh "$out/rated-load.json"
rated_load_status=$?
run_step overload scripts/overload.sh overload "$out/overload.json"
overload_status=$?
run_step overload_latency scripts/overload.sh isolation-latency "$out/isolation-latency.json"
overload_latency_status=$?

# The vehicle build is the verified item (docs/verification-plan.md §1); it has its own target directory.
run_step vehicle scripts/check-vehicle.sh
vehicle_status=$?

# A coverage file of an earlier run would count as the coverage of this one.
rm -f coverage/cobertura.xml coverage/cobertura-branch.xml
run_step clang_tidy scripts/clang-tidy.sh
clang_tidy_status=$?
run_step coverage scripts/coverage.sh
coverage_status=$?
coverage_file=()
if [[ -f coverage/cobertura.xml ]]; then
  coverage_file=(--coverage coverage/cobertura.xml)
fi
if [[ -f coverage/cobertura-branch.xml ]]; then
  coverage_file+=(--branch-coverage coverage/cobertura-branch.xml)
fi
run_step miri scripts/miri.sh
miri_status=$?
run_step loom scripts/loom.sh
loom_status=$?
run_step kani scripts/kani.sh
kani_status=$?
run_step fuzz scripts/fuzz.sh "$fuzz_seconds"
fuzz_status=$?
run_step asan scripts/sanitize.sh address
asan_status=$?
run_step tsan scripts/sanitize.sh thread
tsan_status=$?

python3 -I scripts/traceability.py report --output "$out/report.md" \
  --nextest-junit "$out/nextest-junit.xml" --gtest-xml build/gtest-xml \
  --run "check=$(outcome_of "$check_status")" \
  --run "vehicle=$(outcome_of "$vehicle_status")" \
  --run "clang_tidy=$(outcome_of "$clang_tidy_status")" \
  --run "coverage=$(outcome_of "$coverage_status")" \
  --run "miri=$(outcome_of "$miri_status")" \
  --run "loom=$(outcome_of "$loom_status")" \
  --run "kani=$(outcome_of "$kani_status")" \
  --run "fuzz=$(outcome_of "$fuzz_status")" \
  --run "asan=$(outcome_of "$asan_status")" \
  --run "tsan=$(outcome_of "$tsan_status")" \
  --run "rated_load=$(measurement_of "$rated_load_status" "$out/rated-load.json")" \
  --run "overload=$(measurement_of "$overload_status" "$out/overload.json")" \
  --run "overload_latency=$(measurement_of "$overload_latency_status" "$out/isolation-latency.json")" \
  ${coverage_file[@]+"${coverage_file[@]}"}
