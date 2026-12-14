#!/usr/bin/env bash
# usage: install.sh [prefix]
#
# Builds the SDK and the command line tools as this user and installs them to
# prefix (default /usr/local), with sudo only when the prefix is not writable.
#
# The install keeps the list of its files in <prefix>/share/hypha/install_manifest.txt.
# A file of the previous install that this one no longer holds (a removed header, message
# or tool, the library of an older ABI revision) is removed. A file that no install of
# hypha put there is never touched.
set -euo pipefail

cd "$(dirname "$0")"

prefix="${1:-/usr/local}"
readonly fresh="build/install/install_manifest.txt"

cmake -S . -B build/install -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$prefix" \
  -DHYPHA_BUILD_TESTS=OFF -DHYPHA_BUILD_EXAMPLES=OFF
cmake --build build/install --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-$(getconf _NPROCESSORS_ONLN)}"

if mkdir -p "$prefix" 2>/dev/null && [[ -w "$prefix" ]]; then
  as_owner() { "$@"; }
else
  as_owner() { sudo "$@"; }
fi

# What the previous install put there: the list in the prefix, or, for a prefix installed
# before the list was kept, the one cmake left in the build directory.
previous="$(mktemp)"
trap 'rm -f "$previous"' EXIT
for list in "$prefix/share/hypha/install_manifest.txt" "$fresh"; do
  if [[ -f "$list" ]]; then
    LC_ALL=C sort -u "$list" > "$previous"
    break
  fi
done

as_owner cmake --install build/install

prefix="$(cd "$prefix" && pwd)"
removed=0
while IFS= read -r stale; do
  # Only a file under this prefix: the list is data, and it may be of another prefix.
  if [[ "$stale" != "$prefix"/* || "$stale" == *"/../"* ]]; then
    continue
  fi
  as_owner rm -f -- "$stale"
  as_owner rmdir -- "$(dirname "$stale")" 2>/dev/null || true
  echo "install.sh: removed $stale, which this install no longer holds"
  removed=$((removed + 1))
done < <(comm -23 "$previous" <(LC_ALL=C sort -u "$fresh"))
as_owner mkdir -p "$prefix/share/hypha"
as_owner cp "$fresh" "$prefix/share/hypha/install_manifest.txt"
echo "install.sh: installed $(grep -c '' "$fresh") files to $prefix, removed $removed stale"
