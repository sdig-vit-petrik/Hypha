#!/usr/bin/env bash
# usage: scripts/check-size-and-boundaries.sh
#
# Architectural boundary checks and file-size ratchets.
# - No Rust source under crates/*/src/ may spawn OS threads.
# - Environment-variable reads under crates/*/src/ stay in their designated files.
# - hypha_node and hypha_replay read host clocks only through the timeline seam.
# - Each crate's lint table is its tier's (docs/rust-style.md, Lint tiers).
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

# 1b. Host clocks are read through `HyphaNode::host_clock()` (or a copy an endpoint took of it) alone,
#     so one injected clock drives every time read of the node (#647). Only the seam's implementation reads them.
#     The native WaitSet's clock reads and its subscriber creation stamp (hypha_shm) go through the session's
#     `Pace` and steady source; the one allowed read of the run loop's wait is `Pace` in hypha_core's `dispatch.rs`.
clock_reads="$(git grep -nE '(Instant|SystemTime)::now\(|(^|[^[:alnum:]_])(steady_now|wall_now|try_wall_now)\(|\.elapsed\(\)' \
  -- crates/hypha_node/src crates/hypha_replay/src crates/hypha_shm/src/waitset.rs \
  crates/hypha_shm/src/subscriber.rs crates/hypha_shm/src/subscriber/follow.rs \
  ':!*/tests.rs' ':!*/tests/*' ':!crates/hypha_node/src/timeline.rs' || true)"
if [[ -n "$clock_reads" ]]; then
  echo "FAIL: host clock read outside hypha_node::timeline, or in the WaitSet or subscriber stamp of hypha_shm (use HyphaNode::host_clock(), Pace, or the session's steady source):" >&2
  echo "$clock_reads" >&2
  failures=$((failures + 1))
fi

# 1c. Lint tiers (#692). Tier A is `[workspace.lints]`; tier B turns off TIER_B_OFF. A
#     crate takes `[lints] workspace = true` (tier A only) or a table equal to its tier's,
#     except for the entries of EXCEPTIONS, and any crate may deny a lint its tier does
#     not set.
python3 -I - <<'PY' || failures=$((failures + 1))
import subprocess, sys, tomllib

TIER_B = {"apps/hypha_tools", "apps/hypha_ros_bridge", "crates/hypha_testkit",
          "crates/hypha_testing_mcap"}
TIER_B_OFF = {("rust", "missing_docs"), ("clippy", "indexing_slicing"),
              ("clippy", "arithmetic_side_effects")}
# crate -> lint -> the levels it may have in place of its tier's; None leaves it out.
UNSAFE = {("rust", "unsafe_code"): (None, "deny")}
EXCEPTIONS = {
    "crates/hypha_ffi": UNSAFE,  # the C boundary
    "crates/hypha_sys": UNSAFE,  # the operating-system calls
    "crates/hypha_testkit": UNSAFE,  # src/env.rs: set_var and remove_var
    "crates/hypha_testing_mcap": UNSAFE,  # src/ffi.rs, its C boundary
    "apps/hypha_gateway": UNSAFE,  # src/plugin.rs and src/plugin/: the plugin's C boundary
    # The CRC-32C SIMD kernels: one block chains many intrinsics.
    "crates/hypha_wire": {**UNSAFE, ("clippy", "multiple_unsafe_ops_per_block"): (None,)},
}

workspace = tomllib.load(open("Cargo.toml", "rb"))["workspace"]
tier_a = {(group, name): level for group, table in workspace["lints"].items()
          for name, level in table.items()}
