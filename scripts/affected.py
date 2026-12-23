#!/usr/bin/env python3
"""The smallest set of checks that covers a change.

usage: scripts/affected.py [--run] [--base REF] [PATH ...]

With no PATH it reads the change from git: the commits since the merge base with
--base (default origin/develop), the staged and unstaged edits, and the untracked
files. It prints one command per line, each followed by `# why`, in the order to
run them. --run runs them in that order and stops at the first that fails.

The rules (AGENTS.md, Verification):
- Rust: a file of a crate's tests/ runs that test target; any other file of the
  crate, and a deleted test, runs the crate's tests. Workspace members that depend on a changed crate
  get `cargo check`, which catches a broken API without running their tests.
  Every run is `cargo nextest`, which puts each test in a bus domain of its own.
- C++: a test source of crates/hypha-cxx runs the gtest suites it defines; a
  header runs the suites of every test source that includes it; hypha_ffi's C ABI
  runs the whole C++ suite.
- examples/<x>: the Rust tests that read examples/, and the example's ctest.
- A Rust test that starts a C++ peer from build/ (CXX_PEER): ./build.sh --tests runs
  before the cargo steps, so the peer exists when the test starts.
- scripts, hooks, the HUD mod: their own test files.
- The parts of hypha_shm that the loom models compile again (ring.rs, masks.rs, layout.rs)
  and the models: scripts/loom.sh. tests/loom.rs builds only under `--cfg loom`, so nextest skips it.
- The files the Kani proofs cover, and the proofs and runner themselves: scripts/kani.sh.
- A crate of the library (hypha_ffi and what it depends on), shipped C++ of the SDK, or a
  CMake file the HYPHA_VEHICLE build reads: scripts/check-vehicle.sh.
- Shipped C++ of the SDK (include/, src/, base/include/), its .clang-tidy and the
  script: scripts/clang-tidy.sh, after the build.
- A file that every build reads (the toolchain, the lock file, the root manifests,
  build.sh, test.sh, the builder image): the whole ./test.sh, in place of the cargo
  and C++ steps it covers.
- ./check.sh last, whenever a file it checks changed (nearly always).

--run reports a step of a tool the host lacks by design (OPTIONAL_TOOLS: the Claude
Code CLI, absent from the builder image) as not run, and fails on any other missing
program.
"""

from __future__ import annotations

import argparse
import json
import re
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
# Programs a host may lack by design; a step that needs one is reported as not run.
OPTIONAL_TOOLS = {"claude"}
CXX = "crates/hypha-cxx"
TEST_HYPHA = "build/crates/hypha-cxx/test_hypha"
# The C++ that scripts/clang-tidy.sh judges, and its configuration and runner.
TIDY_SHIPPED = (f"{CXX}/include/", f"{CXX}/src/", f"{CXX}/base/include/")
TIDY = (f"{CXX}/.clang-tidy", "scripts/clang-tidy.sh")
# Beside the shipped C++: what the HYPHA_VEHICLE build of the SDK reads (scripts/check-vehicle.sh).
VEHICLE_SDK = (
    "CMakeLists.txt",
    f"{CXX}/CMakeLists.txt",
    f"{CXX}/cmake/hyphaConfig.cmake.in",
    "crates/hypha_ffi/CMakeLists.txt",
    "crates/hypha_msggen/CMakeLists.txt",
    "examples/scan_cycle/CMakeLists.txt",
    "test/package_consumer/CMakeLists.txt",
)
GTEST_SUITE = re.compile(r"^\s*(?:TEST|TEST_F|TEST_P|TYPED_TEST)\(\s*(\w+)\s*,", re.M)
# The files scripts/loom.sh model-checks, and the model and runner themselves.
LOOM = (
    "crates/hypha_shm/src/ring.rs",
    "crates/hypha_shm/src/masks.rs",
    "crates/hypha_shm/src/layout.rs",
    "crates/hypha_shm/tests/loom.rs",
    "crates/hypha_shm/tests/loom/order.rs",
    "scripts/loom.sh",
)
LOOM_TEST = "crates/hypha_shm/tests/loom.rs"
# The files the proofs of scripts/kani.sh cover, and the proofs and runner themselves.
KANI = (
    "crates/hypha_wire/src/codec.rs",
    "crates/hypha_wire/src/frame.rs",
    "crates/hypha_wire/src/proofs.rs",
    "crates/hypha_time/src/cadence.rs",
    "crates/hypha_time/src/duration.rs",
    "crates/hypha_time/src/proofs.rs",
    "scripts/kani.sh",
)
# The path by which a Rust test starts a C++ peer that ./build.sh --tests builds.
CXX_PEER = "/../../build/crates/hypha-cxx/"
# The Cargo features that a package's tests need: the step harness of hypha_node is built only
# with `testing`, and `-p hypha_node` alone does not turn it on.
TEST_FEATURES = {"hypha_node": " --features testing"}
CXX_SOURCE = re.compile(r"\.(c|cc|cpp|cxx|h|hh|hpp|ipp)$")
# Files every build reads: a change of one can break any test, so it runs the whole test.sh.
BUILD_WIDE = (
    "Cargo.lock",
    "Cargo.toml",
    "rust-toolchain.toml",
    "clippy.toml",
    "CMakeLists.txt",
    "build.sh",
    "test.sh",
    "scripts/in-image.sh",
)
BUILD_WIDE_DIRS = ("docker/",)
# The steps test.sh runs itself (clippy, nextest, the C++ build and ctest).
IN_TEST_SH = (
    "cargo nextest ",
    "cargo check --locked --all-targets",
    "cargo clippy ",
    "./build.sh --tests",
    "ctest ",
    TEST_HYPHA,
)


