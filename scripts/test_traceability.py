#!/usr/bin/env python3
"""Tests of scripts/traceability.py. Run: python3 -I scripts/test_traceability.py

Each test builds a small repository tree in a temporary directory: a specification,
a traceability source, one Rust crate with a test binary and one gtest source file.
"""

from __future__ import annotations

import os
import sys
import tempfile
import unittest
from unittest import mock
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import traceability  # noqa: E402

SPECIFICATION = """\
| ID | Requirement | Priority | Verify |
|---|---|---|---|
| **FSR-01** | The software **shall** send. | SR | T |
| **NFR-01** | One library. | Architecture | Reliability | I |
"""

SOURCE = """\
[[requirement]]
id = "FSR-01"
failure_modes = ["FM-01"]
tests = ["alpha/sends", "cxx:test_send"]

[[requirement]]
id = "NFR-01"
evidence = "Inspection: one library"
"""

FAILURE_ANALYSIS = """\
| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-01 | Corruption | Fault | Refused and counted. | `alpha/sends` | C | |
| FM-02 | Insertion | Peer | Accepted. | — | U | AoU-01 |
"""

SAFETY_MANUAL = """\
## 6. Reaction to detected faults

| Fault | Failure modes |
|---|---|
| A frame is wrong | FM-01 |

## 7. Assumptions of use
"""

UNIT_TESTS = """\
#[cfg(test)]
mod tests {
    #[test]
    fn unit() {}

    fn helper() {}
}
"""

GTEST_FILE = """\
TEST(Send, DeliversOneSample) {}
TEST_F(SendFixture, RefusesAFullPool) {}
"""

NEXTEST_JUNIT = """\
<testsuites>
  <testsuite name="alpha">
    <testcase name="send::tests::unit"/>
  </testsuite>
  <testsuite name="alpha::sends">
    <testcase name="one"/>
    <testcase name="two">{failure}</testcase>
    <testcase name="three"><skipped/></testcase>
  </testsuite>
  <testsuite name="alpha::sends_more">
    <testcase name="other"/>
  </testsuite>
  <testsuite name="alphabet::sends">
    <testcase name="foreign"/>
  </testsuite>
</testsuites>
"""

GTEST_XML = """\
<testsuites>
  <testsuite name="Send">
    <testcase name="DeliversOneSample" status="run" result="completed"/>
    <testcase name="Disabled" status="notrun" result="suppressed"/>
  </testsuite>
  <testsuite name="SendFixture">
    <testcase name="RefusesAFullPool" status="run" result="completed">{failure}</testcase>
  </testsuite>
</testsuites>
"""


COBERTURA = """\
<coverage><packages><package name="crates.alpha.src"><classes>
  <class filename="crates/alpha/src/lib.rs"><methods><method><lines>
    <line number="1" hits="4"/></lines></method></methods>
    <lines><line number="1" hits="4"/><line number="2" hits="0"/></lines></class>
  <class filename="crates/alpha/src/send.rs"><lines><line number="1" hits="1" branch="true"
    condition-coverage="50% (1/2)"/></lines></class>
  <class filename="crates/gamma/src/lib.rs"><lines><line number="1" hits="0"/></lines></class>
  <class filename="crates/alpha/tests/sends.rs"><lines><line number="1" hits="0"/></lines></class>
</classes></package></packages></coverage>
"""