tier_b = {key: ("allow" if key in TIER_B_OFF else level) for key, level in tier_a.items()}
manifests = subprocess.check_output(["git", "ls-files", "*/Cargo.toml"], text=True).split()
errors = []
for manifest in manifests:
    crate = manifest.rsplit("/", 1)[0]
    if crate not in workspace["members"]:
        continue
    lints = tomllib.load(open(manifest, "rb")).get("lints")
    tier = tier_b if crate in TIER_B else tier_a
    name = "B" if crate in TIER_B else "A"
    if lints is None or lints.get("workspace") is True:
        if name == "B":
            errors.append(f"  {manifest}: tier B needs its own [lints] table")
        continue
    own = {(group, lint): level for group, table in lints.items() for lint, level in table.items()}
    for key in sorted(set(tier) | set(own)):
        want, have = tier.get(key), own.get(key)
        if want == have:
            continue
        if have in EXCEPTIONS.get(crate, {}).get(key, ()):
            continue
        if want is None and have == "deny":
            continue
        errors.append(f"  {manifest}: {key[0]}.{key[1]} is {have!r}, tier {name} sets {want!r}")
if errors:
    print("FAIL: lint tables differ from their tier (docs/rust-style.md):", file=sys.stderr)
    print("\n".join(errors), file=sys.stderr)
    sys.exit(1)
PY

# 2. Environment-variable reads in crates/*/src/ stay in their single owning modules.
env_allowlist='crates/hypha_core/src/parameters.rs
crates/hypha_core/src/parameters_load.rs
crates/hypha_shm/src/domain.rs
crates/hypha_replay/src/rules/clock_barrier.rs'
env_reads="$(git grep -lE 'env::var(_os)?\(' -- 'crates/*/src/*' | grep -vxF -f <(printf '%s\n' "$env_allowlist") || true)"
if [[ -n "$env_reads" ]]; then
  echo "FAIL: env::var read outside the allowed config modules in crates/*/src/:" >&2
  echo "$env_reads" >&2
  failures=$((failures + 1))
fi

# 3. File-size caps.
#    - Production Rust (rust_prod <= 800, ffi_src <= 500): hard cap + shrink-only ratchet
#      for grandfathered files.
#    - The bridge declarations (ffi_bridge <= 1000): `cxx` takes one bridge module, and
#      `cxx-build` reads its file as text, so `bridge.rs` cannot be split (owner, #939).
#    - Tests (<= 600), docs (<= 600), design notes (<= 300): hard cap on all normal and
#      new files; grandfathered monoliths warn on growth so legitimate test rows or docs
#      are not blocked while encouraging topic splits (<suite>/<topic>.rs, docs/<doc>/<topic>.md).
python3 -I - <<'PY' || failures=$((failures + 1))
import subprocess, sys

CAPS = {
    "ffi_src": 500,
    "ffi_bridge": 1000,
    "rust_prod": 800,
    "tests": 600,
    "docs": 600,
    "design_docs": 300,
}

# Production files above their cap: strict shrink-only ratchet (hard failure on growth).
PROD_RATCHET = {
    "apps/hypha_tools/src/bin/hypha/top/intercept.rs": 1546,
    "apps/hypha_tools/src/bin/hypha/top/ui.rs": 1052,
    "apps/hypha_tools/src/load/coordinator.rs": 1048,
    "apps/hypha_tools/src/bin/hypha/top/intercept_ui.rs": 858,
    "apps/hypha_ros_bridge/src/automatic_runtime.rs": 820,
}

