#!/usr/bin/env bash
# usage: scripts/check-vehicle.sh
#
# The vehicle build of libhypha_ffi (`--no-default-features`): the library without
# simulated time, the replay, the step harness or graph discovery (docs/architecture.md
# §2.2, #579, #663). It checks that
#   1. hypha_replay is not in the build's crate graph, so nothing in it can reach the replay,
#      and hypha_node is built without its `testing` feature, so the step harness is not in
#      the library;
#   2. the library exports exactly the C functions of the vehicle symbol set in
#      crates/hypha_ffi/vehicle-symbols.txt — no replay, step-harness or graph stubs — and no
#      other symbol but the shims of the cxx bridge (`cxxbridge1$`), which hold none of the
#      four simulated-time setters (the bridge is generated without them, #939);
#   3. under -DHYPHA_VEHICLE the C header hides replay, step-harness and graph declarations;
#   4. a C program linked to it gets NotAvailable when a node starts with
#      HYPHA_USE_SIM_TIME=1, with the reason in hypha_last_error;
#   5. the CMake build with -DHYPHA_VEHICLE=ON builds and installs the C++ SDK: the installed
#      library and the SDK archive hold no gated function, the install holds no testing
#      header, and test/package_consumer (on host time) and examples/scan_cycle build against
#      it (#906).
# The build has its own target directory, so the default library stays as it is.
set -euo pipefail
cd "$(dirname "$0")/.."

readonly TARGET_DIR="target/vehicle"
readonly CARGO_ARGS=(--locked -p hypha_ffi --no-default-features --lib)
readonly VEHICLE_SYMBOLS="crates/hypha_ffi/vehicle-symbols.txt"

graph="$(cargo tree --locked -p hypha_ffi --no-default-features -e normal --prefix none)"
if grep -q '^hypha_replay ' <<<"$graph"; then
  echo "FAIL: the vehicle build of hypha_ffi depends on hypha_replay" >&2
  exit 1
fi

if cargo tree --locked -p hypha_ffi --no-default-features -e normal --prefix none -f '{p} [{f}]' \
    | grep -Eq '^hypha_(node|cycle) .*\[testing\]'; then
  echo "FAIL: the vehicle build of hypha_ffi builds the testing feature of hypha_node or hypha_cycle" >&2
  exit 1
fi

cargo build --quiet "${CARGO_ARGS[@]}" --target-dir "$TARGET_DIR"
# The library names itself by its ABI revision, as the CMake build links it.
revision="$(tr -d '[:space:]' < abi.revision)"
case "$(uname -s)" in
  Darwin)
    library="$TARGET_DIR/debug/libhypha_ffi.dylib"
    ln -sf libhypha_ffi.dylib "$TARGET_DIR/debug/libhypha_ffi.$revision.dylib" ;;
  *)
    library="$TARGET_DIR/debug/libhypha_ffi.so"
    ln -sf libhypha_ffi.so "$TARGET_DIR/debug/libhypha_ffi.so.$revision" ;;
esac

# The simulated-time setters of the bridge, which only the default build declares.
readonly SIM_TIME_SETTERS='clock_(enable|disable|set|advance)_sim_time'
# True when `nm` lists a setter in file $1 (not `grep -q`: it would end the pipe early).
names_a_setter() {
  [[ -n "$(nm "$1" 2>/dev/null | grep -E "$SIM_TIME_SETTERS" || true)" ]]
}
if [[ -n "$(grep -E "$SIM_TIME_SETTERS" "$TARGET_DIR/debug/hypha_bridge/none/include/hypha/bridge.rs.h" || true)" ]]; then
  echo "FAIL: the generated header of the vehicle bridge declares a simulated-time setter" >&2
  exit 1
fi
if names_a_setter "$library"; then
  echo "FAIL: the vehicle library holds a simulated-time setter of the bridge" >&2
  exit 1
fi

if [[ "$(uname -s)" == Linux ]]; then
  actual_symbols="$(mktemp)"
  trap 'rm -f "$actual_symbols"' EXIT
  nm -D --defined-only "$library" | awk '{ print $2, $3 }' | LC_ALL=C sort > "$actual_symbols"
  if ! diff -u "$VEHICLE_SYMBOLS" <(awk '$2 ~ /^hypha_/' "$actual_symbols"); then
    echo "FAIL: the vehicle library does not match ${VEHICLE_SYMBOLS}" >&2
    exit 1
  fi
  foreign="$(awk '$2 !~ /^hypha_/ && $2 !~ /cxxbridge1[$]/' "$actual_symbols")"
  if [[ -n "$foreign" ]]; then
    echo "FAIL: the vehicle library exports a symbol that is neither a hypha_ function nor a bridge shim:" >&2
    echo "$foreign" >&2
    exit 1
  fi
fi

if nm "$library" | grep -q '10hypha_node5cycle10step_cycle'; then
  echo "FAIL: the vehicle library holds the step cycle of hypha_node" >&2
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work" "${actual_symbols:-}"' EXIT

# Under -DHYPHA_VEHICLE, replay, step-harness and graph functions must not even declare.
for forbidden in hypha_step_cycle_create hypha_graph_snapshot; do
  cat > "$work/forbid_${forbidden}.c" <<EOF
#define HYPHA_VEHICLE 1
#include "hypha/hypha_ffi.h"
void *probe(void) { return (void *)&${forbidden}; }
EOF
  if cc -std=c11 -Wall -Werror -I crates/hypha_ffi/include -c "$work/forbid_${forbidden}.c" \
      -o "$work/forbid_${forbidden}.o" 2>/dev/null; then
    echo "FAIL: ${forbidden} was still declared under -DHYPHA_VEHICLE" >&2
    exit 1
  fi
