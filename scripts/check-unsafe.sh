#!/usr/bin/env bash
# usage: scripts/check-unsafe.sh [--update]
#
# The review ledger of `unsafe` (docs/failure-analysis.md §6.6, layer 2).
#
# Every `unsafe` site in shipped Rust (crates/*/src and apps/*/src) has one row in
# docs/unsafe-review.tsv: path, function, kind, number, hash, status. A site is an `unsafe`
# block, an `unsafe fn`, an `unsafe impl`, an `unsafe extern` block or an `#[unsafe(...)]`
# attribute. The hash is over the site's code without comments, string contents and white space.
#
# The check fails when:
# - a site has no row, a row has no site, or the code of a site changed (its hash differs);
# - a status is neither `not reviewed` nor `reviewed <YYYY-MM-DD> by <name>`;
# - a site is in a file that may not hold `unsafe` (docs/rust-style.md, "unsafe lives in few
#   places").
#
# --update rewrites the ledger. A site keeps its status only while its path, function, kind and
# hash are unchanged: changed code is `not reviewed` again.
set -euo pipefail
cd "$(dirname "$0")/.."

python3 - "${1:-}" <<'EOF'
import collections, hashlib, pathlib, re, sys

LEDGER = pathlib.Path("docs/unsafe-review.tsv")
HEADER = "path\tfunction\tkind\tnumber\thash\tstatus"
# Where `unsafe` may be: a whole crate's src, one file, or one function of one file.
ALLOWED = [
    ("crates/hypha_ffi/src/", None),
    ("crates/hypha_ext/src/", None),
    ("crates/hypha_sys/src/", None),
    ("crates/hypha_testkit/src/env.rs", None),
    ("crates/hypha_testing_mcap/src/ffi.rs", None),
    ("crates/hypha_iceoryx2/src/endpoint.rs", "loan_slice_unwritten"),
]
STATUS = re.compile(r"^(not reviewed|reviewed \d{4}-\d{2}-\d{2} by \S.*)$")


def scrub(text):
    """The text with comments and the contents of string and char literals blanked."""
    out = list(text)
    i, n = 0, len(text)

    def blank(start, end):
        for k in range(start, min(end, n)):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        two = text[i:i + 2]
        if two == "//":
            end = text.find("\n", i)
            end = n if end < 0 else end
            blank(i, end)
            i = end
        elif two == "/*":
            depth, k = 1, i + 2
            while k < n and depth:
                if text[k:k + 2] == "/*":
                    depth, k = depth + 1, k + 2
                elif text[k:k + 2] == "*/":
                    depth, k = depth - 1, k + 2
                else:
                    k += 1
            blank(i, k)
            i = k
        elif text[i] == '"':
            k = i + 1
            while k < n and text[k] != '"':
                k += 2 if text[k] == "\\" else 1
            blank(i + 1, k)
            i = k + 1
        elif text[i] == "r" and re.match(r'r#*"', text[i:i + 12]) and not (i and (text[i - 1].isalnum() or text[i - 1] == "_")):
            hashes = len(re.match(r"r(#*)", text[i:]).group(1))
            end = text.find('"' + "#" * hashes, i + 2 + hashes)
            end = n if end < 0 else end
            blank(i + 2 + hashes, end)
            i = end + 1 + hashes
        elif text[i] == "'":
            if text[i + 1:i + 2] == "\\":
                end = text.find("'", i + 2)
                end = n if end < 0 else end
                blank(i + 1, end)
                i = end + 1
            elif text[i + 2:i + 3] == "'":
                blank(i + 1, i + 2)
                i += 3
            else:
                i += 1  # a lifetime
        else:
            i += 1
    return "".join(out)


def block_end(code, opening):
    depth = 0
    for k in range(opening, len(code)):
        if code[k] == "{":
            depth += 1
        elif code[k] == "}":
            depth -= 1
            if depth == 0:
                return k + 1
    return len(code)


