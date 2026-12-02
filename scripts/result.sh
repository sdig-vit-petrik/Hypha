# shellcheck shell=bash
# Sourced by build.sh, test.sh and check.sh. When the script exits it prints one line
# on stdout, the last of its log, for a reader that keeps only the end of the output:
#
#   RESULT test.sh rust: PASS · build clippy nextest doctest symbols deps · 4m12s
#   RESULT check.sh: FAIL in shellcheck (exit 1) · 0m09s
#
# usage: source scripts/result.sh <name>
#        result_step <step>         marks the start of the next step
#        result_on_exit '<command>' runs at exit, before the line (in order)
# A script that sources it sets no EXIT trap of its own: it calls result_on_exit.

result_name="$1"
result_started=$SECONDS
result_current=""
result_done=()
result_cleanups=()

result_step() {
  if [[ -n "$result_current" ]]; then
    result_done+=("$result_current")
  fi
  result_current="$1"
}

result_on_exit() {
  result_cleanups+=("$1")
}

result_report() {
  local status=$? elapsed=$((SECONDS - result_started)) cleanup took
  for cleanup in ${result_cleanups[@]+"${result_cleanups[@]}"}; do
    eval "$cleanup" || true
  done
  took="$((elapsed / 60))m$(printf %02d $((elapsed % 60)))s"
  if [[ $status -eq 0 ]]; then
    if [[ -n "$result_current" ]]; then
      result_done+=("$result_current")
    fi
    echo "RESULT $result_name: PASS · ${result_done[*]-} · $took"
  else
    echo "RESULT $result_name: FAIL in ${result_current:-setup} (exit $status) · $took"
  fi
  exit "$status"
}

trap result_report EXIT
