#!/usr/bin/env bash
# usage: scripts/check-vehicle.sh
#
# The vehicle build of libhypha_ffi (`--no-default-features`): the library without
# simulated time and the replay (docs/design/replay-crate.md, #579). It checks that
#   1. hypha_replay is not in the build's crate graph, so nothing in it can reach the replay;
#   2. the library exports every C function the default build exports, so one header
#      serves both builds;
#   3. a C program linked to it gets NotAvailable from each replay function, from the step
#      harness (the `testing` feature) and from a node created with HYPHA_USE_SIM_TIME=1,
#      and the reason from hypha_last_error.
# The build has its own target directory, so the default library stays as it is.
set -euo pipefail
cd "$(dirname "$0")/.."

readonly TARGET_DIR="target/vehicle"
readonly CARGO_ARGS=(--locked -p hypha_ffi --no-default-features --lib)

graph="$(cargo tree --locked -p hypha_ffi --no-default-features -e normal --prefix none)"
if grep -q '^hypha_replay ' <<<"$graph"; then
  echo "FAIL: the vehicle build of hypha_ffi depends on hypha_replay" >&2
  exit 1
fi

cargo build --quiet "${CARGO_ARGS[@]}" --target-dir "$TARGET_DIR"
# The library names itself by its ABI revision, as the CMake build links it.
revision="$(tr -d '[:space:]' < abi.revision)"
case "$(uname -s)" in
  Darwin)
    library="$TARGET_DIR/debug/libhypha_ffi.dylib"; exported="nm -gU"
    ln -sf libhypha_ffi.dylib "$TARGET_DIR/debug/libhypha_ffi.$revision.dylib" ;;
  *)
    library="$TARGET_DIR/debug/libhypha_ffi.so"; exported="nm -D --defined-only"
    ln -sf libhypha_ffi.so "$TARGET_DIR/debug/libhypha_ffi.so.$revision" ;;
esac

# The C functions of the default build, as crates/hypha_ffi/exported-symbols.txt lists them.
missing="$(comm -23 \
  <(awk '$2 ~ /^hypha_/ { print $2 }' \
      crates/hypha_ffi/exported-symbols.txt | sort -u) \
  <($exported "$library" | awk '{ sub(/^_/, "", $NF); print $NF }' | grep '^hypha_' | sort -u))"
if [[ -n "$missing" ]]; then
  echo "FAIL: the vehicle library does not export:" >&2
  echo "$missing" >&2
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cat > "$work/probe.c" <<'EOF'
#define _POSIX_C_SOURCE 200809L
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
  const char *sim = "simulated time";
  expect_refused("hypha_clock_enable_sim_time", (HyphaStatus)hypha_clock_enable_sim_time(0), sim);
  expect_refused("hypha_clock_set_sim_time", (HyphaStatus)hypha_clock_set_sim_time(1), sim);
  expect_refused("hypha_clock_advance_sim_time", (HyphaStatus)hypha_clock_advance_sim_time(1), sim);
  struct HyphaStepCycle *harness = (struct HyphaStepCycle *)&failures;
  expect_refused("hypha_step_cycle_create", hypha_step_cycle_create(NULL, 0, &harness), "testing");
  if (harness != NULL) {
    fprintf(stderr, "FAIL: a refused hypha_step_cycle_create left *out set\n");
    failures++;
  }
  if (hypha_clock_is_sim_time() != 0) {
    fprintf(stderr, "FAIL: the vehicle library is on simulated time\n");
    failures++;
  }
  setenv("HYPHA_USE_SIM_TIME", "1", 1);
  struct HyphaNode *node = NULL;
  const char name[] = "vehicle_probe";
  expect_refused("hypha_node_create with HYPHA_USE_SIM_TIME=1",
                 hypha_node_create(name, sizeof name - 1, NULL, 0, NULL, &node), sim);
  return failures == 0 ? 0 : 1;
}
EOF
cc -std=c11 -Wall -Werror -I crates/hypha_ffi/include "$work/probe.c" \
  -L "$TARGET_DIR/debug" -lhypha_ffi -Wl,-rpath,"$PWD/$TARGET_DIR/debug" -o "$work/probe"
"$work/probe"
echo "OK: the vehicle build has no replay, exports the C ABI, and refuses simulated time and the step harness."
