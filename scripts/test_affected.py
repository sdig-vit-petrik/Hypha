#!/usr/bin/env python3
"""Tests of scripts/affected.py. Run: python3 -I scripts/test_affected.py

Each case is a changed path and the commands its plan must hold (and must not).
The workspace is a fixed table, so no case depends on cargo metadata.
"""

from __future__ import annotations

import io
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import affected

WORKSPACE = {
    "crates/hypha_core": {"name": "hypha_core", "deps": set()},
    "crates/hypha_node": {"name": "hypha_node", "deps": {"hypha_core"}},
    "crates/hypha_ffi": {"name": "hypha_ffi", "deps": {"hypha_node", "hypha_core"}},
    "apps/hypha_gateway": {"name": "hypha_gateway", "deps": {"hypha_sdk"}},
    "apps/hypha_tools": {"name": "hypha_tools", "deps": {"hypha_sdk"}},
    "crates/hypha_shm": {"name": "hypha_shm", "deps": {"hypha_core"}},
}

CASES = [
    # (changed path, commands that must appear, commands that must not)
    (
        "crates/hypha_core/src/lib.rs",
        [
            "cargo nextest run --locked -p hypha_core",
            "cargo check --locked --all-targets -p hypha_ffi -p hypha_node",
            "cargo clippy --locked --all-targets -p hypha_core -- -D warnings",
            "./check.sh",
        ],
        ["./build.sh --tests"],
    ),
    (
        "crates/hypha_ffi/tests/argument_preamble.rs",
        ["cargo nextest run --locked -p hypha_ffi --test argument_preamble"],
        ["cargo nextest run --locked -p hypha_ffi", "cargo clippy"],
    ),
    (
        # A deleted test file is no target that could run.
        "crates/hypha_ffi/tests/a_file_that_is_gone.rs",
        ["cargo nextest run --locked -p hypha_ffi"],
        ["cargo nextest run --locked -p hypha_ffi --test a_file_that_is_gone"],
    ),
    (
        # A module of the topic-split test target tests/cycle_abi.rs.
        "crates/hypha_ffi/tests/cycle_abi/emission.rs",
        ["cargo nextest run --locked -p hypha_ffi --test cycle_abi"],
        [],
    ),
    (
        # Shared helpers reach every test target of the crate.
        "crates/hypha_ffi/tests/common/mod.rs",
        ["cargo nextest run --locked -p hypha_ffi"],
        [],
    ),
    (
        "crates/hypha_ffi/src/node.rs",
        ["./build.sh --tests", "ctest --test-dir build -R '^test_hypha' --output-on-failure"],
        [],
    ),
    (
        "crates/hypha-cxx/test/test_cycle_node.cpp",
        ["./build.sh --tests"],
        ["ctest --test-dir build -R '^test_hypha' --output-on-failure"],
    ),
    (
        "examples/scan_cycle/config/cycle.toml",
        [
            "cargo nextest run --locked -p hypha_tools --test example_configs",
            "ctest --test-dir build -R '^scan_cycle' --output-on-failure",
        ],
        [],
    ),
    ("scripts/agent-hooks/hypha_hooks.py", ["python3 -I scripts/agent-hooks/test_hooks.py"], []),
    ("scripts/traceability.py", ["python3 -I scripts/test_traceability.py"], []),
    ("docs/features.md", ["./check.sh"], ["cargo", "./build.sh", "./scripts/check-vehicle.sh"]),
    ("crates/hypha_node/src/node.rs", ["./scripts/check-vehicle.sh"], []),
    ("scripts/check-vehicle.sh", ["./scripts/check-vehicle.sh"], []),
    ("crates/hypha-cxx/src/runtime.cpp", ["./scripts/check-vehicle.sh"], []),
    ("crates/hypha-cxx/CMakeLists.txt", ["./scripts/check-vehicle.sh"], []),
    ("crates/hypha-cxx/test/test_cycle_node.cpp", [], ["./scripts/check-vehicle.sh"]),
    ("apps/hypha_tools/src/main.rs", [], ["./scripts/check-vehicle.sh"]),
    (
        "crates/hypha_shm/src/ring.rs",
        ["./scripts/loom.sh", "cargo nextest run --locked -p hypha_shm"],
        [],
    ),
    (
        "crates/hypha_shm/tests/loom.rs",
        ["./scripts/loom.sh"],
        ["cargo nextest run --locked -p hypha_shm --test loom"],
    ),
    ("crates/hypha_shm/src/layout.rs", ["./scripts/loom.sh"], []),
    ("crates/hypha_shm/src/publisher.rs", [], ["./scripts/loom.sh"]),
    ("crates/hypha_time/src/cadence.rs", ["./scripts/kani.sh"], []),
    ("crates/hypha_wire/src/crc32c.rs", [], ["./scripts/kani.sh"]),
    ("crates/hypha-cxx/src/report.cpp", ["./build.sh --tests", "./scripts/clang-tidy.sh"], []),
    ("crates/hypha-cxx/.clang-tidy", ["./scripts/clang-tidy.sh"], []),
    # Files every build reads run the whole test.sh, and not the steps it covers.
    ("Cargo.lock", ["./test.sh", "./check.sh"], ["cargo nextest", "./build.sh --tests"]),
    ("rust-toolchain.toml", ["./test.sh"], []),
    ("docker/Dockerfile", ["./test.sh"], []),
    ("CMakeLists.txt", ["./test.sh"], ["ctest"]),
    ("site/src/App.vue", ["./check.sh"], ["./test.sh", "cargo"]),
    ("crates/hypha-cxx/test/test_cycle_node.cpp", [], ["./scripts/clang-tidy.sh"]),
]


