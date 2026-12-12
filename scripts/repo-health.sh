#!/usr/bin/env bash
# usage: scripts/repo-health.sh
#
# Prints a one-screen health dashboard for Hypha: LOC balance, test pyramid shape,
# ratchet debt, public C ABI surface, AGENTS.md budget, and open PR WIP count.
set -euo pipefail

cd "$(dirname "$0")/.."

python3 -I - <<'PY'
import pathlib, re, shutil, subprocess

files = subprocess.check_output(["git", "ls-files"], text=True).splitlines()
exts = (".rs", ".cpp", ".h", ".hpp", ".md", ".py", ".sh", ".cmake")

prod = tests = docs = examples = 0
top_tests = core_tests = 0

CORE_RUST_CRATES = {
    "crates/hypha_time/",
    "crates/hypha_wire/",
    "crates/hypha_msgdef/",
    "crates/hypha_msgs/",
    "crates/hypha_core/",
    "crates/hypha_cycle/",
    "crates/hypha_runtime/",
    "crates/hypha_log/",
    "crates/hypha_sys/",
    "crates/hypha_node/",
    "crates/hypha_ffi/",
}
GENERATED_HEADERS = {
    "crates/hypha_ffi/include/hypha/hypha_ffi.h",
    "crates/hypha_testing_mcap/include/hypha/testing/mcap_reader.h",
}
CODE_EXTS = (".rs", ".cpp", ".h", ".hpp")


def code_lines(path: pathlib.Path) -> int:
    count = 0
    for line in path.read_text(encoding="utf-8", errors="ignore").splitlines():
        s = line.strip()
        if not s or s.startswith(("//", "/*", "*", "*/", "# ")):
            continue
        count += 1
    return count


core_rust_code = core_rust_raw = 0
cxx_core_code = cxx_test_code = msggen_code = cxx_raw = 0
apps_code = apps_raw = 0
ffi_tests = ffi_src = 0

for p in files:
    if not (p.endswith(exts) or p.endswith("CMakeLists.txt")):
        continue
    path = pathlib.Path(p)
    n = path.read_bytes().count(b"\n")
    if p.startswith("crates/hypha_ffi/tests/") and p.endswith(".rs"):
        ffi_tests += n
    elif p.startswith("crates/hypha_ffi/src/") and p.endswith(".rs"):
        ffi_src += n
    if p.startswith("docs/"):
        docs += n
    elif p.startswith("examples/"):
        examples += n
    elif "/tests/" in p or "/test/" in p or p.startswith("test/") or p.endswith(("_test.cpp", "_tests.rs", "/tests.rs")):
        tests += n
        if p.startswith(("crates/hypha_ffi/", "crates/hypha-cxx/", "apps/hypha_tools/")):
            top_tests += n
        elif p.startswith(("crates/hypha_wire/", "crates/hypha_time/", "crates/hypha_core/", "crates/hypha_cycle/")):
            core_tests += n
    elif p.startswith(("crates/", "apps/")):
        prod += n
        if p in GENERATED_HEADERS or not p.endswith(CODE_EXTS):
            continue
        c = code_lines(path)
        if any(p.startswith(prefix) for prefix in CORE_RUST_CRATES):
            core_rust_code += c
            core_rust_raw += n
        elif p.startswith("crates/hypha-cxx/"):
            cxx_raw += n
            if "/testing/" in p or p.endswith("/testing.h"):
                cxx_test_code += c
            else:
                cxx_core_code += c
        elif p.startswith("crates/hypha_testing_mcap/"):
            cxx_raw += n
            cxx_test_code += c
        elif p.startswith("crates/hypha_msggen/"):
            cxx_raw += n
            msggen_code += c
        elif p.startswith(("apps/", "crates/hypha_sdk/")):
            apps_code += c
            apps_raw += n