def git(*args: str) -> str:
    return subprocess.run(
        ["git", "-C", str(REPO), *args], capture_output=True, text=True, check=False
    ).stdout


def changed_paths(base: str) -> list[str]:
    merge_base = git("merge-base", base, "HEAD").strip()
    if not merge_base:
        # Without it the committed changes would be missed and the plan would be too small.
        sys.exit(f"affected.py: no merge base of {base} and HEAD (fetch it, or pass the paths)")
    paths = set(git("diff", "--name-only", merge_base).split())
    paths |= set(git("diff", "--name-only", "HEAD").split())
    paths |= set(git("ls-files", "--others", "--exclude-standard").split())
    return sorted(paths)


def members() -> dict[str, dict]:
    """Workspace member directory (crates/x) -> {name, deps: member names}."""
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--offline", "--locked"],
        cwd=REPO,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    meta = json.loads(out)
    names = {p["name"] for p in meta["packages"]}
    found = {}
    for package in meta["packages"]:
        directory = Path(package["manifest_path"]).parent.relative_to(REPO).as_posix()
        deps = {d["name"] for d in package["dependencies"] if d["name"] in names}
        found[directory] = {"name": package["name"], "deps": deps}
    return found


def rust_target(member_dir: str, rel: str) -> str | None:
    """The test target a file under <member>/tests/ belongs to; None for shared helpers and
    for a target that is deleted."""
    parts = Path(rel).relative_to(member_dir).parts
    if len(parts) < 2 or parts[0] != "tests":
        return None
    if len(parts) == 2:
        return Path(parts[1]).stem if (REPO / rel).is_file() else None
    # tests/<target>/*.rs is the module tree of tests/<target>.rs or tests/<target>/main.rs.
    root = REPO / member_dir / "tests"
    has_target = (root / f"{parts[1]}.rs").is_file() or (root / parts[1] / "main.rs").is_file()
    return parts[1] if has_target else None


def suites(source: Path) -> list[str]:
    try:
        return sorted(set(GTEST_SUITE.findall(source.read_text(errors="replace"))))
    except OSError:
        return []


def cxx_tests_including(header: str) -> list[Path]:
    """The C++ test sources that include `header` (by its path under include/)."""
    name = header.split("/include/", 1)[-1] if "/include/" in header else Path(header).name
    hits = git("grep", "-l", "-F", f"{name}", "--", f"{CXX}/test")
    return [REPO / h for h in hits.split() if Path(h).name.startswith("test_")]


def rust_tests_reading_examples() -> list[tuple[str, str]]:
    """(package, test target) of each Rust test that reads files under examples/."""
    hits = git(
        "grep",
        "-l",
        "examples",
        "--",
        ":(glob)apps/*/tests/*.rs",
        ":(glob)crates/*/tests/*.rs",
    )
    found = []
    for path in hits.split():
        member = "/".join(Path(path).parts[:2])
        found.append((member, Path(path).stem))
    return found


