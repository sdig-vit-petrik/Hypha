#!/usr/bin/env python3
"""The vendored upstream files of the SDK: verify them, or vendor them again.

usage: scripts/vendor.py verify
       scripts/vendor.py vendor <repository> [--add PATH]... [--from URL|DIR]

verify checks, offline, every file of <upstream>/<repository>/ against the SHA-256 of its
manifest <upstream>/<repository>/vendor.toml and refuses a file the manifest does not list,
for each upstream directory of the SDK: crates/hypha-cxx/upstream, and
crates/hypha_msgs/upstream, whose manifests name a `root`: the files sit in
crates/hypha_msgs/msg among messages of other origins, so only the listed files are checked
there. ./check.sh runs it.

vendor fetches the repository's commit (git fetch --depth 1, from the manifest's url or
from --from, a mirror or a local clone), writes every listed file and every file under
each --add path at the commit, and rewrites the manifest's hashes. A new repository
starts from a manifest holding url, commit and, when there is one, ref (its tag or
branch).

Exit status: 0 done, 1 a check failed, 2 the input is invalid.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
# The vendored files of the C++ SDK.
SDK_UPSTREAM = ROOT / "crates" / "hypha-cxx" / "upstream"
# The manifests of the definitions placed in crates/hypha_msgs/msg (their `root`); a
# repository there is named hypha_msgs/<directory> on the command line.
MSGS_UPSTREAM = ROOT / "crates" / "hypha_msgs" / "upstream"
MSGS_PREFIX = "hypha_msgs/"
MANIFEST = "vendor.toml"
README = "README.md"
# Names a file system leaves beside the vendored files; never vendored, never checked.
IGNORED_NAMES = frozenset({".DS_Store", "__pycache__"})
MANIFEST_KEYS = frozenset({"url", "ref", "commit", "root", "renamed", "files"})
COMMIT = re.compile(r"^[0-9a-f]{40}$")
SHA256 = re.compile(r"^[0-9a-f]{64}$")
EXIT_FAILED = 1
EXIT_INVALID = 2


class VendorError(Exception):
    """An invalid input: a manifest, an argument or a fetch."""


@dataclass
class Manifest:
    """upstream/<repository>/vendor.toml: where the files come from, and their hashes."""

    url: str
    commit: str
    # The tag or branch the commit was taken from; empty when none is recorded.
    ref: str = ""
    # Where the files are, relative to the manifest's directory; empty when they are in it. A
    # root is for files that sit among others the repository does not own: the manifest lists
    # the files it owns and says nothing of the rest of the directory.
    root: str = ""
    # Path here -> path upstream, for the files whose paths differ.
    renamed: dict[str, str] = field(default_factory=dict)
    # Path here -> SHA-256 of the file.
    files: dict[str, str] = field(default_factory=dict)


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _string(value: object, name: str, where: Path) -> str:
    if not isinstance(value, str) or not value:
        raise VendorError(f"{where}: {name} is not a non-empty string")
    return value


def load_manifest(path: Path) -> Manifest:
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise VendorError(f"{path}: {error}") from error
    unknown = sorted(set(data) - MANIFEST_KEYS)
    if unknown:
        raise VendorError(f"{path}: unknown keys {unknown}")
    commit = _string(data.get("commit"), "commit", path)
    if not COMMIT.match(commit):
        raise VendorError(f"{path}: commit {commit!r} is not a full 40-digit commit id")
    manifest = Manifest(
        url=_string(data.get("url"), "url", path),
        commit=commit,
        ref=_string(data["ref"], "ref", path) if "ref" in data else "",
        root=_string(data["root"], "root", path) if "root" in data else "",
    )
    if Path(manifest.root).is_absolute():
        raise VendorError(f"{path}: root {manifest.root!r} is not a relative path")
    for table in ("renamed", "files"):
        entries = data.get(table, {})
        if not isinstance(entries, dict):
            raise VendorError(f"{path}: {table} is not a table")
        for key, value in entries.items():
            _string(value, f"{table}.{key!r}", path)
            _check_relative(key, path)
        getattr(manifest, table).update(entries)
    for local, digest in manifest.files.items():
        if not SHA256.match(digest):
            raise VendorError(f"{path}: files.{local!r} is not a SHA-256")
    stray = sorted(set(manifest.renamed) - set(manifest.files))
    if stray:
        raise VendorError(f"{path}: renamed lists files that files does not: {stray}")
    return manifest


def _check_relative(name: str, where: Path) -> None:
    parts = Path(name).parts
    if Path(name).is_absolute() or ".." in parts or not parts:
        raise VendorError(f"{where}: {name!r} is not a relative path inside the repository")
    if name in (MANIFEST, README):
        raise VendorError(f"{where}: {name!r} is the manifest's own file, not a vendored one")


def _quote(text: str) -> str:
    # A JSON string is a TOML basic string.
    return json.dumps(text, ensure_ascii=False)


def render_manifest(manifest: Manifest) -> str:
    lines = [
        "# The vendored files: scripts/vendor.py vendor writes the hashes,",
        "# scripts/vendor.py verify checks them. README.md says why these files.",
        f"url = {_quote(manifest.url)}",
    ]
    if manifest.ref:
        lines.append(f"ref = {_quote(manifest.ref)}")
    lines.append(f"commit = {_quote(manifest.commit)}")
    if manifest.root:
        lines.append(f"root = {_quote(manifest.root)}")
    if manifest.renamed:
        lines += ["", "# Path here = path upstream, for the files whose paths differ.", "[renamed]"]
        lines += [f"{_quote(k)} = {_quote(v)}" for k, v in sorted(manifest.renamed.items())]
    lines += ["", "# Path here = SHA-256 of the file.", "[files]"]
    lines += [f"{_quote(k)} = {_quote(v)}" for k, v in sorted(manifest.files.items())]
    return "\n".join(lines) + "\n"


def _repository_files(directory: Path) -> list[str]:
    """Every file under one vendored repository but its README and manifest."""
    found = []
    for path in sorted(directory.rglob("*")):
        relative = path.relative_to(directory)
        if any(part in IGNORED_NAMES for part in relative.parts) or path.is_dir():
            continue
        if relative.as_posix() in (MANIFEST, README):
            continue
        found.append(relative.as_posix())
    return found


def verify_repository(directory: Path) -> list[str]:
    """The problems of one vendored repository: changed, missing and unlisted files."""
    manifest_path = directory / MANIFEST
    if not manifest_path.is_file():
        return [f"{directory.name}: no {MANIFEST}"]
    manifest = load_manifest(manifest_path)
    problems = []
    base = directory / manifest.root
    for local, digest in sorted(manifest.files.items()):
        path = base / local
        if not path.is_file():
            problems.append(f"{directory.name}/{local}: listed, missing")
        elif sha256(path) != digest:
            problems.append(f"{directory.name}/{local}: differs from its SHA-256 in {MANIFEST}")
    if not manifest.root:
        problems += [
            f"{directory.name}/{local}: not listed in {MANIFEST}"
            for local in _repository_files(directory)
            if local not in manifest.files
        ]
    return problems


def verify_sdk(upstream: Path) -> list[str]:
    """The problems of the vendored repositories of one SDK directory, if it has any."""
    problems = []
    if upstream.is_dir():
        for directory in sorted(p for p in upstream.iterdir() if p.is_dir()):
            problems += verify_repository(directory)
    return problems


def _git(repository: Path, *arguments: str) -> bytes:
    result = subprocess.run(  # noqa: S603
        ["git", "-C", str(repository), *arguments],  # noqa: S607
        capture_output=True,
        check=False,
    )
    if result.returncode != 0:
        message = result.stderr.decode(errors="replace").strip()
        raise VendorError(f"git {' '.join(arguments)}: {message}")
    return result.stdout


def vendor(directory: Path, additions: list[str], origin: str | None) -> Manifest:
    """Writes the manifest's files, and those under each addition, at the commit."""
    manifest_path = directory / MANIFEST
    manifest = load_manifest(manifest_path)
    for addition in additions:
        _check_relative(addition.rstrip("/"), manifest_path)
    # git runs in the scratch clone: a local directory is named by its absolute path.
    if origin is not None and Path(origin).is_dir():
        origin = str(Path(origin).resolve())
    with tempfile.TemporaryDirectory(prefix="hypha-vendor-") as scratch:
        clone = Path(scratch)
        _git(clone, "init", "--quiet")
        _git(clone, "fetch", "--quiet", "--depth", "1", origin or manifest.url, manifest.commit)
        fetched = _git(clone, "rev-parse", "FETCH_HEAD").decode().strip()
        if fetched != manifest.commit:
            raise VendorError(f"fetched {fetched}, the manifest names {manifest.commit}")
        wanted = {local: manifest.renamed.get(local, local) for local in manifest.files}
        for addition in additions:
            listed = _git(clone, "ls-tree", "-r", "-z", "--name-only", fetched, "--", addition)
            names = [name for name in listed.decode().split("\0") if name]
            if not names:
                raise VendorError(f"{addition}: no file at {fetched}")
            wanted.update({name: name for name in names})
        files = {}
        for local, path in sorted(wanted.items()):
            data = _git(clone, "cat-file", "blob", f"{fetched}:{path}")
            target = directory / manifest.root / local
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
            files[local] = hashlib.sha256(data).hexdigest()
    manifest.files = files
    manifest_path.write_text(render_manifest(manifest), encoding="utf-8")
    return manifest


