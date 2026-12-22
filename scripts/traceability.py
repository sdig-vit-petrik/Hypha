#!/usr/bin/env python3
"""Requirements traceability and the qualification report.

usage: scripts/traceability.py render [--verify]
       scripts/traceability.py report --output FILE [--nextest-junit FILE]...
                                      [--gtest-xml DIR] [--run NAME=pass|fail]...
                                      [--run MEASUREMENT=pass|limits-fail|fail]...
                                      [--coverage FILE] [--branch-coverage FILE]
       scripts/traceability.py uncovered COBERTURA

render writes docs/traceability.md from docs/traceability.toml; with --verify it
writes nothing and fails when the file differs. Both refuse a requirement of
docs/requirements-specification.md without an entry, an entry without a requirement,
and a test reference that names no test in the tree. A unit-test reference
`unit:<crate>::<module path>::<test>` names one `#[test]` function of the crate's
`src`, by the path nextest gives it. They also refuse a safety
requirement (class SR) without failure modes, failure modes on another class, a
failure mode that docs/failure-analysis.md does not list, and a failure mode of class
C, R or F there that no safety requirement names, and a failure mode of class U there
whose Covered by cell cites no assumption of use (`AoU-nn`).

They also check the documents an assessor reads (SAFETY_DOCUMENTS). Section 6 of
docs/safety-manual.md names every failure mode of class C, R or F and no other. Each test
reference in backticks names a test in the tree, and so does a bare name of five or more
words. No table cell is longer than MAX_CELL_WORDS words.

report writes the result of every requirement from the test results it is given: the
JUnit files of cargo nextest, the directory of gtest XML files that ctest fills
(build/gtest-xml), and the outcome of each whole run. A requirement counts as verified
when every one of its references ran and none failed, or when its method is not a test
and its evidence is stated. It counts the safety requirements (class SR) apart. With
--coverage, the Cobertura file of scripts/coverage.sh, it gives the line coverage of
each crate of the vehicle build of libhypha_ffi (`cargo tree`), the item of
docs/safety-manual.md; with --branch-coverage, the branch Cobertura file of the same script,
their branch coverage. Coverage changes no exit status.

A measurement run (rated_load, overload, overload_latency: `hypha load` of a workload)
is reported but verifies no requirement yet, so no reference may name it. Its limits
failing changes no exit status; the run itself failing (`fail`) does.

uncovered lists each line of the item's `src` that no test ran and that no coverage mark
covers. A mark is a comment `// COVERAGE: <reason>`. On a line of its own it covers its line
and the lines below it, up to the first that is indented less; as the first line inside a
block it covers the block whole, from the statement that opens it (a signature over several
lines included) to the line that closes it. At the end of a line it covers that
line and the lines indented more below it, up to the line that closes them. Code under a
`#[cfg(test)]` module is left out, inline or in its own file. It also names each mark that
covers no such line, except in a file this host does not compile.

Exit status: 0 done (report: every requirement verified; uncovered: every such line is
marked), 1 the generated file differs,
a measurement run or the `vehicle` run failed, a requirement is not verified for another reason than a test
not yet written, a line no test ran has no mark, or a mark covers no such line, 2 an
input is invalid, 3 (report) the only requirements not verified have no test yet and a
recorded gap.
"""

from __future__ import annotations

import argparse
import datetime
import fnmatch
import os
import platform
import re
import subprocess
import sys
import tomllib
import xml.etree.ElementTree as ElementTree
from dataclasses import dataclass, field
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SOURCE = REPO / "docs" / "traceability.toml"
RENDERED = REPO / "docs" / "traceability.md"
SPECIFICATION = REPO / "docs" / "requirements-specification.md"
FAILURE_ANALYSIS = REPO / "docs" / "failure-analysis.md"
SAFETY_MANUAL = REPO / "docs" / "safety-manual.md"
SAFETY_DOCUMENTS = (
    "architecture/safety-kernel.md",
    "communication-integrity.md",
    "dependency-assessment.md",
    "failure-analysis.md",
    "isa-checklist.md",
    "rail-standards.md",
    "requirements-specification.md",
    "safety-manual.md",
    "safety-plan.md",
    "tool-qualification.md",
    "verification-plan.md",
)
MAX_CELL_WORDS = 60
RUST_ROOTS = ("crates", "apps")
CXX_TEST_DIRS = ("crates/hypha-cxx/test", "crates/hypha-cxx/base/test")
RUN_NAMES = (
    "check",
    "vehicle",
    "clang_tidy",
    "coverage",
    "miri",
    "loom",
    "kani",
    "fuzz",
    "asan",
    "tsan",
)
# A run that no requirement names, but whose failure fails the qualification: the build
# that is the item (docs/verification-plan.md §1).
GATING_RUNS = ("vehicle",)
# Runs that are reported with their outcome but are no reference of a requirement yet:
# what each still lacks is its note.
MEASUREMENT_NOTES = {
    "rated_load": "on a development host: no reference platform is defined",
    "overload": "not evidence until a Linux run confirms its limits (NFR-05)",
    "overload_latency": "on a development host: no reference platform is defined",
}
MEASUREMENT_RUNS = tuple(MEASUREMENT_NOTES)
MEASUREMENT_OUTCOMES = {
    "pass": "limits pass",
    "limits-fail": "limits FAIL",
    "fail": "run FAIL",
}
ENTRY_KEYS = ("id", "failure_modes", "tests", "evidence", "gap")
SAFETY_CLASS = "SR"
METHOD_NAMES = {"T": "test", "A": "analysis", "I": "inspection", "D": "demonstration"}

