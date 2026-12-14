#!/usr/bin/env bash
# The Rust tests of crates/ and the C++ tests, which load an instrumented libhypha_ffi,
# under coverage; a Cobertura report in coverage/; then the gates:
# - Pure core crates enforce >= 80% line coverage (NFR-10); pair with scripts/mutants.sh.
# - Every line of the item (the crates of the vehicle build of libhypha_ffi) that no test
#   runs carries a `// COVERAGE: <reason>` mark (scripts/traceability.py uncovered).
# - Outer transport/runtime/FFI glue is reported without a percentage gate, to avoid
#   coverage-padding filler tests; verified by boundary tests, Miri, and sanitizers.
# - Apps have no coverage gate.
set -euo pipefail

cd "$(dirname "$0")/.."

# Test binaries of an earlier build stay in the target and would add the lines of files
# that no longer exist to the report: start from the workspace's own artifacts removed.
cargo llvm-cov clean --workspace
cargo llvm-cov nextest --locked --workspace \
  --exclude hypha_tools --exclude hypha_ros_bridge \
  --no-report
(
  # The C++ build's cargo call writes into the instrumented target of the run above, in
  # its debug profile, where the report looks for it. GCC warns of the lengths
  # test_ros_serialization_bounds.cpp refuses on purpose (see scripts/sanitize.sh).
  export CARGO_TARGET_DIR="$PWD/target/llvm-cov-target"
  eval "$(cargo llvm-cov show-env --export-prefix)"
  cmake -S . -B target/coverage-cxx -DCMAKE_BUILD_TYPE=Debug -DHYPHA_BUILD_TESTS=ON \
    -DCMAKE_CXX_FLAGS="-Wno-error=stringop-overread -Wno-error=array-bounds"
  cmake --build target/coverage-cxx --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-$(getconf _NPROCESSORS_ONLN)}"
  ctest --test-dir target/coverage-cxx -j "$(getconf _NPROCESSORS_ONLN)" --output-on-failure
)
mkdir -p coverage
cargo llvm-cov report --cobertura --output-path coverage/cobertura.xml

# Branch coverage of the Rust tests needs the nightly of docker/rust-nightly; it is
# reported, not gated. Its own target keeps the stable build above. A failing test
# already failed the run above, so this run reports what it measured regardless.
nightly="${HYPHA_NIGHTLY:-$(cat docker/rust-nightly)}"
branch_run() { CARGO_TARGET_DIR="$PWD/target/llvm-cov-branch" cargo "+$nightly" llvm-cov "$@"; }
branch_run nextest --locked --branch --workspace \
  --exclude hypha_tools --exclude hypha_ros_bridge --no-report --ignore-run-fail
branch_run report --branch --cobertura --output-path coverage/cobertura-branch.xml

CORE_CRATES=(
  hypha_wire
  hypha_msgdef
  hypha_time
  hypha_msggen
  hypha_core
  hypha_cycle
  hypha_log
)

# The transport backend of this host: hypha_shm on Linux and macOS.
BACKEND_CRATES=(hypha_shm hypha_sys)
GLUE_CRATES=(
  "${BACKEND_CRATES[@]}"
  hypha_node
  hypha_sdk
  hypha_ffi
)

for package in "${CORE_CRATES[@]}"; do
  cargo llvm-cov report --package "$package" --fail-under-lines 80
done

echo "--- report-only (outer rings: transport / node / SDK / FFI) ---"
for package in "${GLUE_CRATES[@]}"; do
  cargo llvm-cov report --package "$package"
done

echo "--- the lines of the item no test runs ---"
python3 -I scripts/traceability.py uncovered coverage/cobertura.xml
