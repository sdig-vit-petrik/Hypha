#!/usr/bin/env bash
# usage: scripts/check-deps.sh [cargo-metadata.json]
#
# The dependency rules of the workspace, checked on `cargo metadata`. A rule names
# a crate and the workspace packages that may depend on it, with any kind of
# dependency (normal, dev, build); "-" means none. A crate of LEAF_CRATES depends
# on no workspace crate. A package of ONLY_RULES depends on the workspace crates it
# names alone. A package under apps/ may depend on the workspace crates of APP_CRATES
# only, and on those of APP_DEV_CRATES as a dev-dependency; APP_EXCEPTIONS names the
# one further crate a single application may use. Without an argument the
# metadata of this workspace is read; a file argument checks that metadata instead
# (the fixture test).
set -euo pipefail

cd "$(dirname "$0")/.."

# crate          packages that may depend on it
RULES=(
    "hypha_shm      hypha_node"
    "hypha_sys      hypha_time hypha_log hypha_shm hypha_node"
    "hypha_ffi      -"
    "hypha_node     hypha_replay hypha_ffi hypha_sdk hypha_tools"
    "hypha_sdk      hypha_tools hypha_ros_bridge hypha_gateway hypha_sovd"
    "hypha_cycle    hypha_node hypha_replay hypha_ffi hypha_fieldbus"
    "hypha_fieldbus hypha_gateway"
    "hypha_testing_mcap -"
    "hypha_replay   hypha_ffi hypha_sdk hypha_node"
)
# hypha_node takes hypha_replay as a dev-dependency only, for its runtime tests: a normal
# dependency would close a cycle with hypha_replay -> hypha_node, which cargo refuses.
# Leaf crates depend on no workspace crate.
LEAF_CRATES=(
    "hypha_msgdef"
    "hypha_sys"
    "hypha_testing_mcap"
    "hypha_testkit"
    "hypha_wire"
)
# package        the workspace crates it may depend on (a dev-dependency: after "dev:")
ONLY_RULES=(
    "hypha_cycle    hypha_core hypha_time hypha_wire"
    "hypha_fieldbus hypha_cycle hypha_msgdef hypha_wire"
    "hypha_sdk      hypha_node hypha_replay dev:hypha_testkit"
    "hypha_replay   hypha_core hypha_cycle hypha_msgs hypha_node hypha_time hypha_wire dev:hypha_msgdef"
    "hypha_shm      hypha_core hypha_msgdef hypha_sys hypha_time hypha_wire dev:hypha_testkit dev:hypha_log"
)
# The workspace crates an application or tool may use: the Rust SDK hypha_sdk, and
# the test helpers. A tool's test may take hypha_node as a dev-dependency, to stand up
# what the SDK has not.
APP_CRATES=("hypha_sdk" "hypha_testkit")
APP_DEV_CRATES=("hypha_node")
# application    the one further workspace crate it may depend on
# The gateway holds the route manifest and the translation plans of hypha_fieldbus (#847).
APP_EXCEPTIONS=(
    "hypha_gateway  hypha_fieldbus"
)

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
echo "  apps/*: workspace crates ${APP_CRATES[*]}, as a dev-dependency ${APP_DEV_CRATES[*]}"
for rule in "${APP_EXCEPTIONS[@]}"; do
    read -r package allowed <<< "$rule"
    echo "  $package (apps/) also: ${allowed}"
done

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
        for rule in "${APP_EXCEPTIONS[@]}"; do
            read -r app allowed <<< "$rule"
            if [[ "$package" == "$app" && "$dependency" == "$allowed" ]]; then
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

if [[ "$failures" -gt 0 ]]; then
    exit 1
fi
echo "OK: every workspace dependency follows the rules."