SPEC_ROW = re.compile(
    r"^\| \*\*((?:FSR|NFR)-\d+)\*\* \|.*\| ([^|]+?) \| ([TAID](?:, [TAID])*) \|\s*$"
)
FAILURE_MODE_ROW = re.compile(r"^\| (FM-\w+) \|")
# A failure mode that hypha contains, reports or ends in a fail-stop, also in part.
RELIED_CLASS = re.compile(r"\b[CRF]\b")
# A failure mode that hypha does not detect, also in part; the integrator covers it.
UNDETECTED_CLASS = re.compile(r"\bU\b")
ASSUMPTION_OF_USE = re.compile(r"\bAoU-\d+")
REACTION_SECTION = re.compile(r"^## 6\. .*?(?=^## |\Z)", re.MULTILINE | re.DOTALL)
MODE_RANGE = re.compile(r"\bFM-(\d+) to FM-(\d+)")
CELL_BREAK = re.compile(r"(?<!\\)\|")
DOCUMENT_REFERENCE = re.compile(r"`((?:unit|cxx|run):[^`\s]+|hypha_\w+/[\w*]+)`")
LONG_NAME = re.compile(r"`([a-z0-9]+(?:_[a-z0-9]+){4,})`")
GTEST_SUITE = re.compile(r"^\s*TEST(?:_F)?\(\s*(\w+)\s*,", re.MULTILINE)

STATUS_OK = "pass"
STATUS_FAIL = "FAIL"
STATUS_NOT_RUN = "not run"
STATUS_NO_TEST = "no test"
STATUS_STATED = "stated"
STATUS_NO_EVIDENCE = "no evidence"
VERIFIED_STATUSES = (STATUS_OK, STATUS_STATED)
# The report's exit status when every open requirement has no test yet and a recorded gap.
EXIT_ONLY_KNOWN_GAPS = 3


class InputError(Exception):
    """An input file is missing or invalid."""


@dataclass
class Requirement:
    id: str
    methods: list[str]
    safety_class: str = ""
    failure_modes: list[str] = field(default_factory=list)
    tests: list[str] = field(default_factory=list)
    evidence: str = ""
    gap: str = ""


@dataclass
class Count:
    """Tests that ran and tests that failed."""

    run: int = 0
    failed: int = 0

    def add(self, other: Count) -> None:
        self.run += other.run
        self.failed += other.failed


@dataclass
class Results:
    """Test results by name: nextest suites, gtest suites, whole runs."""

    rust: dict[str, Count] = field(default_factory=dict)
    # Each unit test by '<crate>::<module path>::<test>', the name a unit reference gives.
    unit: dict[str, Count] = field(default_factory=dict)
    gtest: dict[str, Count] = field(default_factory=dict)
    runs: dict[str, bool] = field(default_factory=dict)
    measurements: dict[str, str] = field(default_factory=dict)
    # Per crate under crates/: lines of code, and those no test ran. None: not measured.
    coverage: dict[str, Count] | None = None
    # Per crate: branch outcomes, and those no test took. None: not measured.
    branches: dict[str, Count] | None = None


# --- the sources ---------------------------------------------------------------


def load_methods(specification: Path) -> dict[str, tuple[list[str], str]]:
    """The verification methods and the class of each requirement, in the specification's
    order."""
    methods: dict[str, tuple[list[str], str]] = {}
    for line in specification.read_text(encoding="utf-8").splitlines():
        row = SPEC_ROW.match(line)
        if row is None:
            continue
        requirement_id = row.group(1)
        if requirement_id in methods:
            raise InputError(f"{specification.name}: {requirement_id} is stated twice")
        methods[requirement_id] = (row.group(3).split(", "), row.group(2))
    if not methods:
        raise InputError(f"{specification.name}: no requirement row found")
    return methods


def load_failure_modes(analysis: Path) -> dict[str, tuple[str, str]]:
    """The class cell and the Covered by cell of each failure mode of the failure analysis."""
    try:
        text = analysis.read_text(encoding="utf-8")
    except OSError as error:
        raise InputError(f"{analysis.name}: {error}") from error
    modes: dict[str, tuple[str, str]] = {}
    for line in text.splitlines():
        row = FAILURE_MODE_ROW.match(line)
        if row is not None:
            cells = line.split("|")
            # | ID | ... | Class | Covered by |: the class is the third cell from the end.
            modes[row.group(1)] = (
                (cells[-3].strip(), cells[-2].strip()) if len(cells) >= 4 else ("", "")
            )
    if not modes:
        raise InputError(f"{analysis.name}: no failure mode row found")
    return modes


def check_failure_modes(requirements: list[Requirement], modes: dict[str, tuple[str, str]]) -> None:
    """Each safety requirement names failure modes the analysis lists, each failure mode
    that hypha contains, reports or ends in a fail-stop has a safety requirement, and each
    failure mode that hypha does not detect (class U) cites an assumption of use."""
    errors: list[str] = []
    named: set[str] = set()
    for requirement in requirements:
        is_safety = requirement.safety_class == SAFETY_CLASS
        if is_safety and not requirement.failure_modes:
            errors.append(f"{requirement.id}: class {SAFETY_CLASS} names no failure mode")
        if not is_safety and requirement.failure_modes:
            errors.append(f"{requirement.id}: failure modes on a requirement not of class SR")
        for mode in requirement.failure_modes:
            if mode not in modes:
                errors.append(f"{requirement.id}: {mode} is not in {FAILURE_ANALYSIS.name}")
        if is_safety:
            named.update(requirement.failure_modes)
    for mode, (safety_class, covered_by) in modes.items():
        if RELIED_CLASS.search(safety_class) and mode not in named:
            errors.append(f"{mode} (class {safety_class}) has no requirement of class SR")
        if UNDETECTED_CLASS.search(safety_class) and not ASSUMPTION_OF_USE.search(covered_by):
            errors.append(f"{mode} (class {safety_class}) cites no assumption of use (AoU-nn)")
    if errors:
        raise InputError("\n".join(errors))


