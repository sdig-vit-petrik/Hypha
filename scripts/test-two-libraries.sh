#!/usr/bin/env bash
# usage: scripts/test-two-libraries.sh
#
# Prototype of the two-library layout (#531). Builds the minimal libhypha_ffi
# (--no-default-features, in target/minimal) and libhypha_ext, links one C program
# (crates/hypha_ext/test/two_libraries.c) against both and checks where the log lines go:
#
#   with the sink   the line of the minimal library and the line of the application are
#                   written by the engine of libhypha_ext, with its time stamp;
#   without it      the minimal library writes its error line to standard error itself.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "$(uname -s)" != Linux ]]; then
  echo "SKIP: the two-library test links ELF shared libraries; run it on Linux."
  exit 0
fi

target_dir="${CARGO_TARGET_DIR:-target}"
cargo build -q --locked -p hypha_ffi --no-default-features --target-dir "${target_dir}/minimal"
cargo build -q --locked -p hypha_ext

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
revision="$(tr -d '[:space:]' < abi.revision)"
ln -s "$PWD/${target_dir}/minimal/debug/libhypha_ffi.so" "$work/libhypha_ffi.so.${revision}"
ln -s "$PWD/${target_dir}/debug/libhypha_ext.so" "$work/libhypha_ext.so"

"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -I crates/hypha_ffi/include \
  crates/hypha_ext/test/two_libraries.c \
  -L "${target_dir}/minimal/debug" -lhypha_ffi -L "${target_dir}/debug" -lhypha_ext \
  -o "$work/two_libraries"

# The second library holds no reference into the first: it is loaded beside it, not on it.
if nm -D --undefined-only "${target_dir}/debug/libhypha_ext.so" | grep -q ' hypha_'; then
  echo "ERROR: libhypha_ext.so needs a symbol of libhypha_ffi." >&2
  exit 1
fi

run() {
  LD_LIBRARY_PATH="$work" HYPHA_DOMAIN=t_two_libraries "$work/two_libraries" "$@" 2>&1
}
stamp='^\[[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z\]'

with_sink="$(run sink)"
grep -Eq "${stamp} \[ERROR\] \[hypha\] hypha: 'Bad Name' is not a node name" <<<"$with_sink" || {
  echo "ERROR: the engine did not write the line of the minimal library:" >&2
  echo "$with_sink" >&2
  exit 1
}
grep -Eq "${stamp} \[WARN\] \[two_libraries\] a line of the application\$" <<<"$with_sink" || {
  echo "ERROR: the engine did not write the line of the application:" >&2
  echo "$with_sink" >&2
  exit 1
}
[[ "$(wc -l <<<"$with_sink")" -eq 2 ]] || {
  echo "ERROR: expected two lines with the sink:" >&2
  echo "$with_sink" >&2
  exit 1
}

without_sink="$(run)"
[[ "$without_sink" == "[ERROR] [hypha] hypha: 'Bad Name' is not a node name"* \
  && "$(wc -l <<<"$without_sink")" -eq 1 ]] || {
  echo "ERROR: without a sink the minimal library must write its one error line itself:" >&2
  echo "$without_sink" >&2
  exit 1
}
echo "OK: the minimal libhypha_ffi and libhypha_ext share one process; the log lines follow the sink."
