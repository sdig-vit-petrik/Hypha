#!/usr/bin/env bash
# usage: build.sh [--clean] [--tests] [cmake --build args...]
#
# Release build of libhypha_ffi, the C++ SDK, tools, and examples.
# By default, tests are NOT built, so only a C++ compiler, cmake and the Rust toolchain are needed.
# --clean empties build/, target/ and coverage/ first.
# --tests builds tests as well (requires GTest and Python3; CMake reports a missing one).
# Toolchain versions are enforced by cmake (3.20), Cargo.toml (rust-version) and the C++23 compile.
# Any other argument goes to cmake --build, e.g. ./build.sh --target hypha_ffi_cargo
# CMAKE_BUILD_PARALLEL_LEVEL sets the number of build jobs (default: one per core).
# One build at a time per checkout: a second build.sh waits for the first. The lock is
# hypha-build.lock in the checkout's git directory, so --clean leaves it alone; a lock
# whose build ended is taken over.
set -euo pipefail

clean=0
build_tests=OFF
build_args=()
for arg in "$@"; do
    case "$arg" in
        --clean) clean=1 ;;
        --tests|--with-tests) build_tests=ON ;;
        --no-tests) build_tests=OFF ;;
        -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
        *) build_args+=("$arg") ;;
    esac
done

cd "$(dirname "$0")"
# shellcheck source=scripts/result.sh
source scripts/result.sh "build.sh${build_args[*]+ ${build_args[*]}}"

result_step lock
lock="$(git rev-parse --absolute-git-dir 2>/dev/null || echo "$PWD/build")/hypha-build.lock"
mkdir -p "$(dirname "$lock")"
waited=0
until mkdir "$lock" 2>/dev/null; do
    holder="$(cat "$lock/pid" 2>/dev/null || true)"
    ended=0
    if [[ -n "$holder" ]] && ! kill -0 "$holder" 2>/dev/null; then
        ended=1
    elif [[ -z "$holder" && -n "$(find "$lock" -maxdepth 0 -mmin +1 2>/dev/null)" ]]; then
        ended=1 # taken over a minute ago and no pid written: its build died at the start
    fi
    if [[ $ended -eq 1 ]]; then
        echo "build.sh: taking over the lock of ended build ${holder:-?}" >&2
        rm -rf "$lock"
        continue
    fi
    if [[ $waited -eq 0 ]]; then
        echo "build.sh: waiting for build ${holder:-?} of this checkout to finish ($lock)" >&2
        waited=1
    fi
    sleep 2
done
echo $$ >"$lock/pid"
# shellcheck disable=SC2016 # expanded at exit
result_on_exit 'rm -rf "$lock"'

result_step clean
# Emptied, not removed: in the builder image on a non-Linux host each is a volume.
if [[ $clean -eq 1 ]]; then
    for dir in build target coverage; do
        if [[ -d "$dir" ]]; then
            find "$dir" -mindepth 1 -delete
        fi
    done
fi

result_step configure
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DHYPHA_BUILD_TESTS="$build_tests" \
  -DCMAKE_EXPORT_COMPILE_COMMANDS=ON
result_step build
cmake --build build --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-$(getconf _NPROCESSORS_ONLN)}" ${build_args[@]+"${build_args[@]}"}