def load_requirements(source: Path, methods: dict[str, tuple[list[str], str]]) -> list[Requirement]:
    """The entries of the traceability source, one per requirement of the specification."""
    try:
        document = tomllib.loads(source.read_text(encoding="utf-8"))
    except tomllib.TOMLDecodeError as error:
        raise InputError(f"{source.name}: {error}") from error
    entries = document.get("requirement")
    if not isinstance(entries, list):
        raise InputError(f"{source.name}: no [[requirement]] entry")

    requirements: list[Requirement] = []
    seen: set[str] = set()
    for entry in entries:
        requirement_id = entry.get("id")
        if not isinstance(requirement_id, str):
            raise InputError(f"{source.name}: an entry has no id")
        for key in entry:
            if key not in ENTRY_KEYS:
                raise InputError(f"{source.name}: {requirement_id}: unknown key '{key}'")
        if requirement_id in seen:
            raise InputError(f"{source.name}: {requirement_id} has two entries")
        if requirement_id not in methods:
            raise InputError(
                f"{source.name}: {requirement_id} is not a requirement of {SPECIFICATION.name}"
            )
        seen.add(requirement_id)
        tests = entry.get("tests", [])
        failure_modes = entry.get("failure_modes", [])
        evidence = entry.get("evidence", "")
        gap = entry.get("gap", "")
        tests_are_text = isinstance(tests, list) and all(isinstance(test, str) for test in tests)
        if not tests_are_text:
            raise InputError(f"{source.name}: {requirement_id}: tests is not a list of text")
        modes_are_text = isinstance(failure_modes, list) and all(
            isinstance(mode, str) for mode in failure_modes
        )
        if not modes_are_text:
            raise InputError(
                f"{source.name}: {requirement_id}: failure_modes is not a list of text"
            )
        if not isinstance(evidence, str) or not isinstance(gap, str):
            raise InputError(f"{source.name}: {requirement_id}: evidence and gap are text")
        requirement_methods, safety_class = methods[requirement_id]
        requirements.append(
            Requirement(
                requirement_id,
                requirement_methods,
                safety_class,
                failure_modes,
                tests,
                evidence,
                gap,
            )
        )

    for requirement_id in methods:
        if requirement_id not in seen:
            raise InputError(f"{source.name}: {requirement_id} has no entry")
    return requirements


# --- test references ------------------------------------------------------------


def rust_crate_dir(repo: Path, crate: str) -> Path | None:
    for root in RUST_ROOTS:
        candidate = repo / root / crate
        if (candidate / "Cargo.toml").is_file():
            return candidate
    return None


def rust_reference_parts(reference: str) -> tuple[str, str] | None:
    """Crate and binary pattern of '<crate>/<pattern>', or None for another form."""
    parts = reference.split("/")
    if len(parts) != 2 or not parts[0] or not parts[1]:
        return None
    return parts[0], parts[1]


def cxx_files(repo: Path, pattern: str) -> list[Path]:
    """The gtest source files a 'cxx:<pattern>' reference names."""
    found: list[Path] = []
    for directory in CXX_TEST_DIRS:
        for path in sorted((repo / directory).glob("*.cpp")):
            if fnmatch.fnmatchcase(path.stem, pattern):
                found.append(path)
    return found


def cxx_suites(files: list[Path]) -> list[str]:
    """The gtest suite names the files declare, each once."""
    suites: list[str] = []
    for path in files:
        for suite in GTEST_SUITE.findall(path.read_text(encoding="utf-8")):
            if suite not in suites:
                suites.append(suite)
    return suites


def module_path(source: Path, src: Path) -> list[str]:
    """The module path of a source file under src: src/a/mod.rs and src/a.rs are ['a']."""
    parts = list(source.relative_to(src).with_suffix("").parts)
    if parts and parts[-1] in ("lib", "main", "mod"):
        parts.pop()
    return parts


def unit_test_error(repo: Path, reference: str) -> str | None:
    """Why 'unit:<crate>::<path>::<test>' names no #[test] function, or None."""
    crate, _, path = reference.removeprefix("unit:").partition("::")
    segments = path.split("::")
    if not crate or not path or not all(segments):
        return "not of the form unit:<crate>::<module path>::<test>"
    crate_dir = rust_crate_dir(repo, crate)
    if crate_dir is None:
        return f"no crate '{crate}'"
    *modules, name = segments
    test_fn = re.compile(
        r"#\[test\][^\n]*\n(?:\s*(?:#\[|//)[^\n]*\n)*\s*(?:pub(?:\([^)]*\))?\s+)?fn\s+"
        + re.escape(name)
        + r"\s*\("
    )
    src = crate_dir / "src"
    for source in sorted(src.rglob("*.rs")):
        prefix = module_path(source, src)
        if modules[: len(prefix)] != prefix:
            continue
        text = source.read_text(encoding="utf-8")
        inline = modules[len(prefix) :]
        has_modules = all(re.search(rf"\bmod\s+{re.escape(m)}\s*\{{", text) for m in inline)
        if has_modules and test_fn.search(text):
            return None
    return f"no #[test] fn '{name}' in module '{'::'.join(modules)}' of {crate_dir.relative_to(repo)}/src"


