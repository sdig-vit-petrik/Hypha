#!/usr/bin/env bash
# Checks that libhypha_ffi.so exports exactly the recorded symbols: the sorted
# `nm -D --defined-only` output without addresses. Two builds are recorded:
#
#   crates/hypha_ffi/exported-symbols.txt          the library that ships (default features)
#   crates/hypha_ffi/exported-symbols-minimal.txt  the build with --no-default-features
#
# The minimal build compiles out what a safety function does not need
# (docs/failure-analysis.md, section 6.7). It is built in target/minimal, so it never
# replaces the library of target/debug that the C++ tests load.
#
# Only a change that alters the ABI on purpose rewrites the records, with --update.

set -e
set -u
set -o pipefail

cd "$(dirname "$0")/.."

# The record is the ELF export table of the Linux library; a Mach-O build has none to
# compare. Linux runs the check (CI, scripts/in-image.sh).
if [[ "$(uname -s)" != Linux ]]; then
  echo "SKIP: the records hold the Linux ELF exports; run this check on Linux."
  exit 0
fi

if ! command -v nm >/dev/null 2>&1; then
  echo "ERROR: 'nm' (binutils) is required." >&2
  exit 1
fi

update=0
if [[ "${1:-}" == "--update" ]]; then
  update=1
fi

target_dir="${CARGO_TARGET_DIR:-target}"

exported_symbols() {
  nm -D --defined-only "$1" | awk '{ print $2, $3 }' | LC_ALL=C sort
}

# check_build <record> <library> <cargo build arguments...>
check_build() {
  local symbol_file="$1" library="$2"
  shift 2
  cargo build -q -p hypha_ffi --locked "$@"
  if [[ "$update" -eq 1 ]]; then
    exported_symbols "$library" > "$symbol_file"
    echo "Wrote ${symbol_file}."
    return
  fi
  local current_file
  current_file="$(mktemp)"
  exported_symbols "$library" > "$current_file"
  if ! diff -u "$symbol_file" "$current_file"; then
    rm -f "$current_file"
    echo "ERROR: ${library} exports another symbol set than ${symbol_file}." >&2
    exit 1
  fi
  rm -f "$current_file"
  echo "OK: ${library} exports the $(wc -l < "$symbol_file") recorded symbols."
}

check_build crates/hypha_ffi/exported-symbols.txt "${target_dir}/debug/libhypha_ffi.so"
check_build crates/hypha_ffi/exported-symbols-minimal.txt \
  "${target_dir}/minimal/debug/libhypha_ffi.so" \
  --no-default-features --target-dir "${target_dir}/minimal"