class Tree:
    """A repository tree in a temporary directory."""

    def __init__(self, case: unittest.TestCase, source: str = SOURCE) -> None:
        self.holder = tempfile.TemporaryDirectory()
        case.addCleanup(self.holder.cleanup)
        self.root = Path(self.holder.name)
        self.write("docs/requirements-specification.md", SPECIFICATION)
        self.write("docs/traceability.toml", source)
        for name in traceability.SAFETY_DOCUMENTS:
            if not (self.root / "docs" / name).exists():
                self.write(f"docs/{name}", "")
        self.write("docs/failure-analysis.md", FAILURE_ANALYSIS)
        self.write("docs/safety-manual.md", SAFETY_MANUAL)
        self.write("crates/alpha/Cargo.toml", "")
        self.write("crates/alpha/tests/sends.rs", "")
        self.write("crates/alpha/src/send.rs", UNIT_TESTS)
        self.write("crates/hypha-cxx/test/test_send.cpp", GTEST_FILE)
        self.write("crates/hypha-cxx/test/send_peer.cpp", "int main() {}\n")
        (self.root / "crates/hypha-cxx/base/test").mkdir(parents=True)

    def write(self, relative: str, text: str) -> Path:
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def results(self, rust_failure: str = "", gtest_failure: str = "") -> traceability.Results:
        results = traceability.Results()
        junit = self.write("junit.xml", NEXTEST_JUNIT.format(failure=rust_failure))
        traceability.read_nextest_junit(junit, results)
        self.write("gtest-xml/shard.xml", GTEST_XML.format(failure=gtest_failure))
        traceability.read_gtest_xml(self.root / "gtest-xml", results)
        return results

    def statuses(self, results: traceability.Results) -> dict[str, str]:
        statuses: dict[str, str] = {}
        for requirement in traceability.load_checked(self.root):
            counts = [
                traceability.reference_count(self.root, reference, results)
                for reference in requirement.tests
            ]
            statuses[requirement.id] = traceability.requirement_status(requirement, counts)
        return statuses


