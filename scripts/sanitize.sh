#!/usr/bin/env bash
# usage: scripts/sanitize.sh [address|thread]
#
# Runs the tests under a sanitizer: address (AddressSanitizer with LeakSanitizer, and
# UndefinedBehaviorSanitizer in the C++ code; the default) into build-asan/ and
# target-asan/, thread (ThreadSanitizer) into build-tsan/ and target-tsan/. Any report
# fails the run.
#
# On Linux the Rust code is instrumented with its standard library. The C++ tests run
# against that libhypha_ffi, then the Rust tests of crates/ and of the gateway, the
# packages of scripts/coverage.sh. This takes the nightly toolchain docker/rust-nightly
# names, with rust-src; HYPHA_NIGHTLY overrides it. On macOS only the C++ code is
# instrumented, and of the Rust tests only the gateway's adapter tests run. Those run the
# sanitized example and probe adapter: a report ends such a process with another exit
# code than the test expects.
#
# What the runs do not see: docs/verification-plan.md §2, dynamic analysis.
set -euo pipefail

cd "$(dirname "$0")/.."

# GCC reports -Warray-bounds on code the sanitizer instrumented (a refused length in
# test_ros_serialization_bounds.cpp, libstdc++ internals); the build without a
# sanitizer keeps the warning as an error.
relaxed="-Wno-error=array-bounds"

sanitizer="${1:-address}"
case "$sanitizer" in
  address)
    dir=build-asan
    target_dir=target-asan
    flags="-fsanitize=address,undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer"
    ;;
  thread)
    dir=build-tsan
    target_dir=target-tsan
    flags="-fsanitize=thread -fno-omit-frame-pointer"
    ;;
  *)
    echo "usage: $0 [address|thread]" >&2
    exit 2
    ;;
esac

export ASAN_OPTIONS="halt_on_error=1:abort_on_error=0"
export UBSAN_OPTIONS="print_stacktrace=1:halt_on_error=1"
export TSAN_OPTIONS="halt_on_error=1"

# Runs a command whose cargo builds get the sanitizer; on macOS it runs the command as it is.
instrumented() { "$@"; }
rust_target=""
rust_tests=(-p hypha_gateway -E 'binary(adapter)')
signals=""
if [[ "$(uname)" == Linux ]]; then
  toolchain="${HYPHA_NIGHTLY:-$(cat docker/rust-nightly)}"
  if ! sysroot="$(rustc "+$toolchain" --print sysroot 2>/dev/null)" ||
      [[ ! -d "$sysroot/lib/rustlib/src/rust/library" ]]; then
    echo "Error: no toolchain $toolchain with rust-src. Install it:" >&2
    echo "  rustup toolchain install $toolchain -c rust-src" >&2
    echo "or set HYPHA_NIGHTLY to an installed nightly that has it." >&2
    exit 2
  fi
  rust_target="$(rustc "+$toolchain" --version --verbose | sed -n 's/^host: //p')"
  # Cargo gives RUSTFLAGS only to the code it builds for --target. A build script, a
  # procedural macro and the message generator run on the build machine and stay plain;
  # crates/hypha_msggen/CMakeLists.txt drops these variables for the generator.
  rust_flags="-Zsanitizer=$sanitizer"
  # On aarch64 a sanitizer calls the atomic helpers of compiler_builtins while it starts.
  # Those are instrumented here and read its shadow memory, which does not exist yet: every
  # process would end with SIGSEGV. Without the helpers the atomics are inline.
  if [[ "$rust_target" == aarch64-* ]]; then
    rust_flags+=" -Ctarget-feature=-outline-atomics"
  fi
  instrumented() {
    env RUSTUP_TOOLCHAIN="$toolchain" RUSTFLAGS="$rust_flags" \
      CARGO_UNSTABLE_BUILD_STD=std CARGO_TARGET_DIR="$PWD/$target_dir" CARGO_INCREMENTAL=0 "$@"
  }

  # The tools and the ROS bridge hold no unsafe code. Under ThreadSanitizer the launch
  # tests of the tools time out, and the bridge fails on a race reported inside tokio's
  # I/O driver, which hands a pointer to another thread through epoll.
  rust_tests=(--target "$rust_target" --workspace --exclude hypha_tools --exclude hypha_ros_bridge)
  # Some tests end a child with SIGSEGV or SIGBUS and check that signal, and a node calls
  # the SIGBUS handler installed before its own: the sanitizer installs none for the two.
  # ThreadSanitizer also blocks every signal while a handler runs, so the raise of the
  # node's handler cannot end the child of the bus-error tests. Those do not run under it.
  signals=":handle_segv=0:handle_sigbus=0"
  if [[ "$sanitizer" == thread ]]; then
    rust_tests+=(-E 'not binary(bus_error_line)')
  fi
else
  # The library is not instrumented here, so ThreadSanitizer reports races on memory its
  # locks guard; the suppressions ignore the calls made from inside it.
  TSAN_OPTIONS="$TSAN_OPTIONS:print_suppressions=1:suppressions=$PWD/scripts/tsan-suppressions.txt"
  # macOS has no LeakSanitizer.
  if [[ "$(uname)" == Darwin ]]; then
    ASAN_OPTIONS="${ASAN_OPTIONS}:detect_leaks=0"
  fi
fi

instrumented cmake -S . -B "$dir" -DCMAKE_BUILD_TYPE=RelWithDebInfo -DHYPHA_BUILD_TESTS=ON \
  ${rust_target:+-DHYPHA_RUST_TARGET="$rust_target"} \
  -DCMAKE_CXX_FLAGS="$flags $relaxed" -DCMAKE_EXE_LINKER_FLAGS="$flags" -DCMAKE_SHARED_LINKER_FLAGS="$flags"
instrumented cmake --build "$dir" --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-$(getconf _NPROCESSORS_ONLN)}"

# The gtest shards run in parallel, each in a bus domain of its own; CTEST_PARALLEL_LEVEL
# bounds them, as each sanitized process takes several times its memory. Two tests build
# a target, which runs cargo again: without the same variables it would build a plain
# library over the instrumented one.
instrumented ctest --test-dir "$dir" -j "${CTEST_PARALLEL_LEVEL:-$(getconf _NPROCESSORS_ONLN)}" \
  --output-on-failure
instrumented env HYPHA_GATEWAY_BUILD_DIR="$PWD/$dir" ASAN_OPTIONS="$ASAN_OPTIONS$signals" \
  TSAN_OPTIONS="$TSAN_OPTIONS$signals" cargo nextest run --locked "${rust_tests[@]}"
