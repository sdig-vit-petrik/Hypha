#!/usr/bin/env bash
# usage: scripts/test-two-libraries.sh
#
# The minimal libhypha_ffi (--no-default-features, built in target/minimal) beside the
# other libraries of #531. Two checks:
#
# 1. Two libraries in one process (prototype of the two-library layout). One C program
#    (crates/hypha_ext/test/two_libraries.c) links the minimal library and libhypha_ext:
#
#      with the sink   the line of the minimal library and the line of the application
#                      are written by the engine of libhypha_ext, with its time stamp;
#      without it      the minimal library writes its error line to standard error itself.
#
# 2. Two tiers on one bus. crates/hypha_ext/test/mixed_tiers.c is built against the full
#    library and against the minimal one. A publisher of each build sends a message to
#    a subscriber of the other, which must receive it unchanged.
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

# --- Two tiers on one bus ---------------------------------------------------------------
cargo build -q --locked -p hypha_ffi
mkdir "$work/full" "$work/minimal"
ln -s "$PWD/${target_dir}/debug/libhypha_ffi.so" "$work/full/libhypha_ffi.so.${revision}"
ln -s "$PWD/${target_dir}/minimal/debug/libhypha_ffi.so" "$work/minimal/libhypha_ffi.so.${revision}"
for tier in full minimal; do
  library_dir="${target_dir}/debug"
  [[ "$tier" == minimal ]] && library_dir="${target_dir}/minimal/debug"
  "${CC:-cc}" -std=c11 -Wall -Wextra -Werror -I crates/hypha_ffi/include \
    crates/hypha_ext/test/mixed_tiers.c -L "$library_dir" -lhypha_ffi -o "$work/$tier/mixed_tiers"
done

# exchange <publisher tier> <subscriber tier>: the publisher repeats its message until its
# standard input ends, so the subscriber may join at any time.
exchange() {
  local publisher="$1" subscriber="$2"
  local domain="t_mixed_${publisher}_$$"
  mkfifo "$work/hold" "$work/said"
  LD_LIBRARY_PATH="$work/$publisher" HYPHA_DOMAIN="$domain" \
    "$work/$publisher/mixed_tiers" publish mixed_publisher < "$work/hold" > "$work/said" 2> "$work/publisher.log" &
  local publisher_pid=$!
  exec 3> "$work/hold"
  local said=""
  read -r said < "$work/said" || true
  local subscriber_status=0
  if [[ "$said" == ready ]]; then
    LD_LIBRARY_PATH="$work/$subscriber" HYPHA_DOMAIN="$domain" \
      "$work/$subscriber/mixed_tiers" subscribe mixed_subscriber || subscriber_status=$?
  fi
  exec 3>&-
  local publisher_status=0
  wait "$publisher_pid" || publisher_status=$?
  rm -f "$work/hold" "$work/said"
  if [[ "$said" != ready || "$publisher_status" -ne 0 || "$subscriber_status" -ne 0 ]]; then
    echo "ERROR: a ${publisher} publisher and a ${subscriber} subscriber did not exchange the" \
      "message (publisher said '${said}', exit ${publisher_status}; subscriber exit ${subscriber_status})." >&2
    cat "$work/publisher.log" >&2
    exit 1
  fi
}
exchange minimal full
exchange full minimal
echo "OK: a node on the minimal library and a node on the full library exchange a message, both ways."