def reference_error(repo: Path, reference: str) -> str | None:
    """Why the reference names no test in the tree, or None when it names one."""
    if reference.startswith("unit:"):
        return unit_test_error(repo, reference)
    if reference.startswith("run:"):
        name = reference.removeprefix("run:")
        if name in MEASUREMENT_RUNS:
            return (
                f"'{name}' is a measurement and verifies no requirement: {MEASUREMENT_NOTES[name]}"
            )
        if name not in RUN_NAMES:
            return f"unknown run '{name}' (known: {', '.join(RUN_NAMES)})"
        return None

    if reference.startswith("cxx:"):
        files = cxx_files(repo, reference.removeprefix("cxx:"))
        if not files:
            return "no gtest source file of that name"
        if not cxx_suites(files):
            return "the file declares no gtest suite"
        return None

    parts = rust_reference_parts(reference)
    if parts is None:
        return "not of the form <crate>/<binary>, unit:<crate>::<path>, cxx:<file> or run:<name>"
    crate, pattern = parts
    crate_dir = rust_crate_dir(repo, crate)
    if crate_dir is None:
        return f"no crate '{crate}'"
    if pattern == "*":
        return None
    for path in (crate_dir / "tests").glob("*.rs"):
        if fnmatch.fnmatchcase(path.stem, pattern):
            return None
    return f"no test binary '{pattern}' in {crate_dir.relative_to(repo)}/tests"


def check_references(repo: Path, requirements: list[Requirement]) -> None:
    errors: list[str] = []
    for requirement in requirements:
        for reference in requirement.tests:
            error = reference_error(repo, reference)
            if error is not None:
                errors.append(f"{requirement.id}: '{reference}': {error}")
    if errors:
        raise InputError("\n".join(errors))


# --- the documents an assessor reads --------------------------------------------


def reaction_errors(manual: str, modes: dict[str, tuple[str, str]]) -> list[str]:
    """The failure modes that section 6 of the safety manual misses, or names wrongly."""
    section = REACTION_SECTION.search(manual)
    if section is None:
        return [f"{SAFETY_MANUAL.name}: no section 6"]
    named = set(re.findall(r"\bFM-\w+", section[0]))
    for first, last in MODE_RANGE.findall(section[0]):
        named.update(f"FM-{number:02d}" for number in range(int(first), int(last) + 1))
    relied = {
        mode for mode, (safety_class, _) in modes.items() if RELIED_CLASS.search(safety_class)
    }
    return [
        *(f"{SAFETY_MANUAL.name} §6 does not name {mode}" for mode in sorted(relied - named)),
        *(
            f"{SAFETY_MANUAL.name} §6 names {mode}, which is not of class C, R or F"
            for mode in sorted(named - relied)
        ),
    ]


def long_cell_errors(name: str, text: str) -> list[str]:
    errors: list[str] = []
    for number, line in enumerate(text.splitlines(), start=1):
        if not line.startswith("|"):
            continue
        for cell in CELL_BREAK.split(line):
            words = len(cell.split())
            if words > MAX_CELL_WORDS:
                errors.append(
                    f"docs/{name}:{number}: a table cell of {words} words (at most "
                    f"{MAX_CELL_WORDS}); move the detail below the table"
                )
    return errors


def check_documents(repo: Path, modes: dict[str, tuple[str, str]]) -> None:
    functions: set[str] = set()
    for root in RUST_ROOTS:
        for source in (repo / root).rglob("*.rs"):
            functions.update(re.findall(r"\bfn\s+(\w+)", source.read_text(encoding="utf-8")))
    errors: list[str] = []
    for name in SAFETY_DOCUMENTS:
        try:
            text = (repo / "docs" / name).read_text(encoding="utf-8")
        except OSError as error:
            raise InputError(f"{name}: {error}") from error
        errors += long_cell_errors(name, text)
        for reference in sorted(set(DOCUMENT_REFERENCE.findall(text))):
            cause = reference_error(repo, reference)
            if cause is not None:
                errors.append(f"docs/{name}: '{reference}': {cause}")
        for function in sorted(set(LONG_NAME.findall(text)) - functions):
            errors.append(f"docs/{name}: no function '{function}' in the tree")
        if name == SAFETY_MANUAL.name:
            errors += reaction_errors(text, modes)
    if errors:
        raise InputError("\n".join(errors))


# --- the generated document -----------------------------------------------------


def verified_by_cell(requirement: Requirement) -> str:
    parts: list[str] = []
    if requirement.tests:
        parts.append(", ".join(f"`{reference}`" for reference in requirement.tests))
    if requirement.evidence:
        parts.append(requirement.evidence)
    if not parts:
        return "None"
    return "; ".join(parts)


def render(requirements: list[Requirement]) -> str:
    lines = [
        "# Requirements traceability",
        "",
        "<!-- Generated by scripts/traceability.py from traceability.toml. Edit that file. -->",
        "",
        "Each requirement of [requirements-specification.md](requirements-specification.md)",
        "and the evidence that verifies it. A test reference is `<crate>/<binary>` (a Rust",
        "test binary under `<crate>/tests/`), `unit:<crate>::<path>` (one unit test of the",
        "crate, by its module path), `cxx:<file>` (a gtest source file of",
        "`crates/hypha-cxx`) or `run:<name>` (a whole run: `check.sh`, coverage, Miri,",
        "fuzzing, a sanitizer); `*` stands for any name. The gap column says what the stated",
        "method still lacks. `scripts/traceability.py report` writes the result of every",
        "row from a test run.",
        "",
        "A requirement of class SR is a software safety requirement. Its failure modes are",
        "those of [failure-analysis.md](failure-analysis.md) it guards against. Every failure",
        "mode of class C, R or F there has at least one.",
    ]
    sections = (("FSR", "Functional requirements"), ("NFR", "Non-functional requirements"))
    for prefix, title in sections:
        lines += [
            "",
            f"## {title}",
            "",
            "| ID | Failure modes | Verified by | Gap |",
            "|---|---|---|---|",
        ]
        for requirement in requirements:
            if requirement.id.startswith(prefix):
                cell = verified_by_cell(requirement)
                modes = ", ".join(requirement.failure_modes)
                lines.append(f"| {requirement.id} | {modes} | {cell} | {requirement.gap} |")
    return "\n".join(lines) + "\n"