# Grandfathered test and doc monoliths: warn on growth, fail if stale (dropped <= cap).
# Prefer topic splits (<suite>/<topic>.rs, docs/<doc>/<topic>.md) when adding to these.
SOFT_RATCHET = {
    # tests (>600)
    "crates/hypha-cxx/test/test_step_harness.cpp": 1039,
    "crates/hypha-cxx/test/test_cycle_node.cpp": 970,
    "crates/hypha-cxx/test/test_run_node_lifecycle.cpp": 784,
    "apps/hypha_tools/tests/play_flow_control.rs": 759,
    "crates/hypha-cxx/test/test_mcap_replay.cpp": 796,
    "crates/hypha_msggen/tests/emit_cpp.rs": 714,
    "crates/hypha_msgdef/tests/resolve.rs": 682,
    "crates/hypha_cycle/tests/trigger_capture.rs": 668,
    "crates/hypha_cycle/src/trigger_schedule/tests.rs": 634,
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
    if path == "crates/hypha_ffi/src/bridge.rs":
        return "ffi_bridge"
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

# The share of top-layer tests and the hypha_ffi test ratio are reported by
# scripts/repo-health.sh, not gated here (#694).
# 5. Sleep-based test synchronization ratchet (excludes tests of sleep/clock APIs).
MAX_TEST_SLEEPS = 73
SLEEP_ALLOWLIST = frozenset({
    "crates/hypha-cxx/base/test/test_clock.cpp",
    "crates/hypha_ffi/tests/slow_callback_budget.rs",  # the sleep is the overrun under test
    "crates/hypha_sdk/tests/subscriber_missing_sequences.rs",  # a creation race: stagger and pacing are its stimulus
})
# 6. #[allow(...)] ratchet in shipped Rust (use #[expect(lint, reason = "...")] per docs/rust-style.md).
MAX_PROD_ALLOWS = 3
# 7. Silent defaults in the tier A crates (#652, #692): a broken invariant read as zero, false,
#    "" or a default value. Shrink-only: fail stop instead (docs/rust-style.md, House rules).
MAX_KERNEL_DEFAULTS = 120
TIER_B_CRATES = ("crates/hypha_testkit/", "crates/hypha_testing_mcap/")

import re
sleep_re = re.compile(r"\b(sleep|sleep_for|usleep|sleep_ms)\s*\(")
allow_re = re.compile(r"#!?\[allow\(")
default_re = re.compile(r'unwrap_or\((0|false|""|0\.0)\)|unwrap_or_default\(\)')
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
test_sleeps = 0
prod_allows = 0
kernel_defaults = 0

for path in files:
    cat = category(path)
    if cat == "tests":
        if path not in SLEEP_ALLOWLIST:
            text = open(path, "r", encoding="utf-8", errors="ignore").read()
            test_sleeps += len(sleep_re.findall(text))
    elif cat in ("rust_prod", "ffi_src", "ffi_bridge"):
        text = open(path, "r", encoding="utf-8", errors="ignore").read()
        prod_allows += len(allow_re.findall(text))
        if path.startswith("crates/") and not path.startswith(TIER_B_CRATES):
            kernel_defaults += len(default_re.findall(text))

if test_sleeps > MAX_TEST_SLEEPS:
    ratchet_errors.append(
        f"  sleep calls in tests grew to {test_sleeps} (max {MAX_TEST_SLEEPS}); "
        f"use bounded condition polling instead of raw sleep"
    )
if prod_allows > MAX_PROD_ALLOWS:
    ratchet_errors.append(
        f"  #[allow(...)] in prod Rust grew to {prod_allows} (max {MAX_PROD_ALLOWS}); "
        f'use #[expect(lint, reason = "...")] per docs/rust-style.md'
    )

if kernel_defaults > MAX_KERNEL_DEFAULTS:
    ratchet_errors.append(
        f"  silent defaults in the tier A crates grew to {kernel_defaults} "
        f"(max {MAX_KERNEL_DEFAULTS}); fail stop on a broken invariant instead"
    )
elif kernel_defaults < MAX_KERNEL_DEFAULTS:
    ratchet_errors.append(
        f"  silent defaults in the tier A crates fell to {kernel_defaults}; lower "
        f"MAX_KERNEL_DEFAULTS in scripts/check-size-and-boundaries.sh to it"
    )

if ratchet_errors:
    print("FAIL: antipattern ratchet violations:", file=sys.stderr)
    print("\n".join(ratchet_errors), file=sys.stderr)
    sys.exit(1)

print(
    f"OK: sizes, boundaries, and antipattern ratchets pass "
    f"({len(PROD_RATCHET)} prod ratcheted, {len(SOFT_RATCHET)} test/doc grandfathered, "
    f"test-sleeps {test_sleeps}<={MAX_TEST_SLEEPS}, "
    f"prod-allows {prod_allows}<={MAX_PROD_ALLOWS}, "
    f"kernel-defaults {kernel_defaults}<={MAX_KERNEL_DEFAULTS})."
)
PY

if [[ "$failures" -gt 0 ]]; then
  exit 1
fi