class Plans(unittest.TestCase):
    def test_each_path_gets_its_checks(self) -> None:
        for path, present, absent in CASES:
            with self.subTest(path=path):
                commands = [c for c, _ in affected.plan([path], WORKSPACE).steps]
                for command in present:
                    self.assertTrue(
                        any(c.startswith(command) for c in commands), f"{command}: {commands}"
                    )
                for command in absent:
                    self.assertFalse(any(c == command for c in commands), f"{command}: {commands}")

    def test_the_cxx_suites_are_the_ones_the_file_defines(self) -> None:
        commands = [
            c
            for c, _ in affected.plan(
                ["crates/hypha-cxx/test/test_cycle_node.cpp"], WORKSPACE
            ).steps
        ]
        gtest = next(c for c in commands if c.startswith(affected.TEST_HYPHA))
        self.assertIn("CycleNodeFixture.*", gtest)

    def test_check_sh_comes_last(self) -> None:
        commands = [c for c, _ in affected.plan(["crates/hypha_core/src/lib.rs"], WORKSPACE).steps]
        self.assertEqual(commands[-1], "./check.sh")

    def test_a_crate_run_replaces_its_test_target_runs(self) -> None:
        paths = ["crates/hypha_ffi/src/node.rs", "crates/hypha_ffi/tests/argument_preamble.rs"]
        commands = [c for c, _ in affected.plan(paths, WORKSPACE).steps]
        self.assertNotIn(
            "cargo nextest run --locked -p hypha_ffi --test argument_preamble", commands
        )

    def test_a_test_that_starts_a_cxx_peer_builds_the_cxx_first(self) -> None:
        # playback_scenarios starts its peer through the module tests/playback/mod.rs.
        for path in [
            "apps/hypha_tools/src/main.rs",
            "apps/hypha_tools/tests/playback_scenarios.rs",
            # adapter.rs starts programs of build/examples and build/apps.
            "apps/hypha_gateway/src/lib.rs",
        ]:
            with self.subTest(path=path):
                commands = [c for c, _ in affected.plan([path], WORKSPACE).steps]
                build = commands.index("./build.sh --tests")
                nextest = next(i for i, c in enumerate(commands) if c.startswith("cargo nextest"))
                self.assertLess(build, nextest, commands)
        commands = [
            c for c, _ in affected.plan(["apps/hypha_tools/tests/load_cli.rs"], WORKSPACE).steps
        ]
        self.assertNotIn("./build.sh --tests", commands)

    def test_helper_module_reading_examples_is_not_a_test_target(self) -> None:
        workspace = {
            **WORKSPACE,
            "crates/hypha_fieldbus": {"name": "hypha_fieldbus", "deps": set()},
        }
        commands = [c for c, _ in affected.plan(["examples/gateway/udp.toml"], workspace).steps]
        self.assertIn("cargo nextest run --locked -p hypha_fieldbus --test manifest", commands)
        self.assertFalse(any("--test mod" in c for c in commands), commands)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tests_dir = root / "crates" / "demo" / "tests"
            (tests_dir / "common").mkdir(parents=True)
            (tests_dir / "common" / "mod.rs").write_text("// examples/demo\n", encoding="utf-8")
            (tests_dir / "real_test.rs").write_text("// examples/demo\n", encoding="utf-8")
            with mock.patch.object(affected, "REPO", root):
                affected.git("init")
                affected.git("add", "crates/demo/tests")
                demo_ws = {"crates/demo": {"name": "demo", "deps": set()}}
                demo_cmds = [c for c, _ in affected.plan(["examples/demo/c.toml"], demo_ws).steps]
        self.assertIn("cargo nextest run --locked -p demo --test real_test", demo_cmds)
        self.assertFalse(any("--test mod" in c for c in demo_cmds), demo_cmds)


class Run(unittest.TestCase):
    """--run on a host that lacks a program: an optional tool is not run, any other fails."""

    def run_steps(self, steps: list[tuple[str, str]], missing: str) -> tuple[int, str]:
        which = lambda program: None if program == missing else f"/usr/bin/{program}"  # noqa: E731
        plan = affected.Plan()
        for command, why in steps:
            plan.add(command, why)
        out = io.StringIO()
        with (
            mock.patch.object(sys, "argv", ["affected.py", "--run", "x"]),
            mock.patch.object(affected, "members", return_value={}),
            mock.patch.object(affected, "plan", return_value=plan),
            mock.patch.object(affected.shutil, "which", which),
            mock.patch.object(affected.subprocess, "run") as run,
            redirect_stdout(out),
        ):
            run.return_value.returncode = 0
            return affected.main(), out.getvalue()

    def test_a_missing_tool(self) -> None:
        steps = [("claude plugin test scripts/claude-hud", "hud"), ("./check.sh", "style")]
        status, out = self.run_steps(steps, "claude")
        self.assertEqual(status, 0)
        self.assertIn("not run: claude is not installed here", out)
        self.assertIn("PASS · 1 checks, not run: claude plugin test scripts/claude-hud", out)
        status, out = self.run_steps([("cargo-kani --version", "kani")], "cargo-kani")
        self.assertEqual(status, 127)
        self.assertIn("FAIL in cargo-kani --version (cargo-kani is not installed)", out)


if __name__ == "__main__":
    unittest.main()
