#!/usr/bin/env bash
# usage: scripts/check-deps.sh [cargo-metadata.json]
#
# The dependency rules of the workspace, checked on `cargo metadata`. A rule names
# a crate and the workspace packages that may depend on it, with any kind of
# dependency (normal, dev, build); "-" means none. A crate of LEAF_CRATES depends
# on no workspace crate. A package of ONLY_RULES depends on the workspace crates it
# names alone. A package under apps/ may depend on the workspace crates of APP_CRATES
# only, and on those of APP_DEV_CRATES as a dev-dependency. Without an argument the
# metadata of this workspace is read; a file argument checks that metadata instead
# (the fixture test).
#
# The crates of the safety layer (docs/failure-analysis.md §6.6) also name the crates from
# outside the workspace they may use, as a normal dependency: SAFETY_LAYER. A new one fails.
set -euo pipefail

cd "$(dirname "$0")/.."

# crate          packages that may depend on it
RULES=(
    "hypha_iceoryx2 hypha_node"
    "hypha_sys      hypha_node"
    "hypha_ffi      -"
    "hypha_ext      -"
    "hypha_node     hypha_ffi hypha_sdk hypha_tools"
    "hypha_sdk      hypha_tools hypha_ros_bridge"
    "hypha_cycle    hypha_support hypha_node hypha_ffi"
    "hypha_support  hypha_node hypha_ffi"
    "hypha_testing_mcap -"
)
# Leaf crates depend on no workspace crate.
LEAF_CRATES=(
    "hypha_msgdef"
    "hypha_sys"
    "hypha_testing_mcap"
    "hypha_testkit"
    "hypha_time"
    "hypha_wire"
)
# package        the workspace crates it may depend on (a dev-dependency: after "dev:")
ONLY_RULES=(
    "hypha_core     hypha_time hypha_wire"
    "hypha_cycle    hypha_core hypha_time hypha_wire"
    "hypha_support  hypha_core hypha_cycle hypha_wire dev:hypha_msgdef dev:hypha_msgs dev:hypha_testkit"
    "hypha_sdk      hypha_node dev:hypha_testkit"
)
# crate          the crates from outside the workspace it may use ("-": none)
SAFETY_LAYER=(
    "hypha_wire     crc-fast"
    "hypha_time     rustix"
    "hypha_core     -"
    "hypha_cycle    log"
)
# The workspace crates an application or tool may use: the Rust SDK hypha_sdk, and
# the test helpers. A tool's test may take hypha_node as a dev-dependency, to stand up
# what the SDK has not, such as a service server.
APP_CRATES=("hypha_sdk" "hypha_testkit")
APP_DEV_CRATES=("hypha_node")

if [[ $# -ge 1 ]]; then
    metadata="$(cat "$1")"
else
    metadata="$(cargo metadata --format-version 1 --locked --offline --no-deps)"
fi

# One line per edge between workspace packages: "<package> <dependency> <kind> <manifest>",
# the kind "normal", "dev" or "build".
edges="$(python3 -I -c '
import json, sys
metadata = json.load(sys.stdin)
members = {package["name"] for package in metadata["packages"]}
for package in metadata["packages"]:
    for dependency in package["dependencies"]:
        if dependency["name"] in members:
            kind = dependency.get("kind") or "normal"
            print(package["name"], dependency["name"], kind, package["manifest_path"])
' <<< "$metadata")"
# One line per normal dependency on a crate from outside the workspace: "<package> <crate>".
outside="$(python3 -I -c '
import json, sys
metadata = json.load(sys.stdin)
members = {package["name"] for package in metadata["packages"]}
for package in metadata["packages"]:
    for dependency in package["dependencies"]:
        if dependency["name"] not in members and not dependency.get("kind"):
            print(package["name"], dependency["name"])
' <<< "$metadata")"

echo "dependency rules:"
for rule in "${RULES[@]}"; do
    read -r crate allowed <<< "$rule"
    echo "  $crate: ${allowed}"
done
for leaf in "${LEAF_CRATES[@]}"; do
    echo "  $leaf depends on: -"
done
for rule in "${ONLY_RULES[@]}"; do
    read -r package allowed <<< "$rule"
    echo "  $package depends on: ${allowed}"
done
for rule in "${SAFETY_LAYER[@]}"; do
    read -r package allowed <<< "$rule"
    echo "  $package (safety layer) uses from outside the workspace: ${allowed}"
done
echo "  apps/*: workspace crates ${APP_CRATES[*]}, as a dev-dependency ${APP_DEV_CRATES[*]}"

failures=0
while read -r package dependency kind manifest; do
    [[ -n "$package" ]] || continue
    for rule in "${RULES[@]}"; do
        read -r crate allowed <<< "$rule"
        [[ "$dependency" == "$crate" ]] || continue
        permitted=false
        for name in $allowed; do
            if [[ "$package" == "$name" ]]; then
                permitted=true
            fi
        done
        if [[ "$permitted" == false ]]; then
            echo "FAIL: $package depends on $dependency; only ${allowed} may" >&2
            failures=$((failures + 1))
        fi
    done
    for leaf in "${LEAF_CRATES[@]}"; do
        if [[ "$package" == "$leaf" ]]; then
            echo "FAIL: $package depends on $dependency; it depends on no workspace crate" >&2
            failures=$((failures + 1))
        fi
    done
    for rule in "${ONLY_RULES[@]}"; do
        read -r only allowed <<< "$rule"
        [[ "$package" == "$only" ]] || continue
        permitted=false
        for name in $allowed; do
            if [[ "$dependency" == "$name" || ( "$kind" == dev && "dev:$dependency" == "$name" ) ]]; then
                permitted=true
            fi
        done
        if [[ "$permitted" == false ]]; then
            echo "FAIL: $package depends on $dependency ($kind); it depends on ${allowed} alone" >&2
            failures=$((failures + 1))
        fi
    done
    if [[ "$manifest" == */apps/* ]]; then
        permitted=false
        for name in "${APP_CRATES[@]}"; do
            if [[ "$dependency" == "$name" ]]; then
                permitted=true
            fi
        done
        if [[ "$kind" == dev ]]; then
            for name in "${APP_DEV_CRATES[@]}"; do
                if [[ "$dependency" == "$name" ]]; then
                    permitted=true
                fi
            done
        fi
        if [[ "$permitted" == false ]]; then
            echo "FAIL: $package (apps/) depends on $dependency ($kind); an application uses ${APP_CRATES[*]}, its tests also ${APP_DEV_CRATES[*]}" >&2
            failures=$((failures + 1))
        fi
    fi
done <<< "$edges"
while read -r package crate; do
    [[ -n "$package" ]] || continue
    for rule in "${SAFETY_LAYER[@]}"; do
        read -r layer allowed <<< "$rule"
        [[ "$package" == "$layer" ]] || continue
        permitted=false
        for name in $allowed; do
            if [[ "$crate" == "$name" ]]; then
                permitted=true
            fi
        done
        if [[ "$permitted" == false ]]; then
            echo "FAIL: $package (safety layer) depends on $crate; from outside the workspace it uses ${allowed} alone" >&2
            failures=$((failures + 1))
        fi
    done
done <<< "$outside"

if [[ "$failures" -gt 0 ]]; then
    exit 1
fi
echo "OK: every workspace dependency follows the rules."
