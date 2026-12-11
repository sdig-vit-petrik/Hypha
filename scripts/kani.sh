#!/usr/bin/env bash
# usage: scripts/kani.sh [cargo kani arguments, e.g. --harness <name>]
#
# Runs the Kani proofs of hypha_wire and hypha_time (src/proofs.rs of each, built only
# under `cfg(kani)`): the stored frame header and the reader's bounds, and the span
# conversion and the paths of the period kernel that divide nothing, for every input up
# to the sizes each proof sets. A proof fails on a panic, an arithmetic overflow, an
# out-of-bounds access or a failed assertion (NFR-08). Kani builds with its own nightly
# into target/kani/.
set -euo pipefail

cd "$(dirname "$0")/.."

for crate in hypha_wire hypha_time; do
  cargo kani -p "$crate" --output-format terse "$@"
done
