#!/usr/bin/env bash
# usage: scripts/check-features.sh
#
# Every C ABI function and every public C++ header must appear in docs/features.md, in
# backticks: by its name, or by a pattern such as `hypha_clock_*sim_time`. A new public surface
# then needs a row (docs/features.md, rule 3).
#
# Every C ABI function also has exactly one mark, `subset` or `not needed`, in the table of
# docs/failure-analysis.md §6.7 (the safety subset), and that table names no other function. The minimal build, as
# crates/hypha_ffi/exported-symbols-minimal.txt records it, exports every `subset` function.
set -euo pipefail
cd "$(dirname "$0")/.."

python3 - <<'EOF'
import fnmatch, pathlib, re, sys

doc = pathlib.Path("docs/features.md").read_text()
names = set(re.findall(r"`([^`\s]+)`", doc))
patterns = [name for name in names if "*" in name]

def listed(name):
    return name in names or any(fnmatch.fnmatchcase(name, p) for p in patterns)

header = pathlib.Path("crates/hypha_ffi/include/hypha/hypha_ffi.h").read_text()
functions = sorted(set(re.findall(r"\b(hypha_[a-z0-9_]+)\(", header)))
headers = sorted(p.name for p in pathlib.Path("crates/hypha-cxx/include/hypha").glob("*.h"))
headers += ["hypha_base/" + p.name for p in pathlib.Path("crates/hypha-cxx/base/include/hypha_base").glob("*.h")]
headers += ["hypha_log/" + p.name for p in pathlib.Path("crates/hypha-cxx/log/include/hypha_log").glob("*.h")]

missing = [n for n in functions + headers if not listed(n)]
if missing:
    print("docs/features.md lists no row for:", file=sys.stderr)
    for name in missing:
        print("  " + name, file=sys.stderr)
    sys.exit(1)
# The safety subset: the rows `| area | mark | functions |` of failure-analysis.md §6.7.
analysis = pathlib.Path("docs/failure-analysis.md").read_text()
section = analysis.partition("### 6.7 The safety subset")[2].partition("\n#")[0]
marks = {}
errors = []
for row in re.findall(r"^\|[^|\n]*\|([^|\n]*)\|([^|\n]*)\|$", section, re.M):
    mark = row[0].strip()
    for name in re.findall(r"`(hypha_[a-z0-9_]+)`", row[1]):
        if mark not in ("subset", "not needed"):
            errors.append(f"{name}: the mark '{mark}' is neither 'subset' nor 'not needed'")
        if name in marks:
            errors.append(f"{name}: marked twice")
        marks[name] = mark
errors += [f"{name}: no mark" for name in functions if name not in marks]
errors += [f"{name}: marked, but not in hypha_ffi.h" for name in sorted(marks) if name not in functions]
if errors:
    print("docs/failure-analysis.md §6.7 (the safety subset):", file=sys.stderr)
    for error in errors:
        print("  " + error, file=sys.stderr)
    sys.exit(1)
# The minimal build (scripts/check-exported-symbols.sh) keeps every function of the subset.
minimal = set(re.findall(r"\b(hypha_[a-z0-9_]+)$", pathlib.Path(
    "crates/hypha_ffi/exported-symbols-minimal.txt").read_text(), re.M))
errors = [f"{name}: marked 'subset', but the minimal build does not export it"
          for name in sorted(marks) if marks[name] == "subset" and name not in minimal]
if errors:
    print("crates/hypha_ffi/exported-symbols-minimal.txt:", file=sys.stderr)
    for error in errors:
        print("  " + error, file=sys.stderr)
    sys.exit(1)
extra = sum(1 for name in minimal if marks.get(name) == "not needed")
print(f"OK: the minimal build exports the subset and {extra} functions marked 'not needed'.")
subset = sum(1 for mark in marks.values() if mark == "subset")
print(f"OK: the safety subset marks {subset} C ABI functions 'subset' and {len(marks) - subset} 'not needed'.")
print(f"OK: docs/features.md covers {len(functions)} C ABI functions and {len(headers)} public headers.")
EOF
