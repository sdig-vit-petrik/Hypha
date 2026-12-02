#!/usr/bin/env bash
# usage: scripts/check-size-and-boundaries.sh
#
# Architectural boundary checks and file-size ratchets.
# - No Rust source under crates/*/src/ may spawn OS threads.
# - Environment-variable reads under crates/*/src/ stay in their designated files.
# - File lengths stay under the cap for their category; existing files above the
#   cap are pinned to a shrink-only ratchet so they cannot grow further.
set -euo pipefail

cd "$(dirname "$0")/.."

failures=0

# 1. No ad-hoc OS threads in shipped library crates (crates/*/src/).
#    Threads belong in apps/ (tools, bridge), never inside core/node/ffi crates.
thread_spawns="$(git grep -lE 'thread::(spawn|Builder)' -- 'crates/*/src/*' || true)"
if [[ -n "$thread_spawns" ]]; then
  echo "FAIL: crates/*/src/ must not spawn OS threads (use WaitSet / apps/):" >&2
  echo "$thread_spawns" >&2
  failures=$((failures + 1))
fi

# 2. Environment-variable reads in crates/*/src/ stay in their single owning modules.
env_allowlist='crates/hypha_core/src/parameters_load.rs
crates/hypha_iceoryx2/src/domain.rs
crates/hypha_node/src/node.rs
crates/hypha_node/src/replay_restart.rs
crates/hypha_runtime/src/clock_barrier.rs'
env_reads="$(git grep -lE 'env::var(_os)?\b' -- 'crates/*/src/*' | grep -vxF -f <(printf '%s\n' "$env_allowlist") || true)"
if [[ -n "$env_reads" ]]; then
  echo "FAIL: env::var read outside the allowed config modules in crates/*/src/:" >&2
  echo "$env_reads" >&2
  failures=$((failures + 1))
fi

# 3. File-size caps.
#    - Production Rust (rust_prod <= 600, ffi_src <= 300): hard cap + shrink-only ratchet
#      for grandfathered files.
#    - Tests (<= 600), docs (<= 600), design notes (<= 300): hard cap on all normal and
#      new files; grandfathered monoliths warn on growth so legitimate test rows or docs
#      are not blocked while encouraging topic splits (<suite>/<topic>.rs, docs/<doc>/<topic>.md).
python3 -I - <<'PY' || failures=$((failures + 1))
import subprocess, sys

CAPS = {
    "ffi_src": 300,
    "rust_prod": 600,
    "tests": 600,
    "docs": 600,
    "design_docs": 300,
}

# Production files above their cap: strict shrink-only ratchet (hard failure on growth).
PROD_RATCHET = {
    "apps/hypha_tools/src/bin/hypha/top/intercept.rs": 1553,
    "apps/hypha_tools/src/bin/hypha/top/ui.rs": 1345,
    "apps/hypha_tools/src/load/coordinator.rs": 1057,
    "apps/hypha_tools/src/bin/hypha/top/intercept_ui.rs": 859,
    "crates/hypha_cycle/src/capture.rs": 709,
    "apps/hypha_ros_bridge/src/automatic_runtime.rs": 843,
    "apps/hypha_tools/src/bin/hypha/top/state.rs": 837,
    "apps/hypha_tools/src/bin/hypha/top/graph_ui.rs": 670,
}