# --- test results ---------------------------------------------------------------


def parse_xml(path: Path) -> ElementTree.Element:
    try:
        # The files are written by cargo nextest and gtest in this build tree.
        return ElementTree.parse(path).getroot()  # noqa: S314
    except (OSError, ElementTree.ParseError) as error:
        raise InputError(f"{path}: {error}") from error


def read_nextest_junit(path: Path, results: Results) -> None:
    for suite in parse_xml(path).iter("testsuite"):
        name = suite.get("name", "")
        count = results.rust.setdefault(name, Count())
        for case in suite.iter("testcase"):
            skipped = case.find("skipped") is not None
            if skipped:
                continue
            failed = case.find("failure") is not None or case.find("error") is not None
            count.add(Count(1, 1 if failed else 0))
            if "::" not in name:
                unit = results.unit.setdefault(f"{name}::{case.get('name', '')}", Count())
                unit.add(Count(1, 1 if failed else 0))


def read_gtest_xml(directory: Path, results: Results) -> None:
    files = sorted(directory.glob("*.xml"))
    if not files:
        raise InputError(f"{directory}: no gtest XML file")
    for path in files:
        for suite in parse_xml(path).iter("testsuite"):
            name = suite.get("name", "")
            count = results.gtest.setdefault(name, Count())
            for case in suite.iter("testcase"):
                ran = case.get("status") == "run" and case.get("result") != "skipped"
                if not ran:
                    continue
                failed = case.find("failure") is not None
                count.add(Count(1, 1 if failed else 0))


def read_coverage(path: Path, results: Results) -> None:
    """The lines of each crate's `src` in a Cobertura file, as a `Count`: `run` the lines,
    `failed` the lines no test ran."""
    results.coverage = {}
    for unit in parse_xml(path).iter("class"):
        parts = Path(unit.get("filename", "")).parts
        if len(parts) < 3 or parts[0] != "crates" or parts[2] != "src":
            continue
        count = results.coverage.setdefault(parts[1], Count())
        lines = unit.find("lines")
        for line in [] if lines is None else lines.iter("line"):
            count.add(Count(1, 1 if line.get("hits", "0") == "0" else 0))


def read_branches(path: Path, results: Results) -> None:
    """The branch outcomes of each crate's `src` in a Cobertura file of `--branch`, as a
    `Count`: `run` the outcomes, `failed` those no test took."""
    results.branches = {}
    for unit in parse_xml(path).iter("class"):
        parts = Path(unit.get("filename", "")).parts
        if len(parts) < 3 or parts[0] != "crates" or parts[2] != "src":
            continue
        count = results.branches.setdefault(parts[1], Count())
        lines = unit.find("lines")
        for line in [] if lines is None else lines.iter("line"):
            taken = re.search(r"\((\d+)/(\d+)\)", line.get("condition-coverage", ""))
            if taken is not None:
                outcomes = int(taken.group(2))
                count.add(Count(outcomes, outcomes - int(taken.group(1))))


def item_crates() -> list[str] | None:
    """The crates of this tree in the vehicle build of libhypha_ffi, or None when cargo
    cannot say."""
    command = ["cargo", "tree", "--locked", "-p", "hypha_ffi", "--no-default-features"]
    command += ["-e", "normal", "--prefix", "none"]
    try:
        done = subprocess.run(command, capture_output=True, text=True, cwd=REPO, check=False)  # noqa: S603
    except OSError:
        return None
    if done.returncode != 0:
        return None
    crates = {line.split()[0] for line in done.stdout.splitlines() if f"({REPO / 'crates'}" in line}
    return sorted(crates)


def coverage_lines(results: Results, crates: list[str] | None) -> list[str]:
    lines = ["", "## Structural coverage", ""]
    if results.coverage is None:
        return [*lines, "Not measured: no coverage file was given."]
    if crates is None:
        return [*lines, "Not reported: `cargo tree` did not name the crates of the item."]
    lines += [
        "Coverage (`scripts/coverage.sh`) of the crates of the vehicle build of",
        "`libhypha_ffi`. Lines: the Rust tests and the C++ tests, which load the library.",
        "Branches: the Rust tests alone, on the nightly compiler. Each line no test runs",
        "carries a `// COVERAGE:` mark with its reason (`scripts/traceability.py uncovered`).",
        "",
        "| Crate | Lines | Not run by a test | Line coverage | Branch coverage |",
        "|---|---|---|---|---|",
    ]
    total, branches = Count(), Count()
    for crate in crates:
        count = results.coverage.get(crate, Count())
        total.add(count)
        branch = None if results.branches is None else results.branches.get(crate, Count())
        if branch is not None:
            branches.add(branch)
        lines.append(
            f"| {crate} | {count.run} | {count.failed} | {percent(count)} | {branch_text(branch)} |"
        )
    item_branches = None if results.branches is None else branches
    lines.append(
        f"| the item | {total.run} | {total.failed} | {percent(total)} | {branch_text(item_branches)} |"
    )
    return lines


def branch_text(count: Count | None) -> str:
    if count is None:
        return "not measured"
    if count.run == 0:
        return "no branches"
    return f"{percent(count)} ({count.run - count.failed}/{count.run})"


MARK = re.compile(r"//\s*COVERAGE:\s*\S")
TEST_CFG = re.compile(r"^#\[cfg\(.*\btest\b.*\)\]")


def indent(text: str) -> int:
    return len(text) - len(text.lstrip())


