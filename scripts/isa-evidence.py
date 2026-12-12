#!/usr/bin/env python3
"""Evidence snapshot for the pre-ISA gap audit of docs/isa-checklist.md.

usage: scripts/isa-evidence.py [--offline] [--output FILE]

Read-only and deterministic: no model, no timestamp. It prints one JSON object, or writes
it to FILE, with a list of checks. Each check has a key, a status (pass, fail or missing)
and details, with file:line where the check has one. It calls the checks that exist and
adds only what none of them covers:

  traceability      scripts/traceability.py render --verify
  qualification     target/qualification/report.md names HEAD and records the `vehicle` run as
                    pass (fail when it does not); the coverage files exist
  unsafe            every shipped `unsafe` of crates/*/src: the SAFETY comment above it
                    and its place in the list of docs/rust-style.md
  dependencies      cargo tree of hypha_ffi against docs/dependency-assessment.md §2
  issue-references  #N in the open-item sections of the safety documents, against GitHub
  abi               scripts/check-exported-symbols.sh and scripts/check-abi-revision.py

missing is a check that could not run (no report, no gh, no network, not Linux). It does
not fail the run. --offline skips gh and runs cargo without the network.

Exit status: 0 no check failed, 1 a check failed.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DOCS = REPO / "docs"
QUALIFICATION = REPO / "target" / "qualification"
COVERAGE_FILES = ("coverage/cobertura.xml", "coverage/cobertura-branch.xml")
# document -> headings (substring) of the sections whose #N references are checked
OPEN_ITEM_SECTIONS = {
    "failure-analysis.md": ("Open items",),
    "dependency-assessment.md": ("Ways to close the gaps",),
    "safety-plan.md": ("Open items",),
    "safety-manual.md": ("Known limits",),
    "verification-plan.md": ("Open items",),
    "tool-qualification.md": ("Open items",),
}
RUNTIME_PARTS = {"core", "alloc", "std"}
TEST_DIRS = {"tests", "fault_tests"}
# Crates that only tests use (dev-dependencies): not in the item, so not counted as shipped.
TEST_ONLY_CRATES = {"hypha_testkit", "hypha_testing_mcap"}

Check = dict[str, object]


def check(key: str, status: str, details: list[str]) -> Check:
    return {"key": key, "status": status, "details": details}


def run(command: list[str], env: dict[str, str] | None = None) -> tuple[int, str]:
    try:
        done = subprocess.run(  # noqa: S603
            command,
            cwd=REPO,
            capture_output=True,
            text=True,
            check=False,
            env={**os.environ, **(env or {})},
        )
    except OSError as error:
        return 127, str(error)
    return done.returncode, (done.stdout + done.stderr).strip()


def last_lines(output: str, count: int = 5) -> list[str]:
    return output.splitlines()[-count:]


def section_lines(text: str, heading: str) -> list[tuple[int, str]]:
    """The (line number, line) pairs under the `## ` heading that contains `heading`."""
    found: list[tuple[int, str]] = []
    inside = False
    for number, line in enumerate(text.splitlines(), start=1):
        if line.startswith("## "):
            inside = heading in line
        elif inside:
            found.append((number, line))
    return found


# --- traceability and qualification -------------------------------------------------


def check_traceability() -> Check:
    status, output = run([sys.executable, "-I", "scripts/traceability.py", "render", "--verify"])
    return check("traceability", "pass" if status == 0 else "fail", last_lines(output))


def vehicle_run(report: str) -> str:
    """The outcome of the `vehicle` run in the Runs table of report.md, or `absent`."""
    match = re.search(r"^\|\s*vehicle\s*\|\s*([^|]*?)\s*\|", report, re.M)
    return match.group(1) if match else "absent"


def check_qualification() -> Check:
    report = QUALIFICATION / "report.md"
    if not report.is_file():
        details = ["target/qualification/report.md: not found"]
        details += [f"{name}: not found" for name in COVERAGE_FILES if not (REPO / name).is_file()]
        return check("qualification", "missing", details)
    text = report.read_text("utf-8")
    _, head = run(["git", "rev-parse", "HEAD"])
    match = re.search(r"^\|?\s*Commit\s*\|\s*([0-9a-f]{40})", text, re.M)
    if match is None or match.group(1) != head:
        named = match.group(1) if match else "no commit"
        return check("qualification", "fail", [f"report.md is for {named}, HEAD is {head}"])
    outcome = vehicle_run(text)
    if outcome != "pass":
        return check(
            "qualification",
            "fail",
            [f"report.md: run `vehicle` (scripts/check-vehicle.sh) is {outcome}, not pass"],
        )
    absent = [name for name in COVERAGE_FILES if not (REPO / name).is_file()]
    if absent:
        return check("qualification", "missing", [f"{name}: not found" for name in absent])
    return check(
        "qualification", "pass", ["report.md is for HEAD", "run vehicle: pass", *COVERAGE_FILES]
    )


# --- unsafe inventory -----------------------------------------------------------------

UNSAFE = re.compile(
    r'\bunsafe\b\s*(?:(?P<block>\{)|(?P<kw>fn|impl|trait)\b|extern\b\s*(?:"[^"]*"\s*)?(?P<ext>fn\b)?)'
)
FUNCTION = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:(?:const|unsafe|async|extern\s+\"[^\"]*\")\s+)*fn\s+(\w+)"
)


def code_of(line: str) -> str:
    """The line without its strings and its `//` comment."""
    return re.sub(r"//.*", "", re.sub(r'"(?:[^"\\]|\\.)*"', '""', line))


def test_only_file(path: Path) -> bool:
    stem = path.stem
    return stem == "tests" or stem.endswith("_tests") or bool(TEST_DIRS & set(path.parts))


def test_only_crate(relative: str) -> bool:
    """Whether a path below crates/ (`<crate>/src/...`) is in a crate that only tests use."""
    return relative.split("/", 1)[0] in TEST_ONLY_CRATES


def has_safety_comment(lines: list[str], index: int, kind: str) -> bool:
    """A SAFETY comment on the line, or in the comment block above it (above the statement
    that holds it, for a block); `# Safety` in the doc comment of an unsafe fn."""
    if "SAFETY:" in lines[index]:
        return True
    above = index - 1
    if kind == "block":
        while (
            above > 0
            and index - above < 6
            and lines[above].strip()
            and not (
                lines[above].strip().startswith(("//", "#[")) or lines[above].rstrip()[-1] in ";{}"
            )
        ):
            above -= 1
    while above >= 0 and lines[above].strip().startswith("#["):
        above -= 1
    while above >= 0 and lines[above].strip().startswith("//"):
        if "SAFETY:" in lines[above] or "# Safety" in lines[above]:
            return True
        above -= 1
    return False


def unsafe_uses(path: Path, text: str) -> list[dict[str, object]]:
    """Every shipped `unsafe` block, impl, trait, fn and extern block of one file."""
    lines = text.splitlines()
    if any(line.strip() == "#![cfg(test)]" for line in lines) or test_only_file(path):
        return []
    found = []
    skip_depth = 0
    pending_test = False
    for index, raw in enumerate(lines):
        code = code_of(raw)
        if skip_depth:
            skip_depth += code.count("{") - code.count("}")
            continue
        if pending_test and "{" in code:
            skip_depth = max(code.count("{") - code.count("}"), 0)
            pending_test = False
            continue
        if raw.strip().startswith("#[cfg(test)]"):
            pending_test = True
            continue
        pending_test = pending_test and not code.strip().endswith(";")
        for match in UNSAFE.finditer(code):
            kind = (
                "block" if match["block"] else match["kw"] or ("fn" if match["ext"] else "extern")
            )
            symbol = ""
            indent = len(raw) - len(raw.lstrip())
            for above in range(index, -1, -1):
                named = FUNCTION.match(lines[above])
                if named and (
                    above == index or len(lines[above]) - len(lines[above].lstrip()) < indent
                ):
                    symbol = named[1]
                    break
            found.append(
                {
                    "line": index + 1,
                    "kind": kind,
                    "symbol": symbol,
                    "safety": kind == "extern" or has_safety_comment(lines, index, kind),
                }
            )
    return found


def allowed_unsafe_places(style: str, crates: Path = REPO / "crates") -> list[str]:
    """The crates and files rust-style.md lists under "`unsafe` lives in few places"."""
    flat = " ".join(style.split())
    match = re.search(r"lives in few places:(.*?)This list is", flat)
    places = []
    for token in re.findall(r"`([^`]+)`", match.group(1) if match else ""):
        brace = re.search(r"\{([^}]*)\}", token)
        for choice in brace.group(1).split(",") if brace else [""]:
            path = token.replace(brace.group(0), choice) if brace else token
            if (crates / path.split("/")[0]).is_dir():
                places.append(path)
    return sorted(places)


def in_allowed_place(relative: str, places: list[str]) -> bool:
    return any(relative == place or relative.startswith(f"{place}/") for place in places)


def check_unsafe() -> Check:
    places = allowed_unsafe_places((DOCS / "rust-style.md").read_text("utf-8"))
    if not places:
        return check("unsafe", "fail", ["docs/rust-style.md: no list of places found"])
    cargo = (REPO / "Cargo.toml").read_text("utf-8")
    lint = 'undocumented_unsafe_blocks = "deny"' in cargo
    details = [
        f"clippy undocumented_unsafe_blocks {'denied in Cargo.toml' if lint else 'NOT denied'}",
        f"allowed places: {', '.join(places)}",
        f"not counted, test-only crates: {', '.join(sorted(TEST_ONLY_CRATES))}",
    ]
    failed = not lint
    inventory = []
    for path in sorted((REPO / "crates").glob("*/src/**/*.rs")):
        relative = path.relative_to(REPO / "crates").as_posix()
        if test_only_crate(relative):
            continue
        for use in unsafe_uses(path, path.read_text("utf-8")):
            where = f"crates/{relative}:{use['line']}"
            inventory.append(
                f"{where} {use['kind']} {use['symbol']} safety={'yes' if use['safety'] else 'no'}"
            )
            if not in_allowed_place(relative, places):
                details.append(f"{where}: unsafe {use['kind']} outside the allowed places")
                failed = True
            if not use["safety"]:
                details.append(
                    f"{where}: unsafe {use['kind']} {use['symbol']} has no SAFETY comment"
                )
                failed = True
    details.insert(0, f"{len(inventory)} unsafe uses in shipped code, listed in inventory")
    return {**check("unsafe", "fail" if failed else "pass", details), "inventory": inventory}


# --- dependencies ----------------------------------------------------------------------


def live_crates(tree: str) -> dict[str, set[str]]:
    """name -> versions from `cargo tree --prefix none`; workspace crates (with a path) have none."""
    crates: dict[str, set[str]] = {}
    for line in tree.splitlines():
        match = re.match(r"(\S+) v([0-9][^\s+]*)(\S*)(?: \((/[^)]*)\))?", line)
        if match:
            versions = crates.setdefault(match[1], set())
            if not match[4]:
                versions.add(match[2])
    return crates


def documented_crates(text: str) -> dict[str, set[str]]:
    """name -> versions from the Crates column of the table in dependency-assessment.md §2."""
    crates: dict[str, set[str]] = {}
    for _, line in section_lines(text, "The parts"):
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if not line.startswith("|") or len(cells) < 2:
            continue
        for name, versions in re.findall(
            r"`(\w+)`((?:\s+\d[\d.]*(?:\s+and\s+\d[\d.]*)?)?)", cells[1]
        ):
            if name not in RUNTIME_PARTS:
                crates.setdefault(name, set()).update(re.findall(r"\d[\d.]*", versions))
    return crates


def dependency_diff(live: dict[str, set[str]], doc: dict[str, set[str]]) -> list[str]:
    diff = [
        f"{name}: in cargo tree, not in dependency-assessment.md §2"
        for name in sorted(live.keys() - doc.keys())
    ]
    diff += [
        f"{name}: in dependency-assessment.md §2, not in cargo tree"
        for name in sorted(doc.keys() - live.keys())
    ]
    diff += [
        f"{name}: documented {sorted(doc[name])}, cargo tree {sorted(live[name])}"
        for name in sorted(live.keys() & doc.keys())
        if doc[name] and doc[name] != live[name]
    ]
    return diff


def check_dependencies(offline: bool) -> Check:
    command = [
        "cargo",
        "tree",
        "--locked",
        "-p",
        "hypha_ffi",
        "-e",
        "normal",
        "--prefix",
        "none",
        "--target",
        "x86_64-unknown-linux-gnu",
    ]
    status, output = run(command + (["--offline"] if offline else []))
    if status != 0:
        return check("dependencies", "missing", last_lines(output))
    diff = dependency_diff(
        live_crates(output),
        documented_crates((DOCS / "dependency-assessment.md").read_text("utf-8")),
    )
    return check(
        "dependencies",
        "fail" if diff else "pass",
        diff or ["cargo tree of the default build matches §2"],
    )


# --- issue references --------------------------------------------------------------------


def open_item_references(name: str, text: str, headings: tuple[str, ...]) -> list[tuple[str, int]]:
    """(file:line, issue number) for each #N in the named sections. A reference in a
    sentence that says the issue is closed states it already and is left out."""
    found = []
    for heading in headings:
        for number, line in section_lines(text, heading):
            for sentence in re.split(r"(?<=[.;|])\s", line):
                if re.search(r"\bclosed\b", sentence, re.I):
                    continue
                found += [
                    (f"docs/{name}:{number}", int(n))
                    for n in re.findall(r"(?<![\w/&])#(\d+)\b", sentence)
                ]
    return found


def closed_references(references: list[tuple[str, int]], states: dict[int, str]) -> list[str]:
    return [
        f"{where}: #{number} is {states[number]}"
        for where, number in references
        if states.get(number, "OPEN") != "OPEN"
    ]


def check_issue_references(offline: bool) -> Check:
    if offline:
        return check("issue-references", "missing", ["--offline: gh not called"])
    status, output = run(
        ["gh", "issue", "list", "--state", "all", "--limit", "2000", "--json", "number,state"]
    )
    if status != 0:
        return check("issue-references", "missing", last_lines(output))
    states = {issue["number"]: issue["state"] for issue in json.loads(output)}
    references = [
        reference
        for name, headings in OPEN_ITEM_SECTIONS.items()
        for reference in open_item_references(name, (DOCS / name).read_text("utf-8"), headings)
    ]
    stale = closed_references(references, states)
    stale += [
        f"{where}: #{number} is not in the issue list"
        for where, number in references
        if number not in states
    ]
    return check(
        "issue-references",
        "fail" if stale else "pass",
        stale or [f"{len(references)} references, none closed"],
    )


# --- C ABI ---------------------------------------------------------------------------------


def check_abi(offline: bool) -> Check:
    env = {"CARGO_NET_OFFLINE": "true"} if offline else {}
    details, outcomes = [], []
    for command in (
        ["scripts/check-exported-symbols.sh"],
        [sys.executable, "-I", "scripts/check-abi-revision.py"],
    ):
        status, output = run(command, env)
        name = Path(command[-1]).name
        outcomes.append(
            "fail" if status != 0 else "missing" if "skip" in output.lower() else "pass"
        )
        details += [f"{name}: {line}" for line in last_lines(output, 3)] or [
            f"{name}: exit {status}"
        ]
    status = "fail" if "fail" in outcomes else "missing" if "missing" in outcomes else "pass"
    return check("abi", status, details)


def snapshot(offline: bool) -> dict[str, object]:
    _, commit = run(["git", "rev-parse", "HEAD"])
    revision = (REPO / "abi.revision").read_text("utf-8").strip()
    checks = [
        check_traceability(),
        check_qualification(),
        check_unsafe(),
        check_dependencies(offline),
        check_issue_references(offline),
        check_abi(offline),
    ]
    return {"schema": 1, "commit": commit, "abi_revision": revision, "checks": checks}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--offline", action="store_true", help="skip gh; cargo without the network")
    parser.add_argument("--output", help="write the snapshot here instead of stdout")
    arguments = parser.parse_args()
    result = snapshot(arguments.offline)
    text = json.dumps(result, indent=2) + "\n"
    if arguments.output:
        Path(arguments.output).write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)
    return 1 if any(entry["status"] == "fail" for entry in result["checks"]) else 0  # type: ignore[attr-defined]


if __name__ == "__main__":
    sys.exit(main())