# Grandfathered test and doc monoliths: warn on growth, fail if stale (dropped <= cap).
# Prefer topic splits (<suite>/<topic>.rs, docs/<doc>/<topic>.md) when adding to these.
SOFT_RATCHET = {
    # tests (>600)
    "crates/hypha-cxx/test/test_step_harness.cpp": 1206,
    "crates/hypha-cxx/test/test_cycle_node.cpp": 1359,
    "crates/hypha-cxx/test/test_input_supervision.cpp": 851,
    "crates/hypha_iceoryx2/tests/service_transport.rs": 898,
    "crates/hypha-cxx/test/test_run_node_lifecycle.cpp": 853,
    "crates/hypha-cxx/test/test_topic_overloading.cpp": 762,
    "apps/hypha_tools/tests/play_flow_control.rs": 757,
    "crates/hypha-cxx/test/test_mcap_replay.cpp": 753,
    "crates/hypha_msggen/tests/emit_cpp.rs": 715,
    "crates/hypha_ffi/tests/argument_preamble.rs": 700,
    "crates/hypha_msgdef/tests/resolve.rs": 670,
    "crates/hypha_cycle/tests/trigger_capture.rs": 616,
    "crates/hypha_runtime/src/trigger_schedule/tests.rs": 614,
    "apps/hypha_tools/tests/record_sync.rs": 613,
    # docs (>600)
}

files = subprocess.check_output(["git", "ls-files"], text=True).splitlines()

def category(path):
    if (path.startswith("crates/") or path.startswith("apps/")) and (
        ("/tests/" in path and path.endswith(".rs"))
        or path.endswith("/tests.rs")
        or (path.startswith("crates/hypha-cxx/") and "/test/" in path and path.endswith(".cpp"))
    ):
        return "tests"
    if path.startswith("crates/hypha_ffi/src/") and path.endswith(".rs"):
        return "ffi_src"
    if (path.startswith("crates/") or path.startswith("apps/")) and "/src/" in path and path.endswith(".rs"):
        return "rust_prod"
    if path.startswith("docs/design/") and path.endswith(".md"):
        return "design_docs"
    if path.startswith("docs/") and path.endswith(".md"):
        if path == "docs/traceability.md" or path.startswith("docs/releases/"):
            return None
        return "docs"
    return None

errors = []
warnings = []
seen = set()

for path in files:
    cat = category(path)
    if cat is None:
        continue
    seen.add(path)
    with open(path, "rb") as f:
        lines = f.read().count(b"\n")
    cap = CAPS[cat]
    if path in PROD_RATCHET:
        limit = PROD_RATCHET[path]
        if lines > limit:
            errors.append(f"  {path}: {lines} lines (prod ratchet max {limit}; split or trim instead of growing)")
        elif lines <= cap:
            errors.append(f"  {path}: {lines} lines is now <= {cap}; remove it from PROD_RATCHET in scripts/check-size-and-boundaries.sh")
    elif path in SOFT_RATCHET:
        limit = SOFT_RATCHET[path]
        if lines > limit:
            warnings.append(f"  {path}: {lines} lines (baseline {limit}; consider splitting by topic)")
        elif lines <= cap:
            errors.append(f"  {path}: {lines} lines is now <= {cap}; remove it from SOFT_RATCHET in scripts/check-size-and-boundaries.sh")
    elif lines > cap:
        errors.append(f"  {path}: {lines} lines ({cat} cap is {cap}; split by topic or trim)")

for table_name, table in (("PROD_RATCHET", PROD_RATCHET), ("SOFT_RATCHET", SOFT_RATCHET)):
    for path in sorted(set(table) - seen):
        errors.append(f"  {path}: no longer exists; remove it from {table_name} in scripts/check-size-and-boundaries.sh")

if warnings:
    print("WARN: grandfathered test/doc monoliths grew (prefer topic splits):", file=sys.stderr)
    print("\n".join(warnings), file=sys.stderr)

if errors:
    print("FAIL: file-size / ratchet violations:", file=sys.stderr)
    print("\n".join(errors), file=sys.stderr)
    sys.exit(1)