def sites(path):
    code = scrub(path.read_text())
    functions = [(m.start(), m.group(1)) for m in re.finditer(r"\bfn\s+([A-Za-z_][A-Za-z_0-9]*)", code)]

    def enclosing(position):
        name = "-"
        for start, candidate in functions:
            if start > position:
                break
            name = candidate
        return name

    def following(position):
        return next((name for start, name in functions if start >= position), "-")

    for match in re.finditer(r"\bunsafe\b", code):
        start, rest = match.start(), code[match.end():]
        after = rest.lstrip()
        if code[:start].rstrip().endswith("#[") and after.startswith("("):
            closing = code.find("]", start)
            item = re.search(r"[({;=]", code[closing:])
            end = closing + (item.start() if item else 0)
            yield following(start), "attr", code[start:end]
        elif after.startswith("{"):
            yield enclosing(start), "block", code[start:block_end(code, code.find("{", start))]
        elif re.match(r"(extern\s+\"[^\"]*\"\s+)?fn\b", after):
            end = re.search(r"[{;]", code[start:])
            yield following(start), "fn", code[start:start + (end.start() if end else 0)]
        elif re.match(r"(impl|extern|trait)\b", after):
            kind = re.match(r"\w+", after).group(0)
            yield enclosing(start), kind, code[start:block_end(code, code.find("{", start))]
        else:
            yield enclosing(start), "other", code[start:start + 80]


def allowed(path, function):
    return any(path.startswith(prefix) and (only is None or only == function) for prefix, only in ALLOWED)


rows, misplaced = [], []
files = sorted(p for root in ("crates", "apps") for p in pathlib.Path(root).glob("*/src/**/*.rs"))
for path in files:
    numbers = collections.Counter()
    for function, kind, text in sites(path):
        numbers[function, kind] += 1
        digest = hashlib.sha256(re.sub(r"\s+", "", text).encode()).hexdigest()[:12]
        rows.append((str(path), function, kind, str(numbers[function, kind]), digest))
        if not allowed(str(path), function):
            misplaced.append(f"{path}: `unsafe` in {function}")

old = {}
errors = []
if LEDGER.exists():
    for line in LEDGER.read_text().splitlines()[1:]:
        fields = line.split("\t")
        if len(fields) != 6:
            errors.append(f"malformed row: {line}")
            continue
        old[tuple(fields[:5])] = fields[5]
        if not STATUS.match(fields[5]):
            errors.append(f"{fields[0]} {fields[1]}: the status '{fields[5]}' is neither 'not reviewed' nor 'reviewed <YYYY-MM-DD> by <name>'")

if sys.argv[1] == "--update":
    # A status follows its code: the same path, function, kind and hash, whatever the number.
    kept = collections.defaultdict(list)
    for key, status in old.items():
        kept[key[0], key[1], key[2], key[4]].append(status)
    lines = [HEADER]
    for row in rows:
        statuses = kept[row[0], row[1], row[2], row[4]]
        lines.append("\t".join(row + (statuses.pop(0) if statuses else "not reviewed",)))
    LEDGER.write_text("\n".join(lines) + "\n")
    old = {tuple(line.split("\t")[:5]): line.split("\t")[5] for line in lines[1:]}
    errors = []

current = set(rows)
errors += [f"{row[0]} {row[1]} ({row[2]} {row[3]}): no row, or its code changed" for row in rows if row not in old]
errors += [f"{key[0]} {key[1]} ({key[2]} {key[3]}): a row without a site" for key in sorted(old) if key not in current]
errors += misplaced
if errors:
    print("docs/unsafe-review.tsv (the review ledger of `unsafe`):", file=sys.stderr)
    for error in errors:
        print("  " + error, file=sys.stderr)
    print("  after a review of the changed code: scripts/check-unsafe.sh --update", file=sys.stderr)
    sys.exit(1)

by_crate = collections.Counter(row[0].split("/src/")[0] for row in rows)
reviewed = sum(1 for row in rows if old[row].startswith("reviewed"))
for crate, count in sorted(by_crate.items()):
    print(f"  {crate}: {count}")
print(f"OK: {len(rows)} `unsafe` sites in {len(by_crate)} crates have a row; {reviewed} are reviewed.")
EOF