class SourceChecks(unittest.TestCase):
    def refused(self, source: str) -> str:
        tree = Tree(self, source)
        with self.assertRaises(traceability.InputError) as raised:
            traceability.load_checked(tree.root)
        return str(raised.exception)

    def test_a_valid_source_loads_with_the_methods_of_the_specification(self) -> None:
        tree = Tree(self)
        requirements = traceability.load_checked(tree.root)
        self.assertEqual([r.id for r in requirements], ["FSR-01", "NFR-01"])
        self.assertEqual(requirements[0].methods, ["T"])
        self.assertEqual(requirements[1].methods, ["I"])

    def test_a_requirement_without_an_entry_is_refused(self) -> None:
        message = self.refused('[[requirement]]\nid = "FSR-01"\ntests = ["alpha/sends"]\n')
        self.assertIn("NFR-01 has no entry", message)

    def test_an_entry_for_no_requirement_is_refused(self) -> None:
        message = self.refused(SOURCE + '\n[[requirement]]\nid = "FSR-99"\n')
        self.assertIn("FSR-99 is not a requirement", message)

    def test_a_second_entry_of_one_requirement_is_refused(self) -> None:
        message = self.refused(SOURCE + '\n[[requirement]]\nid = "NFR-01"\n')
        self.assertIn("NFR-01 has two entries", message)

    def test_a_safety_requirement_without_a_failure_mode_is_refused(self) -> None:
        source = SOURCE.replace('failure_modes = ["FM-01"]\n', "")
        self.assertIn("FSR-01: class SR names no failure mode", self.refused(source))

    def test_a_failure_mode_on_a_requirement_of_another_class_is_refused(self) -> None:
        source = SOURCE.replace('id = "NFR-01"\n', 'id = "NFR-01"\nfailure_modes = ["FM-02"]\n')
        self.assertIn(
            "NFR-01: failure modes on a requirement not of class SR", self.refused(source)
        )

    def test_a_failure_mode_the_analysis_does_not_list_is_refused(self) -> None:
        source = SOURCE.replace('["FM-01"]', '["FM-01", "FM-09"]')
        self.assertIn("FSR-01: FM-09 is not in failure-analysis.md", self.refused(source))

    def test_a_class_u_failure_mode_without_an_assumption_of_use_is_refused(self) -> None:
        for covered in ("", "Open item O-1"):
            tree = Tree(self)
            tree.write(
                "docs/failure-analysis.md",
                FAILURE_ANALYSIS.replace("| U | AoU-01 |", f"| U | {covered} |"),
            )
            with self.assertRaises(traceability.InputError) as raised:
                traceability.load_checked(tree.root)
            self.assertIn("FM-02 (class U) cites no assumption of use", str(raised.exception))

    def test_a_contained_failure_mode_without_a_safety_requirement_is_refused(self) -> None:
        source = SOURCE.replace('["FM-01"]', '["FM-02"]')
        message = self.refused(source)
        self.assertIn("FM-01 (class C) has no requirement of class SR", message)
        self.assertNotIn("FM-02 (class U)", message)

    def test_a_document_that_an_assessor_cannot_follow_is_refused(self) -> None:
        plan, manual = "docs/safety-plan.md", "docs/safety-manual.md"
        long_cell = " ".join(["word"] * 61)
        for path, text, message in (
            (manual, SAFETY_MANUAL.replace("FM-01", "—"), "§6 does not name FM-01"),
            (manual, SAFETY_MANUAL.replace("FM-01", "FM-01, FM-02"), "§6 names FM-02, which"),
            (manual, "## 7. Assumptions of use\n", "no section 6"),
            (plan, "`unit:alpha::send::tests::gone`", "no #[test] fn 'gone'"),
            (plan, "`cxx:test_gone`", "no gtest source file of that name"),
            (plan, "`a_test_that_is_gone`", "no function 'a_test_that_is_gone'"),
            (plan, f"| A | {long_cell} |", "safety-plan.md:1: a table cell of 61 words"),
        ):
            with self.subTest(message):
                tree = Tree(self)
                tree.write(path, text)
                with self.assertRaises(traceability.InputError) as raised:
                    traceability.load_checked(tree.root)
                self.assertIn(message, str(raised.exception))

    def test_a_range_a_known_test_and_a_cell_at_the_limit_are_accepted(self) -> None:
        tree = Tree(self)
        tree.write("docs/safety-manual.md", SAFETY_MANUAL.replace("FM-01", "FM-01 to FM-01"))
        cell = " ".join(["word"] * 60)
        tree.write("docs/safety-plan.md", f"`unit:alpha::send::tests::unit`\n| A | {cell} |\n")
        self.assertEqual(len(traceability.load_checked(tree.root)), 2)

    def test_an_unknown_key_is_refused(self) -> None:
        message = self.refused(SOURCE + 'note = "x"\n')
        self.assertIn("unknown key 'note'", message)

    def test_a_reference_to_a_missing_rust_binary_is_refused(self) -> None:
        message = self.refused(SOURCE.replace("alpha/sends", "alpha/gone"))
        self.assertIn("FSR-01: 'alpha/gone': no test binary 'gone'", message)

    def test_a_reference_to_a_missing_crate_is_refused(self) -> None:
        message = self.refused(SOURCE.replace("alpha/sends", "beta/sends"))
        self.assertIn("no crate 'beta'", message)

    def test_a_reference_to_a_missing_gtest_file_is_refused(self) -> None:
        message = self.refused(SOURCE.replace("cxx:test_send", "cxx:test_gone"))
        self.assertIn("no gtest source file", message)

    def test_a_reference_to_a_file_without_a_gtest_suite_is_refused(self) -> None:
        message = self.refused(SOURCE.replace("cxx:test_send", "cxx:send_peer"))
        self.assertIn("declares no gtest suite", message)

    def test_a_unit_reference_names_a_test_function_of_its_module(self) -> None:
        tree = Tree(self, SOURCE.replace("cxx:test_send", "unit:alpha::send::tests::unit"))
        self.assertEqual(len(traceability.load_checked(tree.root)), 2)
        for reference, error in (
            ("unit:alpha::send::tests::gone", "no #[test] fn 'gone' in module 'send::tests'"),
            ("unit:alpha::send::tests::helper", "no #[test] fn 'helper'"),
            ("unit:alpha::other::tests::unit", "no #[test] fn 'unit' in module 'other::tests'"),
            ("unit:alpha::send::inner::unit", "no #[test] fn 'unit'"),
            ("unit:beta::send::tests::unit", "no crate 'beta'"),
            ("unit:alpha", "not of the form unit:<crate>::<module path>::<test>"),
        ):
            with self.subTest(reference):
                self.assertIn(error, self.refused(SOURCE.replace("cxx:test_send", reference)))

    def test_an_unknown_run_is_refused(self) -> None:
        message = self.refused(SOURCE.replace("cxx:test_send", "run:lint"))
        self.assertIn("unknown run 'lint'", message)

    def test_a_measurement_run_is_refused_as_a_reference(self) -> None:
        for name in ("rated_load", "overload", "overload_latency"):
            message = self.refused(SOURCE.replace("cxx:test_send", f"run:{name}"))
            self.assertIn(f"'{name}' is a measurement and verifies no requirement", message)