def block_opener(source: list[str], number: int, level: int) -> tuple[set[int], int] | None:
    """The lines of the statement that opens the block whose first line is `number`, and its
    indent; None when that line does not open a block. A signature written over several
    lines (`fn f(`, its parameters, `) -> T {`, or a `where` clause and a `{` alone) counts
    whole: its region starts at its first line."""
    above = number - 1
    while above >= 1 and not source[above - 1].strip():
        above -= 1
    if above < 1:
        return None
    opener = source[above - 1]
    if not opener.rstrip().endswith("{") or indent(opener) >= level:
        return None
    top = indent(opener)
    lines = {above}
    line_number = above
    text = opener.strip()
    while text.startswith((")", "{", "where")) and line_number > 1:
        line_number -= 1
        line = source[line_number - 1]
        if not line.strip() or indent(line) < top or (text == "{" and indent(line) == top):
            break
        lines.add(line_number)
        text = line.strip() if indent(line) == top else ")"
    return lines, top


def marked_lines(source: list[str]) -> tuple[set[int], dict[int, set[int]]]:
    """The 1-based lines of `source` left out of the check: those under a test module, and
    those a mark covers. Also the lines each mark covers, by the mark's line."""
    left_out: set[int] = set()
    marks: dict[int, set[int]] = {}
    in_test = False
    for number, text in enumerate(source, start=1):
        if TEST_CFG.match(text):
            in_test = True
        if in_test:
            left_out.add(number)
            if text.startswith("}"):
                in_test = False
            continue
        match = MARK.search(text)
        if match is None:
            continue
        own_line = not text[: match.start()].strip()
        level = indent(text)
        covered = {number}
        # An own-line mark that is the first line of a block covers the block whole: the
        # statement that opens it, where its region starts, and the line that closes it.
        opener = block_opener(source, number, level) if own_line else None
        if opener is not None:
            covered |= opener[0]
        for below, line in enumerate(source[number:], start=number + 1):
            if not line.strip():
                covered.add(below)
                continue
            if indent(line) < level or (not own_line and indent(line) == level):
                closes = line.strip()[:1] in "})]"
                if not own_line and indent(line) == level and closes:
                    covered.add(below)
                if opener is not None and indent(line) == opener[1] and closes:
                    covered.add(below)
                break
            covered.add(below)
        marks[number] = covered
        left_out |= covered
    return left_out, marks


TEST_MOD = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;")


def test_only(crates: list[str]) -> list[str]:
    """The source paths, as `crates/...` prefixes, of the modules declared under
    `#[cfg(test)]`: a file `name.rs` and a directory `name/` beside the declaring module."""
    prefixes: list[str] = []
    for crate in crates:
        for file in sorted((REPO / "crates" / crate / "src").rglob("*.rs")):
            lines = file.read_text(encoding="utf-8").splitlines()
            base = (
                file.parent
                if file.name in ("lib.rs", "main.rs", "mod.rs")
                else file.with_suffix("")
            )
            for number, text in enumerate(lines):
                if not TEST_CFG.match(text.strip()):
                    continue
                following = (
                    line for line in lines[number + 1 :] if not line.strip().startswith("#[")
                )
                declared = TEST_MOD.match(next(following, ""))
                if declared is not None:
                    module = (base / declared.group(1)).relative_to(REPO).as_posix()
                    prefixes += [f"{module}.rs", f"{module}/"]
    return prefixes


def uncovered_lines(path: Path, crates: list[str]) -> tuple[list[str], list[str]]:
    """The lines of the item no test ran and no mark covers, and the marks that cover no
    such line, each as `file:line`. A file the report does not hold was not compiled on this
    host, such as a kernel for another CPU: its marks are not judged."""
    compiled: set[str] = set()
    missed: dict[str, set[int]] = {}
    for unit in parse_xml(path).iter("class"):
        name = unit.get("filename", "")
        parts = Path(name).parts
        if len(parts) < 3 or parts[0] != "crates" or parts[1] not in crates or parts[2] != "src":
            continue
        compiled.add(name)
        lines = unit.find("lines")
        for line in [] if lines is None else lines.iter("line"):
            if line.get("hits", "0") == "0":
                missed.setdefault(name, set()).add(int(line.get("number", "0")))
    tests = tuple(test_only(crates))
    unmarked: list[str] = []
    stale: list[str] = []
    for name in sorted(name for name in missed if not name.startswith(tests)):
        source = (REPO / name).read_text(encoding="utf-8").splitlines()
        left_out, marks = marked_lines(source)
        unmarked += [f"{name}:{number}" for number in sorted(missed[name] - left_out)]
    for crate in crates:
        for file in sorted((REPO / "crates" / crate / "src").rglob("*.rs")):
            name = file.relative_to(REPO).as_posix()
            if name not in compiled or name.startswith(tests):
                continue
            _, marks = marked_lines(file.read_text(encoding="utf-8").splitlines())
            hit = missed.get(name, set())
            stale += [f"{name}:{mark}" for mark, covered in marks.items() if not covered & hit]
    return unmarked, stale


def command_uncovered(arguments: argparse.Namespace) -> int:
    crates = item_crates()
    if crates is None:
        raise InputError("cargo tree did not name the crates of the item")
    unmarked, stale = uncovered_lines(Path(arguments.cobertura), crates)
    for place in stale:
        print(f"{place}: this mark covers no line that no test ran; remove it")
    for place in unmarked:
        print(f"{place}: no test runs this line and no `// COVERAGE:` mark covers it")
    print(f"uncovered: {len(unmarked)} unmarked, {len(stale)} stale marks")
    return 1 if unmarked or stale else 0


def percent(count: Count) -> str:
    if count.run == 0:
        return "no lines"
    return f"{100 * (count.run - count.failed) / count.run:.1f} %"


