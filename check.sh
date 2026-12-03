#!/usr/bin/env bash
# Style, generated-file and dependency-policy checks. Reads the sources only;
# needs no build. `cargo deny check` (deny.toml) fetches the RustSec advisory
# database and the crate manifests of Cargo.lock.
set -euo pipefail

cd "$(dirname "$0")"
# shellcheck source=scripts/result.sh
source scripts/result.sh check.sh

# The compiler of rust-toolchain.toml, in the log next to the result.
rustc --version

result_step generated
./scripts/gen-ffi-header.sh --verify
./scripts/gen-mcap-reader-header.sh --verify
# docs/traceability.md is generated; every requirement has an entry and every test
# reference names a test in the tree.
result_step traceability
python3 -I scripts/traceability.py render --verify
python3 -I scripts/test_traceability.py
# The SDK's vendored upstream files against their manifests.
result_step vendor
python3 -I scripts/vendor.py verify
python3 -I scripts/test_vendor.py
result_step features
./scripts/check-features.sh
result_step shellcheck
git ls-files '*.sh' | xargs shellcheck --severity=warning --external-sources

# One compiler everywhere (#131): the image installs the version rust-toolchain.toml
# pins. rust-version (the MSRV) is the highest rust-version of the dependencies, no older
# than they allow and no newer than needed, and the pinned compiler is that version, so
# what Cargo promises is what every build tests.
result_step toolchain
toolchain="$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)"
if [[ ! "$toolchain" =~ ^([0-9]+\.[0-9]+)\.[0-9]+$ ]]; then
  echo "rust-toolchain.toml channel is not an exact version (x.y.z): $toolchain" >&2
  exit 1
fi
pinned="${BASH_REMATCH[1]}"
if ! grep -q "^ARG HYPHA_RUST_VERSION=${toolchain}\$" docker/Dockerfile; then
  echo "docker/Dockerfile HYPHA_RUST_VERSION differs from rust-toolchain.toml ($toolchain)" >&2
  exit 1
fi
msrv="$(sed -n 's/^rust-version = "\(.*\)"$/\1/p' Cargo.toml)"
dependencies_msrv="$(cargo metadata --locked --format-version 1 | python3 -I -c '
import json, sys
metadata = json.load(sys.stdin)
members = set(metadata["workspace_members"])
versions = [tuple(map(int, p["rust_version"].split("."))) for p in metadata["packages"]
            if p["id"] not in members and p.get("rust_version")]
print(".".join(map(str, max(versions)[:2])))')"
if [[ "$msrv" != "$dependencies_msrv" ]]; then
  echo "Cargo.toml rust-version ($msrv) is not the highest rust-version of the dependencies ($dependencies_msrv)" >&2
  exit 1
fi
if [[ "$msrv" != "$pinned" ]]; then
  echo "Cargo.toml rust-version ($msrv) is not the major.minor of rust-toolchain.toml ($pinned)" >&2
  exit 1
fi

# C++ public headers: at most 400 lines each.
# The vendored upstream headers (crates/hypha-cxx/upstream) keep their own length.
result_step cxx-headers
long_headers="$(git ls-files 'crates/hypha-cxx/*include/*.h' ':!crates/hypha-cxx/upstream' | xargs wc -l | awk '$2 != "total" && $1 > 400')"
if [[ -n "$long_headers" ]]; then
  echo "C++ headers over 400 lines:" >&2
  echo "$long_headers" >&2
  exit 1
fi

# C++ public headers: no default lambda capture and no decltype(auto) (named state).
sdk_roots=(crates/hypha-cxx/include/hypha crates/hypha-cxx/base/include crates/hypha-cxx/log/include crates/hypha-cxx/companions/include)
if grep -rnE '\[[&=][[:space:]]*[],]' "${sdk_roots[@]}"; then
  echo "C++ headers with a default lambda capture ([&] or [=]): name each capture" >&2
  exit 1
fi
if grep -rn 'decltype(auto)' "${sdk_roots[@]}"; then
  echo "C++ headers with decltype(auto): spell the return type" >&2
  exit 1
fi