class Rendering(unittest.TestCase):
    def test_the_document_has_one_row_per_requirement_under_its_section(self) -> None:
        tree = Tree(self)
        text = traceability.render(traceability.load_checked(tree.root))
        functional, non_functional = text.split("## Non-functional requirements")
        self.assertIn("| FSR-01 | FM-01 | `alpha/sends`, `cxx:test_send` |  |", functional)
        self.assertIn("| NFR-01 |  | Inspection: one library |  |", non_functional)

    def test_a_requirement_with_no_evidence_reads_none(self) -> None:
        source = SOURCE.replace('evidence = "Inspection: one library"', 'gap = "Open."')
        tree = Tree(self, source)
        text = traceability.render(traceability.load_checked(tree.root))
        self.assertIn("| NFR-01 |  | None | Open. |", text)


class ReferenceResults(unittest.TestCase):
    def count(self, reference: str) -> traceability.Count:
        tree = Tree(self)
        return traceability.reference_count(tree.root, reference, tree.results())

    def test_a_binary_reference_counts_that_binary_only_and_no_skipped_test(self) -> None:
        self.assertEqual(self.count("alpha/sends"), traceability.Count(2, 0))

    def test_a_crate_reference_counts_its_unit_tests_and_every_binary(self) -> None:
        self.assertEqual(self.count("alpha/*"), traceability.Count(4, 0))

    def test_a_pattern_counts_the_binaries_it_matches(self) -> None:
        self.assertEqual(self.count("alpha/sends*"), traceability.Count(3, 0))

    def test_a_unit_reference_counts_its_one_test(self) -> None:
        self.assertEqual(self.count("unit:alpha::send::tests::unit"), traceability.Count(1, 0))
        self.assertEqual(self.count("unit:alpha::send::tests::other"), traceability.Count(0, 0))

    def test_a_gtest_reference_counts_the_suites_of_its_file_that_ran(self) -> None:
        self.assertEqual(self.count("cxx:test_send"), traceability.Count(2, 0))

    def test_a_run_without_an_outcome_counts_nothing(self) -> None:
        self.assertEqual(self.count("run:miri"), traceability.Count(0, 0))

    def test_a_failed_run_counts_as_one_failure(self) -> None:
        tree = Tree(self)
        results = tree.results()
        traceability.read_run("miri=fail", results)
        count = traceability.reference_count(tree.root, "run:miri", results)
        self.assertEqual(count, traceability.Count(1, 1))

    def test_the_vehicle_run_is_a_known_run(self) -> None:
        tree = Tree(self)
        results = tree.results()
        traceability.read_run("vehicle=pass", results)
        self.assertEqual(traceability.reference_count(tree.root, "run:vehicle", results).run, 1)
        self.assertIsNone(traceability.reference_error(tree.root, "run:vehicle"))

    def test_a_malformed_run_argument_is_refused(self) -> None:
        for argument in ("miri", "miri=ok", "lint=pass", "rated_load=ok", "miri=limits-fail"):
            with self.assertRaises(traceability.InputError):
                traceability.read_run(argument, traceability.Results())

    def test_a_directory_without_gtest_results_is_refused(self) -> None:
        tree = Tree(self)
        (tree.root / "empty").mkdir()
        with self.assertRaises(traceability.InputError):
            traceability.read_gtest_xml(tree.root / "empty", traceability.Results())