def read_run(argument: str, results: Results) -> None:
    name, separator, outcome = argument.partition("=")
    if name in MEASUREMENT_RUNS:
        if separator != "=" or outcome not in MEASUREMENT_OUTCOMES:
            raise InputError(f"--run {argument}: expected {name}=pass|limits-fail|fail")
        results.measurements[name] = outcome
        return
    well_formed = separator == "=" and name in RUN_NAMES and outcome in ("pass", "fail")
    if not well_formed:
        raise InputError(f"--run {argument}: expected <{'|'.join(RUN_NAMES)}>=pass|fail")
    results.runs[name] = outcome == "pass"


def reference_count(repo: Path, reference: str, results: Results) -> Count:
    """The tests of one reference that ran and that failed."""
    total = Count()
    if reference.startswith("run:"):
        name = reference.removeprefix("run:")
        if name in results.runs:
            total.add(Count(1, 0 if results.runs[name] else 1))
        return total

    if reference.startswith("unit:"):
        total.add(results.unit.get(reference.removeprefix("unit:"), Count()))
        return total

    if reference.startswith("cxx:"):
        files = cxx_files(repo, reference.removeprefix("cxx:"))
        for suite in cxx_suites(files):
            if suite in results.gtest:
                total.add(results.gtest[suite])
        return total

    parts = rust_reference_parts(reference)
    if parts is None:
        return total
    crate, pattern = parts
    for name, count in results.rust.items():
        # nextest names a suite '<crate>' (unit tests) or '<crate>::<binary>'.
        suite_crate, _, binary = name.partition("::")
        if suite_crate != crate:
            continue
        unit_tests_of_whole_crate = binary == "" and pattern == "*"
        named_binary = binary != "" and fnmatch.fnmatchcase(binary, pattern)
        if unit_tests_of_whole_crate or named_binary:
            total.add(count)
    return total


def requirement_status(requirement: Requirement, counts: list[Count]) -> str:
    if not requirement.tests:
        verified_by_test = "T" in requirement.methods
        if verified_by_test:
            return STATUS_NO_TEST
        if requirement.evidence:
            return STATUS_STATED
        return STATUS_NO_EVIDENCE
    for count in counts:
        if count.failed > 0:
            return STATUS_FAIL
    for count in counts:
        if count.run == 0:
            return STATUS_NOT_RUN
    return STATUS_OK


# --- the report -----------------------------------------------------------------


def tool_line(command: list[str]) -> str:
    """The first output line of a version command, or why there is none."""
    try:
        done = subprocess.run(command, capture_output=True, text=True, cwd=REPO, check=False)  # noqa: S603
    except OSError as error:
        return f"not available ({error.strerror})"
    if done.returncode != 0 or not done.stdout.strip():
        return f"not available (exit {done.returncode})"
    return done.stdout.strip().splitlines()[0]


def environment_rows() -> list[tuple[str, str]]:
    commit = tool_line(["git", "rev-parse", "HEAD"])
    changed = subprocess.run(
        ["git", "status", "--porcelain"],  # noqa: S607
        capture_output=True,
        text=True,
        cwd=REPO,
        check=False,
    )
    tree_is_modified = changed.returncode != 0 or changed.stdout.strip() != ""
    if tree_is_modified:
        commit += " (with uncommitted changes)"
    now = datetime.datetime.now(datetime.UTC).strftime("%Y-%m-%d %H:%M UTC")
    return [
        ("Commit", commit),
        ("Date", now),
        ("ABI revision", (REPO / "abi.revision").read_text(encoding="utf-8").strip()),
        ("Host", platform.platform()),
        ("Rust", tool_line(["rustc", "--version"])),
        ("C++", tool_line(["c++", "--version"])),
        ("Builder image", builder_image()),
    ]


def builder_image() -> str:
    """The image scripts/in-image.sh ran this in, by its reference and content digest."""
    reference = os.environ.get("HYPHA_BUILDER_IMAGE", "")
    digest = os.environ.get("HYPHA_BUILDER_IMAGE_ID", "")
    if not reference or not digest:
        return "none: not run through scripts/in-image.sh"
    return f"{reference} ({digest})"


