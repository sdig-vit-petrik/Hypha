#!/usr/bin/env bash
# usage: scripts/loom.sh [cargo test arguments, e.g. a test name filter...]
#
# Runs the loom model checks of hypha_shm (crates/hypha_shm/tests/loom.rs): the ring
# and the slot masks under every interleaving within the preemption bound the test
# sets. `--cfg loom` rebuilds every crate, so the build goes to target-loom/ and
# target/ is untouched. Release mode: a debug model run is many times slower.
set -euo pipefail

cd "$(dirname "$0")/.."

export RUSTFLAGS="${RUSTFLAGS:-} --cfg loom"
cargo test --locked --release --target-dir target-loom -p hypha_shm --test loom "$@"
