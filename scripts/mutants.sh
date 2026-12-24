#!/usr/bin/env bash
# usage:
#   scripts/mutants.sh [crate...]        # mutate named pure core crates (default: all 5)
#   scripts/mutants.sh --diff [base]     # mutate only lines changed vs base (default: develop)
#   scripts/mutants.sh --shm             # mutate the lock-free files of hypha_shm (Linux)
#
# Runs cargo-mutants over Hypha's transport-free pure core crates to expose
# tautological or weak tests. --shm runs the hypha_shm tests under nextest, which gives
# each test a bus domain of its own; on macOS run it in the image:
# scripts/in-image.sh scripts/mutants.sh --shm. The builder image has cargo-mutants;
# elsewhere: cargo install --locked cargo-mutants@27.1.0.
set -euo pipefail

cd "$(dirname "$0")/.."

if ! command -v cargo-mutants >/dev/null 2>&1; then
  echo "cargo-mutants not found; install with: cargo install cargo-mutants" >&2
  exit 1
fi

CORE_CRATES=(
  hypha_wire
  hypha_time
  hypha_msgdef
  hypha_core
  hypha_cycle
)

if [[ "${1:-}" == "--diff" ]]; then
  base="${2:-develop}"
  diff_file="$(mktemp /tmp/hypha-mutants-diff.XXXXXX)"
  trap 'rm -f "$diff_file"' EXIT
  git diff "${base}...HEAD" -- 'crates/*/src/*.rs' 'crates/*/src/**/*.rs' > "$diff_file"
  if [[ ! -s "$diff_file" ]]; then
    echo "No Rust production changes under crates/*/src/ compared to ${base}."
    exit 0
  fi
  exec cargo mutants --in-diff "$diff_file" --no-shuffle
fi

if [[ "${1:-}" == "--shm" ]]; then
  files=()
  for file in ring masks wake subscriber layout; do
    files+=(-f "crates/hypha_shm/src/$file.rs")
  done
  # waitset_timed_wake asserts wall-clock lateness and fails under load (#617).
  exec cargo mutants -p hypha_shm "${files[@]}" --test-tool nextest --timeout 40 --no-shuffle \
    -- -E 'not binary(waitset_timed_wake)'
fi

crates=("$@")
if [[ ${#crates[@]} -eq 0 ]]; then
  crates=("${CORE_CRATES[@]}")
fi

pkg_args=()
for c in "${crates[@]}"; do
  pkg_args+=(-p "$c")
done

# Only Kani builds the proofs, so no test can find a mistake in them.
exec cargo mutants "${pkg_args[@]}" --exclude '**/proofs.rs' --no-shuffle
