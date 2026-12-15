#!/usr/bin/env bash
# usage: scripts/clang-tidy.sh [build-dir]
#
# Runs clang-tidy with crates/hypha-cxx/.clang-tidy over every translation unit of the
# C++ SDK in the build's compile database (src/, base/ and test/; the tests reach the
# headers). Fails on a finding in shipped code (include/, src/, base/include/) and on a
# translation unit that does not compile. A test's own findings are not counted. The
# translation units that must not compile (EXCLUDE_FROM_ALL in the SDK's CMakeLists.txt)
# are skipped. Needs a build configured by build.sh, which writes compile_commands.json,
# and built, for the generated message headers. CLANG_TIDY names the binary.
set -euo pipefail
cd "$(dirname "$0")/.."
build="${1:-build}"
tidy="${CLANG_TIDY:-clang-tidy}"
database="$build/compile_commands.json"
if [[ ! -f "$database" ]]; then
  echo "Error: no $database; run ./build.sh --tests first" >&2
  exit 2
fi
if ! command -v "$tidy" >/dev/null 2>&1; then
  echo "Error: no $tidy; set CLANG_TIDY to a clang-tidy binary" >&2
  exit 2
fi
"$tidy" --version | head -n 2

units="$(
  python3 -I - "$database" crates/hypha-cxx/CMakeLists.txt <<'PY'
import json, re, sys
from pathlib import Path
refused = set(re.findall(r"EXCLUDE_FROM_ALL (test/\S+\.cpp)", Path(sys.argv[2]).read_text()))
root = Path.cwd().resolve()
units = set()
for entry in json.loads(Path(sys.argv[1]).read_text()):
    path = Path(entry["directory"], entry["file"]).resolve()
    try:
        relative = path.relative_to(root / "crates/hypha-cxx").as_posix()
    except ValueError:
        continue
    if relative.split("/")[0] in ("src", "base", "test") and relative not in refused:
        units.add(str(path))
print("\n".join(sorted(units)))
PY
)"
count="$(printf '%s\n' "$units" | wc -l | tr -d ' ')"
output="$(mktemp)"
trap 'rm -f "$output"' EXIT
# A unit's exit status says nothing the findings below do not.
shipped="crates/hypha-cxx/(include|src|base/include)/|$build/generated/include/"
printf '%s\n' "$units" | xargs -P "$(getconf _NPROCESSORS_ONLN)" -n 1 \
  "$tidy" -p "$build" --quiet --header-filter="$shipped" 2>/dev/null >"$output" || true

findings="$(grep -E "^/.*: (warning|error): .*\[[a-z0-9.,-]+\]$" "$output" \
  | grep -E "$shipped|clang-diagnostic-error" | sort -u || true)"
if [[ -n "$findings" ]]; then
  printf '%s\n' "$findings"
  total="$(printf '%s\n' "$findings" | wc -l | tr -d ' ')"
  echo "FAIL: clang-tidy: $total findings in the C++ SDK ($count units)" >&2
  exit 1
fi
echo "OK: clang-tidy found nothing in the shipped C++ SDK ($count units)"