class Statuses(unittest.TestCase):
    def test_every_reference_ran_and_none_failed_is_a_pass(self) -> None:
        tree = Tree(self)
        statuses = tree.statuses(tree.results())
        self.assertEqual(statuses, {"FSR-01": "pass", "NFR-01": "stated"})

    def test_a_failed_rust_test_fails_its_requirement(self) -> None:
        tree = Tree(self)
        statuses = tree.statuses(tree.results(rust_failure="<failure/>"))
        self.assertEqual(statuses["FSR-01"], "FAIL")

    def test_a_failed_gtest_case_fails_its_requirement(self) -> None:
        tree = Tree(self)
        statuses = tree.statuses(tree.results(gtest_failure="<failure/>"))
        self.assertEqual(statuses["FSR-01"], "FAIL")

    def test_a_reference_without_a_result_is_not_run(self) -> None:
        tree = Tree(self)
        results = traceability.Results()
        traceability.read_nextest_junit(
            tree.write("junit.xml", NEXTEST_JUNIT.format(failure="")), results
        )
        self.assertEqual(tree.statuses(results)["FSR-01"], "not run")

    def test_a_test_requirement_that_names_no_test_has_no_test(self) -> None:
        source = SOURCE.replace('tests = ["alpha/sends", "cxx:test_send"]', 'evidence = "By hand"')
        tree = Tree(self, source)
        self.assertEqual(tree.statuses(tree.results())["FSR-01"], "no test")

    def test_an_inspection_requirement_without_evidence_has_no_evidence(self) -> None:
        source = SOURCE.replace('evidence = "Inspection: one library"', "")
        tree = Tree(self, source)
        self.assertEqual(tree.statuses(tree.results())["NFR-01"], "no evidence")