def build_report(
    repo: Path, requirements: list[Requirement], results: Results
) -> tuple[str, int, int]:
    """The report text, the number of requirements that are not verified, and how many of
    those are regressions: every open one but a requirement with no test yet and its gap
    recorded."""
    statuses: dict[str, str] = {}
    counts_of: dict[str, list[Count]] = {}
    for requirement in requirements:
        counts = [reference_count(repo, reference, results) for reference in requirement.tests]
        counts_of[requirement.id] = counts
        statuses[requirement.id] = requirement_status(requirement, counts)

    by_test = sum(1 for status in statuses.values() if status == STATUS_OK)
    stated = sum(1 for status in statuses.values() if status == STATUS_STATED)
    open_ids = [rid for rid, status in statuses.items() if status not in VERIFIED_STATUSES]
    known_gaps = [r.id for r in requirements if statuses[r.id] == STATUS_NO_TEST and r.gap]
    with_gap = [r.id for r in requirements if statuses[r.id] in VERIFIED_STATUSES and r.gap]

    lines = ["# Qualification report", "", "| | |", "|---|---|"]
    for label, value in environment_rows():
        lines.append(f"| {label} | {value} |")

    lines += ["", "## Result", ""]
    lines.append(f"- {len(requirements)} requirements.")
    safety = [r.id for r in requirements if r.safety_class == SAFETY_CLASS]
    safety_open = [rid for rid in safety if rid in open_ids]
    lines.append(
        f"- {len(safety)} safety requirements (class SR), {len(safety) - len(safety_open)} "
        f"verified; not verified: {', '.join(safety_open) or 'none'}."
    )
    lines.append(f"- {by_test} verified by tests that ran and passed.")
    lines.append(f"- {stated} verified by analysis, inspection or demonstration, as stated.")
    lines.append(f"- {len(open_ids)} not verified: {', '.join(open_ids) or 'none'}.")
    lines.append(
        f"- {len(with_gap)} verified with a recorded gap: {', '.join(with_gap) or 'none'}."
    )

    lines += ["", "## Runs", "", "| Run | Result |", "|---|---|"]
    for name in RUN_NAMES:
        if name not in results.runs:
            outcome = "not run"
        elif results.runs[name]:
            outcome = "pass"
        else:
            outcome = "FAIL"
        lines.append(f"| {name} | {outcome} |")
    for name in MEASUREMENT_RUNS:
        outcome = MEASUREMENT_OUTCOMES.get(results.measurements.get(name, ""), "not run")
        lines.append(f"| {name} | {outcome}, {MEASUREMENT_NOTES[name]} |")

    lines += coverage_lines(results, item_crates() if results.coverage is not None else None)

    lines += [
        "",
        "## Requirements",
        "",
        "Status: `pass` every reference ran and none failed; `FAIL` a test failed;",
        "`not run` a reference has no result; `no test` the method is a test and none is",
        "named; `stated` verified by another method, see the evidence; `no evidence` none.",
        "",
        "| ID | Class | Failure modes | Method | Status | Tests run | Failed | Gap |",
        "|---|---|---|---|---|---|---|---|",
    ]
    for requirement in requirements:
        run = sum(count.run for count in counts_of[requirement.id])
        failed = sum(count.failed for count in counts_of[requirement.id])
        method = ", ".join(METHOD_NAMES[letter] for letter in requirement.methods)
        lines.append(
            f"| {requirement.id} | {requirement.safety_class} "
            f"| {', '.join(requirement.failure_modes)} | {method} "
            f"| {statuses[requirement.id]} | {run} | {failed} "
            f"| {requirement.gap} |"
        )

    lines += [
        "",
        "## Evidence",
        "",
        "| ID | Reference or stated evidence | Tests run | Failed |",
        "|---|---|---|---|",
    ]
    for requirement in requirements:
        for reference, count in zip(requirement.tests, counts_of[requirement.id], strict=True):
            lines.append(f"| {requirement.id} | `{reference}` | {count.run} | {count.failed} |")
        if requirement.evidence:
            lines.append(f"| {requirement.id} | {requirement.evidence} | | |")
    return "\n".join(lines) + "\n", len(open_ids), len(open_ids) - len(known_gaps)


# --- commands -------------------------------------------------------------------


def load_checked(repo: Path) -> list[Requirement]:
    methods = load_methods(repo / SPECIFICATION.relative_to(REPO))
    requirements = load_requirements(repo / SOURCE.relative_to(REPO), methods)
    check_references(repo, requirements)
    modes = load_failure_modes(repo / FAILURE_ANALYSIS.relative_to(REPO))
    check_failure_modes(requirements, modes)
    check_documents(repo, modes)
    return requirements


def command_render(arguments: argparse.Namespace) -> int:
    text = render(load_checked(REPO))
    long_cells = long_cell_errors(RENDERED.name, text)
    if long_cells:
        raise InputError("\n".join(long_cells))
    if not arguments.verify:
        RENDERED.write_text(text, encoding="utf-8")
        return 0
    current = RENDERED.read_text(encoding="utf-8") if RENDERED.is_file() else ""
    if current != text:
        print(
            "docs/traceability.md differs from docs/traceability.toml; "
            "run: scripts/traceability.py render",
            file=sys.stderr,
        )
        return 1
    return 0


def command_report(arguments: argparse.Namespace) -> int:
    requirements = load_checked(REPO)
    results = Results()
    for path in arguments.nextest_junit:
        read_nextest_junit(Path(path), results)
    if arguments.gtest_xml is not None:
        read_gtest_xml(Path(arguments.gtest_xml), results)
    for argument in arguments.run:
        read_run(argument, results)
    if arguments.coverage is not None:
        read_coverage(Path(arguments.coverage), results)
    if arguments.branch_coverage is not None:
        read_branches(Path(arguments.branch_coverage), results)

    text, open_count, regressions = build_report(REPO, requirements, results)
    Path(arguments.output).write_text(text, encoding="utf-8")
    verified = len(requirements) - open_count
    print(f"{arguments.output}: {verified} of {len(requirements)} requirements verified")
    return exit_status(open_count, regressions, results)


def exit_status(open_count: int, regressions: int, results: Results) -> int:
    """The report's exit status. A measurement run whose limits failed changes nothing:
    it ran on no reference platform; one that failed to run is a failure, as is a failed
    run of GATING_RUNS."""
    failed_gate = any(results.runs.get(name) is False for name in GATING_RUNS)
    if regressions > 0 or failed_gate or "fail" in results.measurements.values():
        return 1
    if open_count > 0:
        return EXIT_ONLY_KNOWN_GAPS
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    render_parser = commands.add_parser("render")
    render_parser.add_argument("--verify", action="store_true")
    report_parser = commands.add_parser("report")
    report_parser.add_argument("--output", required=True)
    report_parser.add_argument("--nextest-junit", action="append", default=[])
    report_parser.add_argument("--gtest-xml")
    report_parser.add_argument("--run", action="append", default=[])
    report_parser.add_argument("--coverage")
    report_parser.add_argument("--branch-coverage")
    uncovered_parser = commands.add_parser("uncovered")
    uncovered_parser.add_argument("cobertura")
    arguments = parser.parse_args()

    try:
        if arguments.command == "render":
            return command_render(arguments)
        if arguments.command == "uncovered":
            return command_uncovered(arguments)
        return command_report(arguments)
    except InputError as error:
        print(error, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
