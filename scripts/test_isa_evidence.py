#!/usr/bin/env python3
"""Tests of scripts/isa-evidence.py. Run: python3 -I scripts/test_isa_evidence.py

The pure parts only: the `unsafe` scan, the style list of allowed places, the comparison of
the dependency list, and the issue references of the open-item sections.
"""

from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("isa_evidence", HERE / "isa-evidence.py")
if SPEC is None or SPEC.loader is None:
    raise ImportError("scripts/isa-evidence.py")
isa = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(isa)

SOURCE = """\
/// Reads a byte.
///
/// # Safety
/// `p` is valid.
pub unsafe fn read(p: *const u8) -> u8 {
    // SAFETY: the caller keeps `p` valid.
    unsafe { *p }
}

fn bare(p: *const u8) -> u8 {
    let text = "unsafe { not code }"; // unsafe { nor this }
    unsafe { *p }
}

fn spread(p: *const u8) -> u8 {
    // SAFETY: valid for the whole statement.
    let value = f(
        1,
        unsafe { *p },
    );
    value
}

// SAFETY: no interior state.
unsafe impl Send for Handle {}

#[cfg(test)]
mod tests {
    fn quiet() {
        unsafe { call() }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn exported() {}
"""

STYLE = """\
- **`unsafe` lives in few places:** only in `hypha_ffi` (the C boundary), the module
  `hypha_wire/src/crc32c/{aarch64,x86_64}.rs`, and `std::env::set_var`. This list is the
  one other documents link to. `hypha_node` forbids it.
"""

TREE = """\
hypha_ffi v0.3.0 (/work/crates/hypha_ffi)
hypha_sys v0.3.0 (/work/crates/hypha_sys)
hypha_sys v0.3.0 (/work/crates/hypha_sys) (*)
libc v0.2.189
toml v0.9.12+spec-1.1.0
winnow v0.7.15
winnow v1.0.4
"""

DEPENDENCY_DOC = """\
## 2. The parts

| Part | Crates | Phase | Role |
|---|---|---|---|
| hypha | `hypha_ffi`, `hypha_sys` | Both | The item |
| Calls | `libc` 0.2.189 | Both | Kernel |
| Parameters | `toml` 0.9.12 with `winnow` 0.7.15 and 1.0.4 | Start-up | Parse |
| Runtime | `core`, `alloc`, `std` | Both | Language |

## 3. Next

| x | `unrelated` |
"""

OPEN_ITEMS = """\
## 5. Open items

| O-1 | Needs #12 (closed). | FM-1 |
| O-2 | See #13 and #20; also [a](x.md#anchor) and &#39; | FM-2 |

## 6. Other

| O-3 | #99 | FM-3 |
"""


def uses(source: str = SOURCE) -> list[dict[str, object]]:
    return isa.unsafe_uses(Path("crates/alpha/src/lib.rs"), source)


class UnsafeScan(unittest.TestCase):
    def test_finds_each_use_and_its_safety_comment(self) -> None:
        found = [(use["line"], use["kind"], use["safety"]) for use in uses()]
        self.assertEqual(
            found,
            [
                (5, "fn", True),
                (7, "block", True),
                (12, "block", False),
                (19, "block", True),
                (25, "impl", True),
            ],
        )

    def test_names_the_enclosing_function(self) -> None:
        self.assertEqual([use["symbol"] for use in uses()][:3], ["read", "read", "bare"])

    def test_leaves_out_test_code_and_test_files(self) -> None:
        self.assertEqual(uses("#![cfg(test)]\nfn f() { unsafe { g() } }\n"), [])
        for name in ("tests.rs", "net_tests.rs", "fault_tests/a.rs"):
            self.assertEqual(isa.unsafe_uses(Path("crates/a/src") / name, SOURCE), [])

    def test_leaves_out_the_crates_only_tests_use(self) -> None:
        self.assertTrue(isa.test_only_crate("hypha_testkit/src/env.rs"))
        self.assertTrue(isa.test_only_crate("hypha_testing_mcap/src/ffi.rs"))
        self.assertFalse(isa.test_only_crate("hypha_ffi/src/lib.rs"))
        self.assertFalse(isa.test_only_crate("hypha_testkit_extra/src/lib.rs"))

    def test_comment_must_be_the_block_directly_above(self) -> None:
        source = "fn f() {\n    // SAFETY: stale.\n    let a = 1;\n    unsafe { g() }\n}\n"
        self.assertFalse(uses(source)[0]["safety"])

    def test_allowed_places_come_from_the_style_list(self) -> None:
        with tempfile.TemporaryDirectory() as holder:
            crates = Path(holder)
            for name in ("hypha_ffi", "hypha_wire", "hypha_node"):
                (crates / name).mkdir()
            places = isa.allowed_unsafe_places(STYLE, crates)
        self.assertEqual(
            places,
            ["hypha_ffi", "hypha_wire/src/crc32c/aarch64.rs", "hypha_wire/src/crc32c/x86_64.rs"],
        )
        self.assertTrue(isa.in_allowed_place("hypha_ffi/src/a.rs", places))
        self.assertTrue(isa.in_allowed_place("hypha_wire/src/crc32c/x86_64.rs", places))
        self.assertFalse(isa.in_allowed_place("hypha_wire/src/lib.rs", places))
        self.assertFalse(isa.in_allowed_place("hypha_ffi_extra/src/a.rs", places))