class Report(unittest.TestCase):
    def test_the_report_counts_the_requirements_that_are_not_verified(self) -> None:
        tree = Tree(self)
        requirements = traceability.load_checked(tree.root)
        passed = tree.results()
        text, open_count, regressions = traceability.build_report(tree.root, requirements, passed)
        self.assertEqual((open_count, regressions), (0, 0))
        self.assertIn("| FSR-01 | SR | FM-01 | test | pass | 4 | 0 |  |", text)
        self.assertIn("- 1 safety requirements (class SR), 1 verified; not verified: none.", text)

        failed = tree.results(rust_failure="<failure/>")
        text, open_count, regressions = traceability.build_report(tree.root, requirements, failed)
        self.assertEqual((open_count, regressions), (1, 1), "a failed test is a regression")
        self.assertIn("1 not verified: FSR-01.", text)
        self.assertIn("(class SR), 0 verified; not verified: FSR-01.", text)
        self.assertIn("| FSR-01 | `alpha/sends` | 2 | 1 |", text)

    def test_a_requirement_with_no_test_yet_and_a_recorded_gap_is_open_but_no_regression(
        self,
    ) -> None:
        no_test = SOURCE.replace('tests = ["alpha/sends", "cxx:test_send"]', 'gap = "No test yet."')
        tree = Tree(self, no_test)
        requirements = traceability.load_checked(tree.root)
        _, open_count, regressions = traceability.build_report(
            tree.root, requirements, tree.results()
        )
        self.assertEqual((open_count, regressions), (1, 0))

        unexplained = SOURCE.replace('tests = ["alpha/sends", "cxx:test_send"]', "")
        tree = Tree(self, unexplained)
        requirements = traceability.load_checked(tree.root)
        _, open_count, regressions = traceability.build_report(
            tree.root, requirements, tree.results()
        )
        self.assertEqual((open_count, regressions), (1, 1), "an open requirement without a gap")

    def test_coverage_is_counted_per_crate_of_the_item(self) -> None:
        tree = Tree(self)
        requirements = traceability.load_checked(tree.root)
        results = tree.results()
        text, _, _ = traceability.build_report(tree.root, requirements, results)
        self.assertIn("Not measured: no coverage file was given.", text)

        traceability.read_coverage(tree.write("cobertura.xml", COBERTURA), results)
        with mock.patch.object(traceability, "item_crates", return_value=["alpha", "beta"]):
            text, open_count, _ = traceability.build_report(tree.root, requirements, results)
        self.assertIn("| alpha | 3 | 1 | 66.7 % | not measured |", text)
        self.assertIn("| beta | 0 | 0 | no lines | not measured |", text)
        self.assertIn("| the item | 3 | 1 | 66.7 % | not measured |", text)
        self.assertNotIn("gamma", text, "a crate outside the item")
        self.assertEqual(open_count, 0, "coverage verifies no requirement")

        traceability.read_branches(tree.write("branches.xml", COBERTURA), results)
        with mock.patch.object(traceability, "item_crates", return_value=["alpha", "beta"]):
            text, _, _ = traceability.build_report(tree.root, requirements, results)
        self.assertIn("| alpha | 3 | 1 | 66.7 % | 50.0 % (1/2) |", text)
        self.assertIn("| beta | 0 | 0 | no lines | no branches |", text)
        self.assertIn("| the item | 3 | 1 | 66.7 % | 50.0 % (1/2) |", text)

    def test_a_coverage_mark_covers_its_block_and_nothing_past_it(self) -> None:
        source = [
            "fn f() -> u8 {",  # 1
            "    match g() {",  # 2
            "        Ok(v) => v,",  # 3
            "        Err(cause) => { // COVERAGE: the kernel never refuses here",  # 4
            "            log(cause);",  # 5
            "            0",  # 6
            "        }",  # 7
            "        Err(_) => 1,",  # 8
            "    }",  # 9
            "    // COVERAGE: no caller passes zero",  # 10
            "    let x = 2;",  # 11
            "",  # 12
            "    x",  # 13
            "}",  # 14
            "#[cfg(test)]",  # 15
            "mod tests {",  # 16
            "    fn h() {}",  # 17
            "}",  # 18
            "fn after() {}",  # 19
        ]
        left_out, marks = traceability.marked_lines(source)
        self.assertEqual(marks[4], {4, 5, 6, 7}, "a trailing mark: its line and its block")
        self.assertEqual(marks[10], {10, 11, 12, 13}, "an own-line mark: up to the closing line")
        self.assertEqual(left_out - {4, 5, 6, 7, 10, 11, 12, 13}, {15, 16, 17, 18}, "a test module")
        self.assertNotIn(19, left_out)

    def test_a_mark_that_opens_a_block_covers_its_opener_and_its_closing_line(self) -> None:
        source = [
            "fn before() {}",  # 1
            "pub fn long(",  # 2
            "    first: u8,",  # 3
            ") -> u8 {",  # 4
            "    // COVERAGE: no test calls it",  # 5
            "    first",  # 6
            "}",  # 7
            "fn generic<T>(value: T) -> T",  # 8
            "where",  # 9
            "    T: Copy,",  # 10
            "{",  # 11
            "    // COVERAGE: no test calls it either",  # 12
            "    value",  # 13
            "}",  # 14
            "fn body() {",  # 15
            "    let x = 1;",  # 16
            "    {",  # 17
            "        // COVERAGE: a bare block",  # 18
            "        drop(x);",  # 19
            "    }",  # 20
            "    // COVERAGE: not the first line of a block",  # 21
            "    x;",  # 22
            "}",  # 23
        ]
        _, marks = traceability.marked_lines(source)
        self.assertEqual(marks[5], {2, 3, 4, 5, 6, 7}, "a signature over several lines")
        self.assertEqual(marks[12], {8, 9, 10, 11, 12, 13, 14}, "a where clause")
        self.assertEqual(marks[18], {17, 18, 19, 20}, "a bare block takes no statement above")
        self.assertEqual(marks[21], {21, 22}, "a mark inside a block covers nothing above")

    def test_an_unmarked_uncovered_line_and_a_stale_mark_are_named(self) -> None:
        tree = Tree(self)
        tree.write("crates/alpha/src/lib.rs", "fn a() {\n    b();\n}\n")
        tree.write("crates/alpha/src/send.rs", "// COVERAGE: never taken\nfn s() {}\n")
        cobertura = tree.write("cobertura.xml", COBERTURA)
        with mock.patch.object(traceability, "REPO", tree.root):
            unmarked, stale = traceability.uncovered_lines(cobertura, ["alpha"])
        self.assertEqual(unmarked, ["crates/alpha/src/lib.rs:2"])
        self.assertEqual(stale, ["crates/alpha/src/send.rs:1"], "a mark over lines all run")

    def test_a_mark_in_a_file_the_build_left_out_is_not_stale(self) -> None:
        tree = Tree(self)
        tree.write("crates/alpha/src/lib.rs", "fn a() {\n    b(); // COVERAGE: no peer\n}\n")
        tree.write("crates/alpha/src/send.rs", "fn s() {}\n")
        tree.write("crates/alpha/src/other_cpu.rs", "// COVERAGE: never taken\nfn o() {}\n")
        cobertura = tree.write("cobertura.xml", COBERTURA)
        with mock.patch.object(traceability, "REPO", tree.root):
            self.assertEqual(traceability.uncovered_lines(cobertura, ["alpha"]), ([], []))

    def test_a_module_declared_for_tests_alone_is_left_out(self) -> None:
        tree = Tree(self)
        tree.write("crates/alpha/src/lib.rs", "fn a() {}\n#[cfg(test)]\nmod probe;\n")
        tree.write("crates/alpha/src/probe.rs", "fn p() {\n    q();\n}\n")
        cobertura = tree.write(
            "cobertura.xml",
            '<coverage><packages><package><classes><class filename="crates/alpha/src/probe.rs">'
            '<lines><line number="2" hits="0"/></lines></class></classes></package></packages>'
            "</coverage>",
        )
        with mock.patch.object(traceability, "REPO", tree.root):
            self.assertEqual(traceability.uncovered_lines(cobertura, ["alpha"]), ([], []))

    def test_a_failed_vehicle_run_fails_the_qualification(self) -> None:
        results = traceability.Results()
        traceability.read_run("vehicle=pass", results)
        self.assertEqual(traceability.exit_status(0, 0, results), 0)
        traceability.read_run("vehicle=fail", results)
        self.assertEqual(traceability.exit_status(0, 0, results), 1)
        self.assertEqual(traceability.exit_status(1, 0, results), 1)

    def test_a_measurement_whose_limits_failed_changes_no_exit_status(self) -> None:
        for outcome in ("pass", "limits-fail"):
            results = traceability.Results()
            traceability.read_run(f"rated_load={outcome}", results)
            self.assertEqual(traceability.exit_status(0, 0, results), 0, outcome)
            self.assertEqual(
                traceability.exit_status(1, 0, results), traceability.EXIT_ONLY_KNOWN_GAPS
            )

    def test_a_measurement_that_failed_to_run_fails_the_report(self) -> None:
        results = traceability.Results()
        traceability.read_run("rated_load=fail", results)
        self.assertEqual(traceability.exit_status(0, 0, results), 1)
        self.assertEqual(traceability.exit_status(1, 0, results), 1)

    def test_the_overload_measurement_says_what_it_waits_for(self) -> None:
        tree = Tree(self)
        requirements = traceability.load_checked(tree.root)
        results = tree.results()
        traceability.read_run("overload=limits-fail", results)
        text, _, _ = traceability.build_report(tree.root, requirements, results)
        note = "not evidence until a Linux run confirms its limits (NFR-05)"
        self.assertIn(f"| overload | limits FAIL, {note} |", text)
        self.assertIn("| overload_latency | not run, on a development host", text)
        self.assertEqual(traceability.exit_status(0, 0, results), 0)

    def test_the_runs_table_marks_the_measurement_as_taken_on_a_development_host(self) -> None:
        tree = Tree(self)
        requirements = traceability.load_checked(tree.root)
        note = "on a development host: no reference platform is defined"
        expected = {
            "pass": "limits pass",
            "limits-fail": "limits FAIL",
            "fail": "run FAIL",
            None: "not run",
        }
        for outcome, shown in expected.items():
            results = tree.results()
            if outcome is not None:
                traceability.read_run(f"rated_load={outcome}", results)
            text, _, _ = traceability.build_report(tree.root, requirements, results)
            self.assertIn(f"| rated_load | {shown}, {note} |", text)

    def test_the_report_names_the_builder_image_by_its_content_digest(self) -> None:
        image = {"HYPHA_BUILDER_IMAGE": "hypha-builder:ci", "HYPHA_BUILDER_IMAGE_ID": "sha256:ab12"}
        with mock.patch.dict(os.environ, image):
            rows = dict(traceability.environment_rows())
        self.assertEqual(rows["Builder image"], "hypha-builder:ci (sha256:ab12)")

        with mock.patch.dict(os.environ, {}, clear=True):
            rows = dict(traceability.environment_rows())
        self.assertEqual(rows["Builder image"], "none: not run through scripts/in-image.sh")


if __name__ == "__main__":
    unittest.main()