def rust_tests_needing_cxx() -> dict[str, set[str]]:
    """Member directory -> the test targets that start a C++ peer from build/. A file in
    a subdirectory of tests/ is a module: its targets are those that declare it."""
    hits = git(
        "grep",
        "-l",
        "-F",
        CXX_PEER,
        "--",
        ":(glob)apps/*/tests/**/*.rs",
        ":(glob)crates/*/tests/**/*.rs",
    )
    found: dict[str, set[str]] = {}
    for path in hits.split():
        parts = Path(path).parts
        member = "/".join(parts[:2])
        if len(parts) == 4:
            found.setdefault(member, set()).add(Path(path).stem)
            continue
        declares = re.compile(rf"^\s*mod {re.escape(parts[3])};", re.M)
        for target in sorted((REPO / member / "tests").glob("*.rs")):
            if declares.search(target.read_text(encoding="utf-8", errors="ignore")):
                found.setdefault(member, set()).add(target.stem)
    return found


class Plan:
    def __init__(self) -> None:
        self.steps: list[tuple[str, str]] = []

    def add(self, command: str, why: str) -> None:
        if all(command != c for c, _ in self.steps):
            self.steps.append((command, why))


def library_crates(workspace: dict[str, dict]) -> set[str]:
    """hypha_ffi and the workspace crates it depends on, by any feature: the crates of the
    library, whose vehicle build scripts/check-vehicle.sh checks."""
    deps = {info["name"]: info["deps"] for info in workspace.values()}
    found, todo = set(), ["hypha_ffi"]
    while todo:
        name = todo.pop()
        if name not in found and name in deps:
            found.add(name)
            todo.extend(deps[name])
    return found


