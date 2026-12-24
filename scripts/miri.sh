#!/usr/bin/env bash
# usage: scripts/miri.sh [test name filters or other cargo nextest run arguments...]
#
# A name filter narrows the set below; a further -E widens it (nextest joins -E
# expressions with "or").
#
# Runs the Rust tests that need no transport under Miri, which interprets them and
# fails on undefined behaviour, a data race or a leak. Miri cannot run a node: it
# maps shared files, which Miri does not support, and many tests spawn a second process.
#
# HYPHA_NIGHTLY overrides the nightly toolchain docker/rust-nightly names.
# HYPHA_MIRI_PACKAGES narrows the crates (see below). The build
# goes to target-miri/, so target/ is untouched.
set -euo pipefail

cd "$(dirname "$0")/.."

toolchain="${HYPHA_NIGHTLY:-$(cat docker/rust-nightly)}"
if ! cargo "+$toolchain" miri --version >/dev/null 2>&1; then
  echo "Error: no Miri on toolchain $toolchain: rustup toolchain install $toolchain -c miri -c rust-src," >&2
  echo "or set HYPHA_NIGHTLY to an installed nightly with Miri" >&2
  exit 2
fi

# The crates read the wall clock and the config tests write temp files: isolation
# would refuse both.
export MIRIFLAGS="${MIRIFLAGS:--Zmiri-disable-isolation}"
export CARGO_INCREMENTAL=0

packages=(hypha_time hypha_wire hypha_msgdef hypha_cycle hypha_core hypha_log
          hypha_msgs hypha_node hypha_sdk hypha_shm hypha_sys hypha_testing_mcap)
# HYPHA_MIRI_PACKAGES, a space-separated list, runs a subset: the weekly job of
# .github/workflows/memory-models.yml runs hypha_wire, hypha_shm and hypha_sys.
if [[ -n "${HYPHA_MIRI_PACKAGES:-}" ]]; then
  read -r -a packages <<<"$HYPHA_MIRI_PACKAGES"
fi
args=()
for package in "${packages[@]}"; do
  args+=(-p "$package")
done
sdk_tests='kind(lib) | binary(endpoint_options) | binary(topic_pattern_matching)'
sdk_tests+=' | (binary(clock) & test(=the_clock_reads_the_host_clock_until_simulated_time_is_enabled))'
# hypha_shm: the lock-free ring, the slot masks and the layout; its other modules map
# files, which Miri cannot.
filter="(not package(hypha_node) & not package(hypha_sdk) & not package(hypha_shm))"
filter+=" | (package(hypha_shm) & kind(lib) & test(/^(ring|masks|layout)::/))"
filter+=" | (package(hypha_node) & kind(lib)) | (package(hypha_sdk) & ($sdk_tests))"

# nextest runs each test in a Miri process of its own, in parallel; libtest under
# Miri would run them one after another.
cargo "+$toolchain" miri nextest run --locked --target-dir target-miri \
  --config-file .config/nextest-miri.toml "${args[@]}" -E "$filter" "$@"

# The concurrent tests of the lock-free parts run again under many schedules: each seed
# picks other thread switches and other values for the weak loads. HYPHA_MIRI_SEEDS sets
# how many (default 32). scripts/loom.sh checks the same parts exhaustively.
seeds="${HYPHA_MIRI_SEEDS:-32}"
MIRIFLAGS="$MIRIFLAGS -Zmiri-many-seeds=0..$seeds" \
  cargo "+$toolchain" miri nextest run --locked --target-dir target-miri \
  --config-file .config/nextest-miri.toml -p hypha_shm \
  -E 'package(hypha_shm) & kind(lib) & test(/^(ring|masks)::tests::under_concurrency/)' "$@"
