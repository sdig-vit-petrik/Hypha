#!/usr/bin/env bash
# Checks that libhypha_ffi.so exports exactly the C functions recorded in
# crates/hypha_ffi/exported-symbols.txt: the `hypha_*` lines of the sorted
# `nm -D --defined-only` output without addresses. The shims of the cxx bridge
# (#939) are not listed: their names carry the cxx version (`cxxbridge1$`). Any
# other symbol is an error. Only a change that alters the ABI on purpose
# rewrites the record, with --update.

set -e
set -u
set -o pipefail

cd "$(dirname "$0")/.."

readonly SYMBOL_FILE="crates/hypha_ffi/exported-symbols.txt"
readonly LIBRARY="target/debug/libhypha_ffi.so"

# The record is the ELF export table of the Linux library; a Mach-O build has none to
# compare. Linux runs the check (CI, scripts/in-image.sh).
if [[ "$(uname -s)" != Linux ]]; then
  echo "SKIP: ${SYMBOL_FILE} records the Linux ELF exports; run this check on Linux."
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

cargo build -q -p hypha_ffi --locked

all_symbols() {
  nm -D --defined-only "$LIBRARY" | awk '{ print $2, $3 }' | LC_ALL=C sort
}

# The C functions: what the record lists.
exported_symbols() {
  all_symbols | awk '$2 ~ /^hypha_/'
}

foreign="$(all_symbols | awk '$2 !~ /^hypha_/ && $2 !~ /cxxbridge1[$]/')"
if [[ -n "$foreign" ]]; then
  echo "ERROR: ${LIBRARY} exports a symbol that is neither a hypha_ function nor a bridge shim:" >&2
  echo "$foreign" >&2
  exit 1
fi

if [[ "$update" -eq 1 ]]; then
  exported_symbols > "$SYMBOL_FILE"
  echo "Wrote ${SYMBOL_FILE}."
  exit 0
fi

current_file="$(mktemp)"
trap 'rm -f "$current_file"' EXIT
exported_symbols > "$current_file"
if ! diff -u "$SYMBOL_FILE" "$current_file"; then
  echo "ERROR: ${LIBRARY} exports another symbol set than ${SYMBOL_FILE}." >&2
  exit 1
fi
echo "OK: ${LIBRARY} exports the $(wc -l < "$SYMBOL_FILE") recorded C functions and only bridge shims besides."