# 4. Ice-cream-cone test pyramid ratchet: forbid top-layer tests (ffi/cxx/tools)
#    from growing beyond their current share of total test LOC. Lower this ceiling
#    as pure-core tests grow and top-layer integration monoliths shrink.
MAX_TOP_TEST_SHARE_PCT = 51.7
# 5. Sleep-based test synchronization ratchet (excludes tests of sleep/clock APIs).
MAX_TEST_SLEEPS = 154
SLEEP_ALLOWLIST = frozenset({
    "crates/hypha-cxx/companions/test/test_worker_stop.cpp",
    "crates/hypha-cxx/base/test/test_clock.cpp",
    "crates/hypha_ffi/tests/slow_callback_budget.rs",  # the sleep is the overrun under test
    "crates/hypha_sdk/tests/subscriber_missing_sequences.rs",  # a creation race: stagger and pacing are its stimulus
    "crates/hypha-cxx/companions/test/test_handover.cpp",  # the sleep lets a pop wait before the stop
})
# 6. #[allow(...)] ratchet in shipped Rust (use #[expect(lint, reason = "...")] per docs/rust-style.md).
MAX_PROD_ALLOWS = 3
# 7. Boundary-test ratchet (#527): the tests of the C wrappers stay below this many times
#    their source. A behaviour test of the node runtime goes to
#    `crates/hypha_node/tests/runtime/` over the safe functions, not to `hypha_ffi/tests`.
MAX_FFI_TEST_RATIO = 2.3

import re
sleep_re = re.compile(r"\b(sleep|sleep_for|usleep|sleep_ms)\s*\(")
# A C++ test of header-only code that starts no node, touches no bus and calls no C function
# is that code's lowest layer (#336): it says so with UNIT_MARKER and then counts at the pure
# layer. The script holds it to that: a marked file that uses any of UNIT_FORBIDDEN fails.
# Tier-2 robotics companions (opt-in headers, no C ABI): their tests are outside the core's
# pyramid ratio, and they may not reach below the public SDK (checked below).
COMPANION_DIR = "crates/hypha-cxx/companions/"
UNIT_MARKER = "// test-layer: unit"
UNIT_FORBIDDEN = re.compile(
    r"\b(Node|runNode|CycleNode|ApplicationNode|StepHarness|ConfigContext|ConfigFile)\b"
    r"|hypha::config\(|\bhypha_[a-z0-9_]+\("
)


def unit_cpp_test(path, text):
    """True for a marked C++ unit test; a marked file that uses the bus is an error."""
    if not path.endswith(".cpp") or UNIT_MARKER not in text:
        return False
    code = "\n".join(line.split("//", 1)[0] for line in text.splitlines())
    found = UNIT_FORBIDDEN.search(code)
    if found:
        ratchet_errors.append(
            f"  {path}: marked '{UNIT_MARKER}' but uses '{found.group(0)}'; a unit test "
            "starts no node and calls no C function"
        )
        return False
    return True

allow_re = re.compile(r"#!?\[allow\(")
# A backend header adds ownership or conversion (crates/hypha-cxx/AGENTS.md). A function
# whose whole body passes its own parameters, in order, to one C function only renames
# it: a public header calls that C function directly.
BACKEND_DIR = "crates/hypha-cxx/include/hypha/backend/"
RENAME_ONLY = re.compile(
    r"inline\b[^{;]*?\b(\w+)\s*\(([^{;]*?)\)\s*\{\s*(?:return\s+)?(?:::)?(hypha_\w+)\(([^;]*?)\);\s*\}",
    re.S,
)


def parameter_names(text):
    """The names of a C++ parameter list, without types and default values."""
    names = []
    for parameter in text.split(","):
        declaration = parameter.split("=", 1)[0].strip()
        found = re.search(r"(\w+)\s*$", declaration)
        if found:
            names.append(found.group(1))
    return names


ratchet_errors = []
for path in files:
    if path.startswith(BACKEND_DIR) and path.endswith(".h"):
        text = open(path, "r", encoding="utf-8", errors="ignore").read()
        for found in RENAME_ONLY.finditer(text):
            name, parameters, c_function, arguments = found.groups()
            passed = [argument.strip() for argument in arguments.split(",") if argument.strip()]
            if passed == parameter_names(parameters):
                ratchet_errors.append(
                    f"  {path}: {name}() only renames {c_function}(); call the C function "
                    "from the public header"
                )