# A poisoned lock is recovered once per crate and kind of lock, in the crate's helper
# (docs/rust-style.md, "Locks"), not at a call site.
result_step lock-helpers
lock_helpers='crates/hypha_core/src/lib.rs crates/hypha_cycle/src/lib.rs crates/hypha_iceoryx2/src/lib.rs
crates/hypha_log/src/engine.rs crates/hypha_node/src/lib.rs crates/hypha_sdk/src/lib.rs
crates/hypha_support/src/lib.rs
crates/hypha_time/src/registry.rs'
spelled_out="$(git grep -l 'PoisonError::into_inner' -- 'crates/*/src/*' | grep -vxF -f <(tr ' ' '\n' <<<"$lock_helpers") || true)"
if [[ -n "$spelled_out" ]]; then
  echo "a poisoned lock is recovered outside the crate's lock helper (docs/rust-style.md, Locks):" >&2
  echo "$spelled_out" >&2
  exit 1
fi

result_step links
./scripts/check-links.sh

result_step sizes
./scripts/check-size-and-boundaries.sh

result_step unsafe
./scripts/check-unsafe.sh

result_step deps
./scripts/check-deps.sh
# The gate refuses a forbidden edge: a tool that depends on the transport.
forbidden_edge='
import json, sys
metadata = json.load(sys.stdin)
for package in metadata["packages"]:
    if package["name"] == "hypha_tools":
        package["dependencies"].append({"name": "hypha_iceoryx2", "kind": None})
json.dump(metadata, sys.stdout)
'
if cargo metadata --format-version 1 --locked --offline --no-deps | python3 -I -c "$forbidden_edge" \
    | ./scripts/check-deps.sh /dev/stdin >/dev/null 2>&1; then
  echo "scripts/check-deps.sh accepted a tool that depends on hypha_iceoryx2" >&2
  exit 1
fi
# ... and a crate other than hypha_node that reaches the operating-system calls.
forbidden_sys_edge="${forbidden_edge//hypha_tools/hypha_ffi}"
forbidden_sys_edge="${forbidden_sys_edge//hypha_iceoryx2/hypha_sys}"
if cargo metadata --format-version 1 --locked --offline --no-deps | python3 -I -c "$forbidden_sys_edge" \
    | ./scripts/check-deps.sh /dev/stdin >/dev/null 2>&1; then
  echo "scripts/check-deps.sh accepted hypha_ffi depending on hypha_sys" >&2
  exit 1
fi
# ... and a crate of the safety layer that gains the parameter file's parser.
forbidden_layer_edge="${forbidden_edge//hypha_tools/hypha_cycle}"
forbidden_layer_edge="${forbidden_layer_edge//hypha_iceoryx2/toml}"
if cargo metadata --format-version 1 --locked --offline --no-deps | python3 -I -c "$forbidden_layer_edge" \
    | ./scripts/check-deps.sh /dev/stdin >/dev/null 2>&1; then
  echo "scripts/check-deps.sh accepted hypha_cycle depending on toml" >&2
  exit 1
fi
# ... and a crate of the safety layer that depends on the rules outside it.
forbidden_support_edge="${forbidden_edge//hypha_tools/hypha_core}"
forbidden_support_edge="${forbidden_support_edge//hypha_iceoryx2/hypha_support}"
if cargo metadata --format-version 1 --locked --offline --no-deps | python3 -I -c "$forbidden_support_edge" \
    | ./scripts/check-deps.sh /dev/stdin >/dev/null 2>&1; then
  echo "scripts/check-deps.sh accepted hypha_core depending on hypha_support" >&2
  exit 1
fi
# ... and a tool that uses the node runtime past the Rust SDK.
forbidden_node_edge="${forbidden_edge//hypha_iceoryx2/hypha_node}"
if cargo metadata --format-version 1 --locked --offline --no-deps | python3 -I -c "$forbidden_node_edge" \
    | ./scripts/check-deps.sh /dev/stdin >/dev/null 2>&1; then
  echo "scripts/check-deps.sh accepted a tool that depends on hypha_node" >&2
  exit 1
fi

result_step deny
cargo deny --locked check
# The fuzz targets are a workspace of their own with a lock file of their own. Its
# tree does not hold every licence of the list above, which is no finding there.
cargo deny --manifest-path fuzz/Cargo.toml --locked check -A license-not-encountered

result_step format
./scripts/format.sh --check