class Qualification(unittest.TestCase):
    HEAD = "a" * 40

    def check(self, report: str | None, coverage: bool = True) -> dict[str, object]:
        with tempfile.TemporaryDirectory() as holder:
            root = Path(holder)
            (root / "target" / "qualification").mkdir(parents=True)
            (root / "coverage").mkdir()
            if report is not None:
                (root / "target" / "qualification" / "report.md").write_text(report)
            if coverage:
                for name in isa.COVERAGE_FILES:
                    (root / name).write_text("")
            saved = isa.REPO, isa.QUALIFICATION, isa.run
            isa.REPO, isa.QUALIFICATION = root, root / "target" / "qualification"
            isa.run = lambda command: (0, self.HEAD)
            try:
                return isa.check_qualification()
            finally:
                isa.REPO, isa.QUALIFICATION, isa.run = saved

    def report(self, vehicle: str | None) -> str:
        lines = [f"| Commit | {self.HEAD} |", "| Run | Result |", "|---|---|", "| check | pass |"]
        if vehicle is not None:
            lines.append(f"| vehicle | {vehicle} |")
        return "\n".join(lines) + "\n"

    def test_no_report_is_missing(self) -> None:
        self.assertEqual(self.check(None)["status"], "missing")

    def test_a_report_without_a_passed_vehicle_run_fails(self) -> None:
        for vehicle in (None, "FAIL", "not run"):
            self.assertEqual(self.check(self.report(vehicle))["status"], "fail", vehicle)

    def test_a_report_with_a_passed_vehicle_run_passes(self) -> None:
        self.assertEqual(self.check(self.report("pass"))["status"], "pass")

    def test_coverage_files_still_missing_after_the_vehicle_run(self) -> None:
        self.assertEqual(self.check(self.report("pass"), coverage=False)["status"], "missing")
        self.assertEqual(self.check(self.report(None), coverage=False)["status"], "fail")


class Dependencies(unittest.TestCase):
    def test_parses_the_tree_and_the_table(self) -> None:
        live = isa.live_crates(TREE)
        self.assertEqual(live["toml"], {"0.9.12"})
        self.assertEqual(live["winnow"], {"0.7.15", "1.0.4"})
        self.assertEqual(live["hypha_sys"], set())
        doc = isa.documented_crates(DEPENDENCY_DOC)
        self.assertEqual(sorted(doc), ["hypha_ffi", "hypha_sys", "libc", "toml", "winnow"])
        self.assertEqual(doc["winnow"], {"0.7.15", "1.0.4"})

    def test_matching_lists_have_no_difference(self) -> None:
        live, doc = isa.live_crates(TREE), isa.documented_crates(DEPENDENCY_DOC)
        self.assertEqual(isa.dependency_diff(live, doc), [])

    def test_names_each_difference(self) -> None:
        live = isa.live_crates(TREE + "extra v1.0.0\n")
        doc = isa.documented_crates(DEPENDENCY_DOC.replace("0.2.189", "0.2.1"))
        doc["gone"] = set()
        diff = isa.dependency_diff(live, doc)
        self.assertEqual(len(diff), 3)
        self.assertIn("extra: in cargo tree, not in dependency-assessment.md §2", diff)
        self.assertIn("gone: in dependency-assessment.md §2, not in cargo tree", diff)
        self.assertTrue(any(line.startswith("libc: documented ['0.2.1']") for line in diff))


class IssueReferences(unittest.TestCase):
    def test_reads_only_the_named_sections(self) -> None:
        found = isa.open_item_references("failure-analysis.md", OPEN_ITEMS, ("Open items",))
        self.assertEqual(
            found, [("docs/failure-analysis.md:4", 13), ("docs/failure-analysis.md:4", 20)]
        )

    def test_flags_closed_and_unknown_issues(self) -> None:
        references = [("docs/a.md:1", 13), ("docs/a.md:2", 20), ("docs/a.md:3", 77)]
        states = {13: "CLOSED", 20: "OPEN"}
        self.assertEqual(isa.closed_references(references, states), ["docs/a.md:1: #13 is CLOSED"])


if __name__ == "__main__":
    unittest.main()