done

cat > "$work/probe.c" <<'EOF'
#define _POSIX_C_SOURCE 200809L
#define HYPHA_VEHICLE 1
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "hypha/hypha_ffi.h"

static int failures = 0;

static void expect_refused(const char *what, HyphaStatus status, const char *because) {
  char reason[256] = {0};
  size_t length = 0;
  hypha_last_error(reason, sizeof reason - 1, &length);
  if (status != HYPHA_STATUS_NOT_AVAILABLE || strstr(reason, because) == NULL) {
    fprintf(stderr, "FAIL: %s gave status %d and reason '%s'\n", what, (int)status, reason);
    failures++;
  }
}

int main(void) {
  if (hypha_abi_revision() != HYPHA_ABI_REVISION) {
    fprintf(stderr, "FAIL: ABI revision mismatch\n");
    failures++;
  }
  setenv("HYPHA_USE_SIM_TIME", "1", 1);
  struct HyphaNode *node = NULL;
  const char name[] = "vehicle_probe";
  expect_refused("hypha_node_create with HYPHA_USE_SIM_TIME=1",
                 hypha_node_create(name, sizeof name - 1, NULL, 0, NULL, &node),
                 "simulated time");
  return failures == 0 ? 0 : 1;
}
EOF
cc -std=c11 -Wall -Werror -I crates/hypha_ffi/include "$work/probe.c" \
  -L "$TARGET_DIR/debug" -lhypha_ffi -Wl,-rpath,"$PWD/$TARGET_DIR/debug" -o "$work/probe"
"$work/probe"

# The C functions of the default build that the vehicle build leaves out.
gated="$(comm -23 \
  <(awk '$2 ~ /^hypha_/ { print $2 }' crates/hypha_ffi/exported-symbols.txt | LC_ALL=C sort -u) \
  <(awk '{ print $2 }' "$VEHICLE_SYMBOLS" | LC_ALL=C sort -u))"
if [[ -z "$gated" ]]; then
  echo "FAIL: ${VEHICLE_SYMBOLS} leaves out no function of exported-symbols.txt" >&2
  exit 1
fi
# Fail when file $2 names a gated function: $1 says what the file is.
refuse_gated() {
  local found
  found="$(nm "$2" 2>/dev/null | awk '{ sub(/^_/, "", $NF); print $NF }' | LC_ALL=C sort -u \
    | comm -12 - <(printf '%s\n' "$gated"))"
  if [[ -n "$found" ]]; then
    echo "FAIL: $1 names functions the vehicle build leaves out:" >&2
    echo "$found" >&2
    exit 1
  fi
}

# The CMake build of the C++ SDK, on the library built above (the same cargo target directory).
export CARGO_TARGET_DIR="$PWD/$TARGET_DIR"
readonly SDK_BUILD="build/vehicle"
prefix="$work/prefix"
if ! { cmake -S . -B "$SDK_BUILD" -DCMAKE_BUILD_TYPE=Debug -DHYPHA_VEHICLE=ON \
          -DCMAKE_INSTALL_PREFIX="$prefix" \
        && cmake --build "$SDK_BUILD" --parallel \
        && cmake --install "$SDK_BUILD"; } > "$work/cmake.log" 2>&1; then
  tail -n 40 "$work/cmake.log" >&2
  echo "FAIL: the HYPHA_VEHICLE build of the C++ SDK" >&2
  exit 1
fi

installed_library="$(find "$prefix" -name 'libhypha_ffi*' -type f -print -quit)"
archive="$(find "$prefix" -name 'libhypha_cxx.a' -type f -print -quit)"
if [[ -z "$installed_library" || -z "$archive" ]]; then
  echo "FAIL: the vehicle install holds no libhypha_ffi or no libhypha_cxx.a" >&2
  exit 1
fi
refuse_gated "the installed vehicle library" "$installed_library"
refuse_gated "the C++ SDK of the vehicle build" "$archive"
for file in "$installed_library" "$archive"; do
  if names_a_setter "$file"; then
    echo "FAIL: $file names a simulated-time setter of the bridge" >&2
    exit 1
  fi
done
if [[ -e "$prefix/include/hypha/testing.h" || -e "$prefix/include/hypha/testing" ]]; then
  echo "FAIL: the vehicle install holds a testing header" >&2
  exit 1
fi

# An application and an example build against the install; the example adds no test there.
for consumer in test/package_consumer examples/scan_cycle; do
  name="$(basename "$consumer")"
  if ! { cmake -S "$consumer" -B "$work/$name" -DCMAKE_PREFIX_PATH="$prefix" \
          && cmake --build "$work/$name" --parallel; } > "$work/$name.log" 2>&1; then
    tail -n 40 "$work/$name.log" >&2
    echo "FAIL: $consumer against the vehicle install" >&2
    exit 1
  fi
done
"$work/package_consumer/hypha_package_consumer"
refuse_gated "hypha_scan_cycle of the vehicle build" "$work/scan_cycle/hypha_scan_cycle"
if names_a_setter "$work/scan_cycle/hypha_scan_cycle"; then
  echo "FAIL: hypha_scan_cycle of the vehicle build names a simulated-time setter of the bridge" >&2
  exit 1
fi

echo "OK: the vehicle build exports $(wc -l < "$VEHICLE_SYMBOLS" | tr -d ' ') kernel functions with no replay, step-harness or graph exports, and its C++ SDK builds and installs."
