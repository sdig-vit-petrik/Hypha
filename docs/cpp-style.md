# C++ style

The coding standard of the C++ SDK (`crates/hypha-cxx`), and how it is enforced. The
API is in [cpp-api.md](cpp-api.md). Rust has its own standard: [rust-style.md](rust-style.md).

## The standard

The SDK is C++23 and a thin facade over the C interface (`crates/hypha-cxx/AGENTS.md`).
Its standard is the checks of `crates/hypha-cxx/.clang-tidy`, a named subset:

- `bugprone-*`, without `bugprone-easily-swappable-parameters`;
- `cert-*`;
- `clang-analyzer-*`;
- `performance-*`, without `performance-enum-size` and
  `performance-inefficient-string-concatenation`;
- from the C++ Core Guidelines: `init-variables`, `interfaces-global-init`,
  `narrowing-conversions`, `no-malloc`, `pro-type-member-init`, `slicing`,
  `special-member-functions` and `virtual-class-destructor`.

Left out, with the reason:

- The rest of the C++ Core Guidelines checks. They flag what the C boundary needs:
  pointer arithmetic, `reinterpret_cast`, C arrays and varargs.
- `missing-std-forward` and `rvalue-reference-param-not-moved`. A callable is invoked
  more than once and not forwarded. `runNode` builds the application again after a
  restart, so it cannot forward its arguments.
- `bugprone-easily-swappable-parameters`, `performance-enum-size` and
  `performance-inefficient-string-concatenation`. They flag style, the size of C enums,
  and messages built on a throw path.

## Deviations

A deviation is a `NOLINTNEXTLINE(<check>)`, or a `NOLINTBEGIN` and `NOLINTEND` pair, with
the reason on the comment line above it. The options of `.clang-tidy` hold two more:

- A class with only a defaulted destructor, or a deleted copy and no move, is complete.
- The generated message headers keep the ROS names `set__<field>` (ROS 2) and
  `_<field>_type` (ROS 1), which the C++ standard reserves.

## Enforcement

`scripts/clang-tidy.sh` runs the checks over every translation unit of the SDK in the
compile database that `build.sh` writes. It fails on a finding in shipped code
(`include/`, `src/`, `base/include/` and the generated message headers) and on a
translation unit that does not compile. A test's own findings are not counted.

It takes several minutes, so `check.sh` does not run it. `scripts/affected.py` names it
for a change to shipped C++, and `scripts/qualify.sh` runs it for the report. Formatting
is `clang-format` (`scripts/format.sh`), which `check.sh` checks.
