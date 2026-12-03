#!/usr/bin/env bash
# usage: test.sh [--clean] [rust|cpp]
#
# Builds with build.sh, then runs the Rust suite (clippy, nextest, doctests), the
# C++ suite (ctest, the installed SDK, the examples against it,
# hypha as a subproject), or both by default.
set -euo pipefail

cd "$(dirname "$0")"
# shellcheck source=scripts/result.sh
source scripts/result.sh "test.sh${1:+ $*}"

clean=()
if [[ "${1:-}" == "--clean" ]]; then
  clean=(--clean)
  shift
fi
suite="${1:-all}"

# The compiler of rust-toolchain.toml, in the log next to the result.
rustc --version

result_step build
./build.sh --tests "${clean[@]}"
# Every test process runs in a bus domain of its own under the test root t_, so the
# domains of the runs that ended are all there is to clear: a system running on this
# host, and the tests of another run, keep theirs. The build uses no bus, so the
# hypha it just built clears them.
result_step clean
clean_status=0
target/release/hypha clean --domain t_ || clean_status=$?
case "$clean_status" in
  0 | 2) ;; # 2: it kept the test domain of another run that still lives
  *) exit "$clean_status" ;;
esac

if [[ "$suite" == all || "$suite" == rust ]]; then
  result_step clippy
  cargo clippy --locked --workspace --all-targets -- -D warnings
  # The minimal build of the library (docs/failure-analysis.md §6.7) obeys the same lints.
  cargo clippy --locked -p hypha_ffi --no-default-features -- -D warnings
  result_step nextest
  cargo nextest run --locked --workspace
  result_step doctest
  cargo test --locked --workspace --doc
  # The debug library and its minimal build export exactly the recorded C symbols.
  result_step symbols
  cargo build --locked -p hypha_ffi
  ./scripts/check-exported-symbols.sh
  # The minimal library and libhypha_ext in one process (#531, prototype).
  result_step two-libraries
  ./scripts/test-two-libraries.sh
fi

if [[ "$suite" == all || "$suite" == cpp ]]; then
  # CMake follows CARGO_TARGET_DIR (#181); configures only.
  result_step cargo-target-dir
  ./scripts/test-cargo-target-dir.sh

  # The gtest shards run in parallel, each in a bus domain of its own (test/test_main.cpp).
  result_step ctest
  ctest --test-dir build -j "$(getconf _NPROCESSORS_ONLN)" --output-on-failure \
    --output-junit ctest-junit.xml

  result_step install
  prefix="$(mktemp -d)"
  # Headers an older build left in the generated tree: the prefixed layout before #120
  # and a message that no longer exists. The install must carry neither (#161), which
  # test-installed-sdk.sh checks.
  stale_tree=build/generated/include/hypha_msgs/std_msgs
  stale_header=build/generated/include/std_msgs/RemovedMessage.h
  # shellcheck disable=SC2016 # expanded at exit
  result_on_exit 'rm -rf "$prefix" "$stale_tree" "$stale_header"'
  mkdir -p "$stale_tree"
  echo '#error a stale header was installed' | tee "$stale_tree/Header.h" >"$stale_header"
  cmake --install build --prefix "$prefix"
  rm -rf "$stale_tree" "$stale_header"
  ./scripts/test-installed-sdk.sh "$prefix"
  # Every example builds against the installed SDK.
  result_step examples
  examples/check.sh --prefix "$prefix" --build-dir "$prefix/examples-build"

  # How an application builds hypha: from source, in its own tree.
  result_step subproject
  cmake -S test/package_consumer -B build/subproject-consumer -DCMAKE_BUILD_TYPE=RelWithDebInfo \
    -DHYPHA_SOURCE_DIR="$PWD"
  cmake --build build/subproject-consumer --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-$(getconf _NPROCESSORS_ONLN)}"
  build/subproject-consumer/hypha_package_consumer
fi