for path in files:
    if path.startswith(COMPANION_DIR):
        text = open(path, "r", encoding="utf-8", errors="ignore").read()
        found = re.search(r'#include\s*[<"](hypha/backend/[^>"]*|hypha/hypha_ffi\.h|hypha_ffi\.h)', text)
        if found:
            ratchet_errors.append(
                f"  {path}: a companion includes {found.group(1)}; it is built on the public SDK only"
            )
total_test_lines = 0
top_test_lines = 0
test_sleeps = 0
prod_allows = 0
ffi_test_lines = 0
ffi_src_lines = 0

for path in files:
    cat = category(path)
    if cat == "tests":
        raw = open(path, "rb").read()
        n = raw.count(b"\n")
        total_test_lines += n
        text = raw.decode("utf-8", errors="ignore")
        if path.startswith(COMPANION_DIR):
            # Tier 2: a companion's tests are its own lowest layer, outside the core's ratio.
            total_test_lines -= n
        else:
            top_layer = path.startswith(("crates/hypha_ffi/", "crates/hypha-cxx/", "apps/hypha_tools/"))
            if top_layer and not unit_cpp_test(path, text):
                top_test_lines += n
        if path not in SLEEP_ALLOWLIST:
            test_sleeps += len(sleep_re.findall(raw.decode("utf-8", errors="ignore")))
        if path.startswith("crates/hypha_ffi/tests/"):
            ffi_test_lines += n
    elif cat in ("rust_prod", "ffi_src"):
        text = open(path, "r", encoding="utf-8", errors="ignore").read()
        prod_allows += len(allow_re.findall(text))
        if cat == "ffi_src":
            ffi_src_lines += text.count("\n")

if total_test_lines > 0:
    top_share = 100.0 * top_test_lines / total_test_lines
    if top_share > MAX_TOP_TEST_SHARE_PCT:
        ratchet_errors.append(
            f"  test ice-cream cone grew: top-layer tests are {top_share:.1f}% of test LOC "
            f"(max {MAX_TOP_TEST_SHARE_PCT:.1f}%); test logic matrices in pure core crates"
        )
else:
    top_share = 0.0

if test_sleeps > MAX_TEST_SLEEPS:
    ratchet_errors.append(
        f"  sleep calls in tests grew to {test_sleeps} (max {MAX_TEST_SLEEPS}); "
        f"use bounded condition polling instead of raw sleep"
    )
ffi_ratio = ffi_test_lines / ffi_src_lines if ffi_src_lines else 0.0
if ffi_ratio > MAX_FFI_TEST_RATIO:
    ratchet_errors.append(
        f"  hypha_ffi tests grew to {ffi_ratio:.2f} times its source (max {MAX_FFI_TEST_RATIO:.1f}); "
        f"test node behaviour in crates/hypha_node/tests/runtime/ over the safe functions"
    )
if prod_allows > MAX_PROD_ALLOWS:
    ratchet_errors.append(
        f"  #[allow(...)] in prod Rust grew to {prod_allows} (max {MAX_PROD_ALLOWS}); "
        f'use #[expect(lint, reason = "...")] per docs/rust-style.md'
    )

if ratchet_errors:
    print("FAIL: antipattern ratchet violations:", file=sys.stderr)
    print("\n".join(ratchet_errors), file=sys.stderr)
    sys.exit(1)

print(
    f"OK: sizes, boundaries, and antipattern ratchets pass "
    f"({len(PROD_RATCHET)} prod ratcheted, {len(SOFT_RATCHET)} test/doc grandfathered, "
    f"top-test {top_share:.1f}%<={MAX_TOP_TEST_SHARE_PCT:.1f}%, "
    f"test-sleeps {test_sleeps}<={MAX_TEST_SLEEPS}, ffi-tests {ffi_ratio:.2f}x<={MAX_FFI_TEST_RATIO:.1f}x, "
    f"prod-allows {prod_allows}<={MAX_PROD_ALLOWS})."
)
PY

if [[ "$failures" -gt 0 ]]; then
  exit 1
fi