header = pathlib.Path("crates/hypha_ffi/include/hypha/hypha_ffi.h").read_text()
abi_fns = len(set(re.findall(r"\b(hypha_[a-z0-9_]+)\(", header)))
cxx_headers = (
    len(list(pathlib.Path("crates/hypha-cxx/include/hypha").glob("*.h")))
    + len(list(pathlib.Path("crates/hypha-cxx/base/include/hypha_base").glob("*.h")))
    + len(list(pathlib.Path("crates/hypha-cxx/log/include/hypha_log").glob("*.h")))
)

agents_lines = pathlib.Path("AGENTS.md").read_bytes().count(b"\n")
ratchet_src = pathlib.Path("scripts/check-size-and-boundaries.sh").read_text()
prod_ratchet = len(re.findall(r'^\s+"[^"]+":\s+\d+,', ratchet_src.split("PROD_RATCHET = {")[1].split("}")[0], re.M))
soft_ratchet = len(re.findall(r'^\s+"[^"]+":\s+\d+,', ratchet_src.split("SOFT_RATCHET = {")[1].split("}")[0], re.M))

top_pct = (100.0 * top_tests / tests) if tests else 0.0
core_pct = (100.0 * core_tests / tests) if tests else 0.0
ratio = (tests / prod) if prod else 0.0
cxx_total_code = cxx_core_code + cxx_test_code + msggen_code

print("Hypha Repository Health")
print("=======================")
print(f"Core Rust:    {core_rust_code:,} code ({core_rust_raw:,} raw)  [Tier-1 crates behind libhypha_ffi]")
print(
    f"C++ SDK:      {cxx_total_code:,} code ({cxx_raw:,} raw)  "
    f"[core={cxx_core_code:,}, testing={cxx_test_code:,}, msggen={msggen_code:,}]"
)
print(f"Apps & SDK:   {apps_code:,} code ({apps_raw:,} raw)  [hypha_tools, hypha_ros_bridge, hypha_sdk]")
print(f"All tracked:  prod={prod:,}  tests={tests:,} (ratio {ratio:.2f}x)  docs={docs:,}  examples={examples:,}")
print(f"Test pyramid: top layers (ffi/cxx/tools)={top_pct:.0f}%  pure core={core_pct:.0f}%  (target: invert upward)")
ffi_ratio = (ffi_tests / ffi_src) if ffi_src else 0.0
print(f"FFI tests:    {ffi_ratio:.2f}x their source  (target: boundary contracts only; node behaviour in hypha_node/tests/runtime)")
print(f"Ratchet debt: {prod_ratchet} prod files (>800 LOC), {soft_ratchet} test/doc monoliths")
print(f"Public API:   {abi_fns} C ABI functions, {cxx_headers} public C++ headers")
agents_note = "  [WARN: >120 lines]" if agents_lines > 120 else ""
print(f"AGENTS.md:    {agents_lines} lines{agents_note}")

if shutil.which("gh"):
    res = subprocess.run(
        ["gh", "pr", "list", "--base", "develop", "--state", "open", "--json", "number"],
        capture_output=True, text=True, check=False,
    )
    if res.returncode == 0 and res.stdout.strip().startswith("["):
        import json
        n_prs = len(json.loads(res.stdout))
        wip_note = "  [WARN: >5 WIP PRs]" if n_prs > 5 else ""
        print(f"Open PR WIP:  {n_prs} open against develop{wip_note}")
    res = subprocess.run(
        ["gh", "api", "repos/{owner}/{repo}/actions/workflows/memory-models.yml/runs?per_page=1",
         "--jq", '.workflow_runs[0] | "\\(.conclusion // .status) \\(.created_at[:10])"'],
        capture_output=True, text=True, check=False,
    )
    last = res.stdout.strip() if res.returncode == 0 and res.stdout.strip() != "null" else "no run"
    print(f"Miri & loom:  {last}  [weekly, .github/workflows/memory-models.yml]")
PY
