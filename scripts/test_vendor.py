#!/usr/bin/env python3
"""Tests of scripts/vendor.py. Run: python3 -I scripts/test_vendor.py

Each test builds a small upstream directory in a temporary directory: one vendored
repository with its manifest. The vendor tests fetch from a git repository made in the
temporary directory, so nothing is downloaded.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import vendor  # noqa: E402

FILTER = "int main() {\n  int width = 1;\n  return width;\n}\n"
FILTER_EDITED = "int main() {\n  int width = 2;\n  return width;\n}\n"
LICENSE = "Apache 2.0\n"
# Fixed author and committer, and no user configuration, so the fixture commits are the same.
GIT_ENVIRONMENT = {
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_AUTHOR_NAME": "vendor test",
    "GIT_AUTHOR_EMAIL": "vendor@test.invalid",
    "GIT_AUTHOR_DATE": "2026-01-01T00:00:00Z",
    "GIT_COMMITTER_NAME": "vendor test",
    "GIT_COMMITTER_EMAIL": "vendor@test.invalid",
    "GIT_COMMITTER_DATE": "2026-01-01T00:00:00Z",
}


def git(repository: Path, *arguments: str) -> str:
    return subprocess.run(  # noqa: S603
        ["git", "-C", str(repository), *arguments],  # noqa: S607
        capture_output=True,
        text=True,
        check=True,
        env={**os.environ, **GIT_ENVIRONMENT},
    ).stdout.strip()


class VendorTest(unittest.TestCase):
    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        self.root = self.scratch / "sdk"
        self.repository = self.root / "upstream" / "demo"
        self.package = self.repository / "pkg"
        (self.package / "src").mkdir(parents=True)
        (self.package / "src" / "filter.cpp").write_text(FILTER)
        (self.repository / "LICENSE").write_text(LICENSE)
        (self.repository / "README.md").write_text("# demo (vendored)\n")
        self.write_manifest()

    def write_manifest(self, commit: str = "0" * 40, url: str = "https://example.invalid") -> None:
        files = {
            name: vendor.sha256(self.repository / name)
            for name in ("LICENSE", "pkg/src/filter.cpp")
        }
        manifest = vendor.Manifest(url=url, commit=commit, ref="1.0.0", files=files)
        (self.repository / "vendor.toml").write_text(vendor.render_manifest(manifest))

    def make_upstream(self) -> tuple[Path, str]:
        """A git repository holding the vendored files at their upstream paths."""
        origin = self.scratch / "origin"
        (origin / "pkg" / "src").mkdir(parents=True)
        (origin / "pkg" / "src" / "filter.cpp").write_text(FILTER)
        (origin / "pkg" / "src" / "extra.cpp").write_text("// not vendored\n")
        (origin / "LICENSE").write_text(LICENSE)
        git(origin, "init", "--quiet")
        git(origin, "add", ".")
        git(origin, "commit", "--quiet", "-m", "upstream")
        # GitHub and GitLab serve a commit by its id; a local repository does on request.
        git(origin, "config", "uploadpack.allowAnySHA1InWant", "true")
        return origin, git(origin, "rev-parse", "HEAD")

    def test_verify_accepts_files_that_match_their_manifest(self) -> None:
        self.assertEqual(vendor.verify_sdk(self.root / "upstream"), [])

    def test_verify_refuses_a_changed_vendored_file(self) -> None:
        (self.package / "src" / "filter.cpp").write_text(FILTER_EDITED)
        self.assertEqual(
            vendor.verify_sdk(self.root / "upstream"),
            ["demo/pkg/src/filter.cpp: differs from its SHA-256 in vendor.toml"],
        )

    def test_verify_refuses_a_missing_and_an_unlisted_file(self) -> None:
        (self.repository / "LICENSE").unlink()
        (self.package / "src" / "extra.cpp").write_text("// extra\n")
        (self.package / ".DS_Store").write_text("ignored\n")
        self.assertEqual(
            vendor.verify_sdk(self.root / "upstream"),
            ["demo/LICENSE: listed, missing", "demo/pkg/src/extra.cpp: not listed in vendor.toml"],
        )

    def test_a_root_places_the_files_among_others_and_checks_only_those_it_lists(self) -> None:
        origin, commit = self.make_upstream()
        placed = self.scratch / "placed"
        (placed / "defs").mkdir(parents=True)
        (placed / "defs" / "other.msg").write_text("not vendored\n")
        directory = placed / "upstream" / "demo"
        directory.mkdir(parents=True)
        manifest = vendor.Manifest(
            url=str(origin),
            commit=commit,
            root="../../defs",
            renamed={"Filter.cpp": "pkg/src/filter.cpp"},
            files={"Filter.cpp": "0" * 64},
        )
        (directory / "vendor.toml").write_text(vendor.render_manifest(manifest))
        vendor.vendor(directory, [], None)
        self.assertEqual((placed / "defs" / "Filter.cpp").read_text(), FILTER)
        self.assertEqual(vendor.load_manifest(directory / "vendor.toml").root, "../../defs")
        self.assertEqual(vendor.verify_repository(directory), [])
        (placed / "defs" / "Filter.cpp").write_text(FILTER_EDITED)
        self.assertEqual(
            vendor.verify_repository(directory),
            ["demo/Filter.cpp: differs from its SHA-256 in vendor.toml"],
        )

    def test_verify_refuses_a_repository_without_a_manifest(self) -> None:
        (self.root / "upstream" / "other").mkdir()
        self.assertEqual(vendor.verify_sdk(self.root / "upstream"), ["other: no vendor.toml"])

    def test_load_manifest_refuses_a_short_commit_and_an_unknown_key(self) -> None:
        manifest = self.repository / "vendor.toml"
        text = manifest.read_text()
        manifest.write_text(text.replace("0" * 40, "0" * 7))
        with self.assertRaisesRegex(vendor.VendorError, "not a full 40-digit commit id"):
            vendor.load_manifest(manifest)
        manifest.write_text('tag = "1.0.0"\n' + text)
        with self.assertRaisesRegex(vendor.VendorError, r"unknown keys \['tag'\]"):
            vendor.load_manifest(manifest)

    def test_vendor_reproduces_the_tree_from_its_manifest(self) -> None:
        origin, commit = self.make_upstream()
        self.write_manifest(commit=commit, url=str(origin))
        shutil.rmtree(self.package)
        (self.repository / "LICENSE").unlink()
        manifest = vendor.vendor(self.repository, [], None)
        self.assertEqual(sorted(manifest.files), ["LICENSE", "pkg/src/filter.cpp"])
        self.assertEqual((self.package / "src" / "filter.cpp").read_text(), FILTER)
        self.assertEqual(vendor.verify_sdk(self.root / "upstream"), [])

    def test_vendor_adds_a_directory_and_rewrites_the_hashes(self) -> None:
        origin, commit = self.make_upstream()
        self.write_manifest(commit=commit, url="https://example.invalid/unreachable")
        (self.package / "src" / "filter.cpp").write_text(FILTER_EDITED)
        vendor.vendor(self.repository, ["pkg/src/"], str(origin))
        manifest = vendor.load_manifest(self.repository / "vendor.toml")
        self.assertEqual(
            sorted(manifest.files), ["LICENSE", "pkg/src/extra.cpp", "pkg/src/filter.cpp"]
        )
        self.assertEqual((self.package / "src" / "filter.cpp").read_text(), FILTER)
        self.assertEqual(vendor.verify_sdk(self.root / "upstream"), [])

    def test_vendor_refuses_a_path_missing_at_the_commit(self) -> None:
        origin, commit = self.make_upstream()
        self.write_manifest(commit=commit, url=str(origin))
        with self.assertRaisesRegex(vendor.VendorError, "no file at"):
            vendor.vendor(self.repository, ["pkg/missing"], None)

    def test_verify_sdk_checks_the_sdk_upstream_directory(self) -> None:
        sdk = self.scratch / "sdk-upstream"
        self.assertEqual(vendor.verify_sdk(sdk), [])
        shutil.copytree(self.repository, sdk / "demo")
        self.assertEqual(vendor.verify_sdk(sdk), [])
        (sdk / "demo" / "pkg" / "src" / "filter.cpp").write_text(FILTER_EDITED)
        self.assertEqual(
            vendor.verify_sdk(sdk),
            ["demo/pkg/src/filter.cpp: differs from its SHA-256 in vendor.toml"],
        )


if __name__ == "__main__":
    unittest.main()
