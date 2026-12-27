#!/usr/bin/env bash
# usage: scripts/miri.sh [test name filters or other cargo nextest run arguments...]
#
# A name filter narrows the set below; a further -E widens it (nextest joins -E
# expressions with "or").
#
# Runs the tests of the crates with unsafe or lock-free code under Miri, which interprets
# them and fails on undefined behaviour, a data race or a leak: hypha_wire, hypha_sys and
# hypha_testing_mcap, and the ring, the slot masks and the layout of hypha_shm. Left out are
# the crates where the lints forbid unsafe code, and hypha_ffi, which needs a node: a node
# maps shared files, and Miri does not support that.
#
# HYPHA_NIGHTLY overrides the nightly toolchain docker/rust-nightly names. The build goes to
# target-miri/, so target/ is untouched.
set -euo pipefail

cd "$(dirname "$0")/.."

toolchain="${HYPHA_NIGHTLY:-$(cat docker/rust-nightly)}"
if ! cargo "+$toolchain" miri --version >/dev/null 2>&1; then
  echo "Error: no Miri on toolchain $toolchain: rustup toolchain install $toolchain -c miri -c rust-src," >&2
  echo "or set HYPHA_NIGHTLY to an installed nightly with Miri" >&2
  exit 2
fi

# The crates read the wall clock and some tests write temp files: isolation would refuse
# both.
export MIRIFLAGS="${MIRIFLAGS:--Zmiri-disable-isolation}"
export CARGO_INCREMENTAL=0

# hypha_shm: its other modules map files.
filter="not package(hypha_shm) | (package(hypha_shm) & kind(lib) & test(/^(ring|masks|layout)::/))"

# nextest runs each test in a Miri process of its own, in parallel; libtest under
# Miri would run them one after another.
cargo "+$toolchain" miri nextest run --locked --target-dir target-miri \
  --config-file .config/nextest-miri.toml \
  -p hypha_wire -p hypha_sys -p hypha_testing_mcap -p hypha_shm -E "$filter" "$@"

# The concurrent tests of the lock-free parts run again under many schedules: each seed
# picks other thread switches and other values for the weak loads. HYPHA_MIRI_SEEDS sets
# how many (default 32). scripts/loom.sh checks the same parts exhaustively.
seeds="${HYPHA_MIRI_SEEDS:-32}"
MIRIFLAGS="$MIRIFLAGS -Zmiri-many-seeds=0..$seeds" \
  cargo "+$toolchain" miri nextest run --locked --target-dir target-miri \
  --config-file .config/nextest-miri.toml -p hypha_shm \
  -E 'package(hypha_shm) & kind(lib) & test(/^(ring|masks)::tests::under_concurrency/)' "$@"
