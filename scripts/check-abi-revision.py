"""Fail when the C header changed against develop but abi.revision did not.

The base is the merge base of HEAD and origin/develop. Where the history is too shallow
for a merge base (the gate's checkout of a pull request's merge commit), the base is the
tip of origin/develop, which that merge commit contains. Comment-only changes pass: the
header is compared with its comments removed.
"""

import difflib
import re
import subprocess
import sys

HEADER = "crates/hypha_ffi/include/hypha/hypha_ffi.h"
REVISION = "abi.revision"
UPSTREAM = "origin/develop"


def git(*args: str) -> str | None:
    result = subprocess.run(["git", *args], capture_output=True, text=True, check=False)
    return result.stdout if result.returncode == 0 else None


def declarations(text: str) -> list[str]:
    """The header's lines without comments, blank lines and the revision define."""
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.DOTALL)
    text = re.sub(r"//[^\n]*", "", text)
    lines = (" ".join(line.split()) for line in text.splitlines())
    return [line for line in lines if line and not line.startswith("#define HYPHA_ABI_REVISION")]


def main() -> int:
    if git("rev-parse", "--verify", "--quiet", UPSTREAM) is None:
        print(f"abi revision: skipped, {UPSTREAM} is not fetched")
        return 0
    base = (git("merge-base", "HEAD", UPSTREAM) or UPSTREAM).strip()
    old_header = git("show", f"{base}:{HEADER}")
    old_revision = git("show", f"{base}:{REVISION}")
    if old_header is None or old_revision is None:
        print(f"abi revision: skipped, {base} has no {HEADER}")
        return 0
    with open(HEADER, encoding="utf-8") as file:
        new_header = file.read()
    with open(REVISION, encoding="utf-8") as file:
        new_revision = file.read()
    if old_revision.strip() != new_revision.strip():
        return 0
    old, new = declarations(old_header), declarations(new_header)
    if old == new:
        return 0
    changed = [
        line
        for line in difflib.unified_diff(old, new, lineterm="", n=0)
        if line[:1] in "+-" and line[:3] not in ("+++", "---")
    ]
    print(
        f"FAIL: {HEADER} changed against {UPSTREAM} but {REVISION} is still {new_revision.strip()}."
    )
    print("Raise abi.revision by one (the abi-change skill). Changed declarations:")
    for line in changed[:40]:
        print(f"  {line}")
    if len(changed) > 40:
        print(f"  ... and {len(changed) - 40} more lines")
    return 1


if __name__ == "__main__":
    sys.exit(main())