def plan(paths: list[str], workspace: dict[str, dict]) -> Plan:
    out = Plan()
    whole: dict[str, str] = {}  # package -> why
    targets: dict[str, set[str]] = {}  # package -> test targets
    target_why: dict[str, str] = {}  # package -> why
    changed_crates: set[str] = set()
    gtest: set[str] = set()
    whole_cxx = ""
    example_dirs: set[str] = set()
    tidy = ""
    checks = False
    build_wide = ""

    for rel in paths:
        if rel in BUILD_WIDE or rel.startswith(BUILD_WIDE_DIRS):
            build_wide = build_wide or rel
        member_dir = next((d for d in workspace if rel.startswith(d + "/")), None)
        if rel in LOOM:
            out.add("./scripts/loom.sh", rel)
        if rel in KANI:
            out.add("./scripts/kani.sh", rel)
        if member_dir is not None and rel != LOOM_TEST and rel.endswith((".rs", "Cargo.toml")):
            package = workspace[member_dir]["name"]
            target = rust_target(member_dir, rel)
            if target is not None:
                targets.setdefault(package, set()).add(target)
                target_why.setdefault(package, rel)
            else:
                whole.setdefault(package, rel)
                if "/src/" in rel or rel.endswith("Cargo.toml"):
                    changed_crates.add(package)
        if rel.startswith("crates/hypha_ffi/src/") or rel.endswith("hypha_ffi.h"):
            whole_cxx = whole_cxx or rel
        if rel.startswith(f"{CXX}/") and CXX_SOURCE.search(rel):
            if rel.startswith(f"{CXX}/include/hypha/backend/"):
                whole_cxx = whole_cxx or rel
            elif Path(rel).name.startswith("test_") and rel.endswith(".cpp"):
                gtest.update(suites(REPO / rel))
            elif "/include/" in rel:
                including = cxx_tests_including(rel)
                if including:
                    for test in including:
                        gtest.update(suites(test))
                else:
                    # Reached only through the umbrella header: every suite may use it.
                    whole_cxx = whole_cxx or rel
        if rel in TIDY or rel.startswith(TIDY_SHIPPED):
            tidy = tidy or rel
        if rel.startswith(f"{CXX}/") and ("CMakeLists.txt" in rel or rel.endswith(".cmake")):
            whole_cxx = whole_cxx or rel
        if rel.startswith("examples/"):
            parts = Path(rel).parts
            if len(parts) > 2:
                example_dirs.add(parts[1])
            for member, target in rust_tests_reading_examples():
                if member in workspace:
                    package = workspace[member]["name"]
                    targets.setdefault(package, set()).add(target)
                    target_why.setdefault(package, "reads examples/")
        if rel.endswith((".msg", ".srv")):
            whole.setdefault("hypha_msggen", rel)
            whole_cxx = whole_cxx or rel
        if rel.startswith("scripts/agent-hooks/"):
            out.add("python3 -I scripts/agent-hooks/test_hooks.py", rel)
        if rel.startswith("scripts/claude-hud/"):
            out.add("claude plugin test scripts/claude-hud", rel)
        if rel in ("scripts/affected.py", "scripts/test_affected.py"):
            out.add("python3 -I scripts/test_affected.py", rel)
        own_test = re.match(r"^scripts/([\w-]+)\.py$", rel)
        test_name = f"test_{own_test.group(1).replace('-', '_')}.py" if own_test else ""
        if own_test and (REPO / "scripts" / test_name).is_file():
            out.add(f"python3 -I scripts/{test_name}", rel)
        if rel == "scripts/check-vehicle.sh" or rel in VEHICLE_SDK or rel.startswith(TIDY_SHIPPED):
            out.add("./scripts/check-vehicle.sh", rel)
        if rel.startswith("fuzz/"):
            out.add("cargo check --locked --manifest-path fuzz/Cargo.toml", rel)
        checks = True

    peers = [
        f"{workspace[member]['name']} --test {target}"
        for member, names in sorted(rust_tests_needing_cxx().items())
        if member in workspace
        for target in sorted(names)
        if workspace[member]["name"] in whole
        or target in targets.get(workspace[member]["name"], set())
    ]
    if peers:
        out.add("./build.sh --tests", "the C++ peers of " + ", ".join(peers))
    for package, why in sorted(whole.items()):
        out.add(f"cargo nextest run --locked -p {package}{TEST_FEATURES.get(package, '')}", why)
    for package, names in sorted(targets.items()):
        if package in whole:
            continue
        flags = " ".join(f"--test {n}" for n in sorted(names))
        out.add(
            f"cargo nextest run --locked -p {package} {flags}{TEST_FEATURES.get(package, '')}",
            target_why[package],
        )
    dependents = sorted(
        info["name"]
        for info in workspace.values()
        if info["deps"] & changed_crates and info["name"] not in whole
    )
    if dependents:
        flags = " ".join(f"-p {d}" for d in dependents)
        out.add(
            f"cargo check --locked --all-targets {flags}",
            "they depend on " + ", ".join(sorted(changed_crates)),
        )
    if changed_crates:
        flags = " ".join(f"-p {p}" for p in sorted(changed_crates))
        out.add(f"cargo clippy --locked --all-targets {flags} -- -D warnings", "changed crates")
    in_library = changed_crates & library_crates(workspace)
    if in_library:
        out.add(
            "./scripts/check-vehicle.sh", "the vehicle build of " + ", ".join(sorted(in_library))
        )

    if whole_cxx or gtest or example_dirs or tidy:
        out.add("./build.sh --tests", "C++ tests to run")
    if whole_cxx:
        out.add("ctest --test-dir build -R '^test_hypha' --output-on-failure", whole_cxx)
    elif gtest:
        pattern = ":".join(f"{s}.*" for s in sorted(gtest))
        out.add(f"{TEST_HYPHA} --gtest_filter={shlex.quote(pattern)}", "suites of the changed C++")
    for example in sorted(example_dirs):
        out.add(
            f"ctest --test-dir build -R '^{example}' --output-on-failure", f"examples/{example}"
        )

    if tidy:
        out.add("./scripts/clang-tidy.sh", tidy)

    if build_wide:
        rest = [(c, w) for c, w in out.steps if not c.startswith(IN_TEST_SH)]
        out.steps = [("./test.sh", build_wide)] + rest
    if checks:
        out.add("./check.sh", "style, generated files, sizes, links")
    return out


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("paths", nargs="*")
    parser.add_argument("--base", default="origin/develop")
    parser.add_argument("--run", action="store_true")
    options = parser.parse_args()
    paths = options.paths or changed_paths(options.base)
    if not paths:
        print("# nothing changed")
        return 0
    steps = plan(paths, members()).steps
    if not options.run:
        for command, why in steps:
            print(f"{command}  # {why}")
        return 0
    not_run = []
    for number, (command, why) in enumerate(steps, start=1):
        print(f"--- [{number}/{len(steps)}] {command}  # {why}", flush=True)
        words = shlex.split(command)
        if shutil.which(words[0]) is None:
            if words[0] in OPTIONAL_TOOLS:
                print(f"not run: {words[0]} is not installed here")
                not_run.append(command)
                continue
            print(f"RESULT affected.py: FAIL in {command} ({words[0]} is not installed)")
            return 127
        status = subprocess.run(words, cwd=REPO, check=False).returncode
        if status != 0:
            print(f"RESULT affected.py: FAIL in {command} (exit {status})")
            return status
    skipped = f", not run: {'; '.join(not_run)}" if not_run else ""
    print(f"RESULT affected.py: PASS · {len(steps) - len(not_run)} checks{skipped}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