UPSTREAMS = (SDK_UPSTREAM, MSGS_UPSTREAM)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__.split("\n\n", 1)[0], formatter_class=argparse.RawTextHelpFormatter
    )
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("verify", help="check the vendored files, offline")
    vendor_parser = commands.add_parser("vendor", help="fetch a repository's listed files")
    vendor_parser.add_argument(
        "repository",
        help="the directory name under crates/hypha-cxx/upstream/,\n"
        "or hypha_msgs/<directory> for crates/hypha_msgs/upstream/<directory>",
    )
    vendor_parser.add_argument("--add", action="append", default=[], metavar="PATH")
    vendor_parser.add_argument("--from", dest="origin", metavar="URL|DIR")
    arguments = parser.parse_args(argv)

    try:
        if arguments.command == "verify":
            failed = False
            for upstream in UPSTREAMS:
                where = upstream.relative_to(ROOT).as_posix()
                problems = verify_sdk(upstream)
                for problem in problems:
                    print(f"{where}: {problem}", file=sys.stderr)
                failed = failed or bool(problems)
                if not problems:
                    print(f"{where}: the vendored files match")
            if failed:
                return EXIT_FAILED
        else:
            if arguments.repository.startswith(MSGS_PREFIX):
                directory = MSGS_UPSTREAM / arguments.repository.removeprefix(MSGS_PREFIX)
            else:
                directory = SDK_UPSTREAM / arguments.repository
            if arguments.repository == "" or not directory.is_dir():
                raise VendorError(f"{arguments.repository}: not a vendored repository")
            manifest = vendor(directory, arguments.add, arguments.origin)
            print(f"{arguments.repository}: {len(manifest.files)} files at {manifest.commit}")
            problems = verify_repository(directory)
            for problem in problems:
                print(problem, file=sys.stderr)
            if problems:
                return EXIT_FAILED
    except VendorError as error:
        print(f"vendor.py: {error}", file=sys.stderr)
        return EXIT_INVALID
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
