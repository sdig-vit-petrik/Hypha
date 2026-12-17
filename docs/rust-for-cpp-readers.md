# Reading hypha's Rust as a C++ developer

This guide is for a C++ developer who reviews the Rust core of hypha. It teaches reading,
not writing. Every example is taken from the code; the file is named above it. The rules
the code follows are in [rust-style.md](rust-style.md).

## What the compiler has checked, and what it has not

Outside the `unsafe` modules ([rust-style.md](rust-style.md#house-rules) lists them), the
compiler has already refused:

- a reference that outlives its object;
- a use of a value after it was moved or destroyed;
- two threads that reach the same data without an atomic or a lock;
- a read of an uninitialised variable.

The lints of the same document add more for the library crates. They have no `unwrap`, no
index that can panic, no raw integer operator and no unused `Result`.

A reviewer does not look for these faults. A reviewer checks what no tool can:

- The code does what its doc comment, the requirement and the design document say.
- A default or a saturation is the documented meaning. Look at each `unwrap_or(...)`,
  `saturating_*` and `wrapping_*`.
- A `match` arm of `_ =>` does not swallow a case that needs its own answer.
- A `let _ = ...` discards a result that truly has no one to report to.
- An atomic operation uses the right `Ordering`, and a compare-and-swap loop is bounded.
  The loom models cover only `ring.rs` and `masks.rs` of `hypha_shm`
  ([verification-plan.md](verification-plan.md)).
- A lock guard is not held across a call that can take long. A guard lives to the end of
  its scope, or to `drop(guard)`.
- A test asserts the rule, not only what the code does today.
- In an `unsafe` module, the `// SAFETY:` comment names a real reason
  ([rust-style.md](rust-style.md#rules-no-tool-enforces)).

## What Rust does not have

- No exceptions. A function that can fail returns `Result`. A panic aborts a shipped build.
- No null. A value that may be absent is an `Option`.
- No inheritance, no overloading, no default arguments.
- No implicit conversion, not even from `u32` to `u64`.
- No constructors. `Type::new(...)` is an ordinary function that returns the value.
- No header files. An item is declared once, where it is defined.

## The map from Rust to C++

| Rust | Nearest C++ | Difference |
|---|---|---|
| `let x = ...` | `const auto x = ...` | Constant unless written `let mut` |
| `T` passed or assigned | `std::move(t)` | The source cannot be used again; the compiler refuses it |
| `x.clone()` | A copy | Always written out |
| `&T` | `const T&` | Never null, never dangling |
| `&mut T` | `T&` | No other reference to the object exists while it lives |
| `Box<T>` | `std::unique_ptr<T>` | Never null |
| `Arc<T>` | `std::shared_ptr<const T>` | The count is atomic |
| `Vec<T>`, `String` | `std::vector<T>`, `std::string` | A `String` is UTF-8 |
| `&[T]`, `&mut [T]`, `&str` | `std::span<const T>`, `std::span<T>`, `std::string_view` | Checked against their owner's lifetime |
| `Option<T>` | `std::optional<T>` | Cannot be read without a check |
| `Result<T, E>` | `std::expected<T, E>` | An unused one fails the lint gate |
| `enum` with data | `std::variant` | `match` must cover every case |
| `trait` | A concept, or an abstract base class | See Traits below |
| `impl Drop for T` | `~T()` | Fields are destroyed in declaration order, not in reverse |
| `usize`, `u64`, `i64` | `std::size_t`, `std::uint64_t`, `std::int64_t` | |
| `const fn` | `constexpr` | |
| `const _: () = assert!(...)` | `static_assert` | |
| `#[must_use]` | `[[nodiscard]]` | |
| `fn f() -> !` | `[[noreturn]]` | |
| `#[cfg(test)]`, `#[cfg(target_os = "linux")]` | `#ifdef` | Applies to the one item below it |
| `#[derive(Debug, Clone, Copy, PartialEq)]` | `= default` members | Generates printing, copying and `==` |
| `name!(...)` | A macro | `matches!`, `assert!`, `debug_assert!`, `writeln!`, `vec!` |
| `///` and `//!` | Doxygen comments | `//!` documents the file it is in |

## Syntax that stops a C++ reader

A block's last expression, written without a semicolon, is its value. `return` is only for
leaving early. `if` and `match` are expressions too.

```rust
// crates/hypha_cycle/src/timer_schedule.rs
pub const fn replay_periods(fired: u32, missed_delta: u64) -> u64 {
    if fired == 0 { 0 } else { missed_delta.saturating_add(1) }
}
```

Methods are written in an `impl` block, apart from the `struct`. The first parameter says
what the call does to the object:

| Parameter | Meaning | C++ |
|---|---|---|
| `&self` | Reads the object | A `const` member function |
| `&mut self` | Changes the object | A non-`const` member function |
| `self` | Takes the object; the caller cannot use it afterwards | A `&&`-qualified member function |

`Self` is the type of the `impl` block. `Self { a, b }` builds a value from the variables
`a` and `b`. `Type { field: value, ..other }` takes the fields not named from `other`.

A second `let` with the same name declares a new variable that hides the first. This is
common and is not an assignment.

Privacy is by module, not by class. An item without `pub` is visible in its file and in
the modules below it. `pub(crate)` means the whole crate, and `pub` means other crates.
`mod ring;` declares the module in `ring.rs`. A module with submodules is `capture.rs`
plus the directory `capture/`. `crate::` names the root of the crate and `super::` the
parent module.

A trait's methods can be called only where the trait is imported. `use std::io::Write as _;`
imports the methods of `Write` without the name.

## Option, Result and the question mark

`?` after an expression means: on an error or an absent value, return it from this function
now; otherwise go on with the value. If the function's error type differs, `?` converts
the error through an `impl From<Inner> for Outer` block, such as the one for `PortError`
in `crates/hypha_node/src/status.rs`.

```rust
// crates/hypha_wire/src/frame.rs
pub fn verify<'a>(
    topic: TopicCode,
    header: &FrameHeader,
    slice: &'a [u8],
) -> Result<ParsedFrame<'a>, ParseError> {
    if header.magic != FRAME_MAGIC {
        return Err(ParseError::UnsupportedMagic);
    }
    let payload = usize::try_from(header.payload_len)
        .ok()
        .and_then(|len| slice.get(..len))
        .ok_or(ParseError::LengthMismatch)?;
    if integrity_code(topic, header, payload) != header.crc {
        return Err(ParseError::CrcMismatch);
    }
    Ok(ParsedFrame::accepted(header, payload))
}
```

Read the chain in the middle as four steps. Convert the length to `usize`, which can fail.
Turn the `Result` into an `Option`. Take the first `len` bytes of the slice, if it has that
many. Turn an absent value into the error `LengthMismatch`, and return it.

The helpers that appear most:

| Call | Meaning |
|---|---|
| `opt.map(f)` | `opt.transform(f)` |
| `opt.and_then(f)` | The same in C++23: `f` itself returns an `Option` |
| `opt.filter(pred)` | Keep the value only if `pred` holds |
| `opt.or(other)` | `opt` if it holds a value, else `other` |
| `opt.unwrap_or(v)` | `opt.value_or(v)` |
| `opt.map_or(v, f)` | `f(value)`, or `v` when absent |
| `opt.is_some_and(pred)` | Holds a value and `pred(value)` is true |
| `opt.as_ref()`, `opt.as_mut()` | Look at the value without moving it out |
| `opt.take()` | `std::exchange(opt, std::nullopt)` |
| `opt.get_or_insert(v)` | Store `v` if absent; return a reference to the value |
| `opt.cloned()` | An `Option<&T>` to an `Option<T>`, by copy |
| `opt.ok_or(e)` | An `Option` to a `Result` with the error `e` |
| `res.ok()` | A `Result` to an `Option`; the error is dropped |
| `cond.then_some(v)` | `cond ? std::optional(v) : std::nullopt` |
| `slice.get(i)`, `slice.get(a..b)` | A checked index or sub-slice, as an `Option` |

## Patterns: let-else, if let, match

A pattern takes a value apart and can fail to fit. `let ... else` is the early-return form:
the `else` block must leave the function.

```rust
// crates/hypha_cycle/src/capture.rs
pub fn supervise(&mut self, framework_now_nanos: i64) {
    let Some(supervision) = self.supervision.as_mut() else {
        return;
    };
    supervision.on_capture(framework_now_nanos, self.received_total, self.stale);
}
```

`if let Some(x) = opt { ... }` runs the block only when the pattern fits. It can be joined
to a condition: `if ready && let Some(x) = opt { ... }`. A slice has patterns too. This
line names the first four words and the rest, or returns when there are fewer than four:

```rust
// crates/hypha_shm/src/ring.rs
let [generation, head, tail, drops, entries @ ..] = words else {
    return None;
};
```

An `enum` case can carry data. `match` must cover every case, so a new case is a compile
error at each `match` without a `_ =>` arm.

```rust
// crates/hypha_node/src/status.rs
pub const fn failure(self) -> Option<Error> {
    match self {
        Self::Continue | Self::Stop => None,
        Self::ContinueAfter(error) | Self::StopAfter(error) | Self::Fail(error) => Some(error),
    }
}
```

`matches!(value, pattern)` is the same test as a `bool`.

## Lifetimes

`'a` is a name for how long a reference is valid. It changes nothing at run time. In
`verify` above, `slice: &'a [u8]` and `ParsedFrame<'a>` share the name. The result
therefore borrows from `slice`, not from `header`, and the compiler refuses a caller that
frees the slice while the frame is in use.

A struct with a lifetime is a view. It holds references and must not outlive what it
looks at:

```rust
// crates/hypha_shm/src/ring.rs
pub(crate) struct Ring<'a> {
    generation: &'a AtomicU64,
    head: &'a AtomicU64,
    tail: &'a AtomicU64,
    drops: &'a AtomicU64,
    entries: &'a [AtomicU64],
}
```

`'static` means valid for the whole run of the process. `'_` means the compiler works the
lifetime out. Most signatures carry no lifetime, because the compiler infers the usual cases.

## Traits, generics and closures

A trait is a set of functions a type provides. The `impl` for a type may stand in another
file, or in another crate, than the type.

```rust
// crates/hypha_cycle/src/timer_schedule.rs
pub trait Wake {
    fn next_wake(&self) -> Option<i64>;

    fn sliced(&self) -> bool {
        false
    }
}

impl Wake for Cadence {
    fn next_wake(&self) -> Option<i64> {
        Some(self.next_deadline().nanos())
    }
}
```

A trait is used in two ways:

| Written | Meaning | C++ |
|---|---|---|
| `fn f<T: Wake>(x: &T)` or `fn f(x: &impl Wake)` | One copy of `f` per type, resolved at compile time | A template constrained by a concept |
| `&dyn Wake`, `Box<dyn Wake>` | One `f`, a call through a table at run time | A reference or `unique_ptr` to an abstract base class |

A generic function is checked where it is written, not where it is used. An error never
comes from inside an instantiation.

`Send` and `Sync` are traits without functions. A `Send` type may move to another thread.
A `Sync` type may be shared between threads. The compiler derives them and refuses a
thread that takes a type without them.

A closure is `|arguments| expression`. It captures by reference unless written `move`.
A parameter of type `impl FnMut(u64)` takes any callable with that signature. `Fn` may be
called many times, `FnMut` may change what it captured, and `FnOnce` may be called once.

An iterator chain is lazy, like a C++ ranges pipeline. Nothing runs until a `for`, a
`collect` or a similar last step. `(0..count)` is the half-open range from 0 to `count`.

```rust
// crates/hypha_shm/src/ring.rs
(0..count)
    .filter_map(|at| self.entry(head.wrapping_add(at)))
    .map(|entry| entry.load(Ordering::Relaxed))
    .collect()
```

For each position, this takes the entry if it exists, loads its value, and collects the
values into a `Vec`.

## Ownership and destructors

A value has one owner. When the owner goes out of scope, `drop` runs. `drop(x)` ends a
value early.

```rust
// crates/hypha_shm/src/publisher/loan.rs
impl Drop for Loan {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            let local = slot.index();
            drop(slot);
            locked(&self.shared.port).unloan(self.serial, local);
        }
        self.shared.loans.fetch_sub(1, Ordering::AcqRel);
    }
}
```

The same file has `send_frame_sequenced(mut self, ...)`. It takes `self` by value, so
sending consumes the loan. A use of the loan after the send does not compile.

## Integers

There is no implicit conversion. `u64::from(x)` cannot lose a value. `u64::try_from(x)`
can fail and returns a `Result`. `x as u64` truncates silently; the house rules ask for
`try_from` on a value from outside.

Shipped code uses no raw `+`, `-` or `*` on integers. Each operation names what an
overflow does:

| Call | On overflow |
|---|---|
| `a.checked_add(b)` | Returns `None` |
| `a.saturating_add(b)` | Stays at the limit |
| `a.wrapping_add(b)` | Wraps, as unsigned arithmetic does in C++ |

The operators of `Time` and `Duration` in `hypha_time` saturate.

## Locks and atomics

A `Mutex<T>` holds its data. The data can be reached only through the guard, so no code
can touch it without the lock. hypha takes every mutex with `locked(&mutex)`
(`crates/hypha_core/src/lib.rs`); the `Drop` example above holds the guard for one call.

Atomics are those of C++. `head.load(Ordering::Acquire)` is
`head.load(std::memory_order_acquire)`. `compare_exchange` returns a `Result`: `Ok` with
the old value when the swap happened, `Err` with the value found when it did not.

## Unsafe code

`unsafe { ... }` marks an operation the compiler cannot check: a call into C, or a read
through a raw pointer (`*const T`, `*mut T`). Review such a block as you would review C++.
A comment above each block gives its reason. Outside the CRC kernels of `hypha_wire`, a
block holds one operation:

```rust
// crates/hypha_sys/src/clock.rs
let mut reading = libc::timespec { tv_sec: 0, tv_nsec: 0 };
// SAFETY: `reading` is a valid `timespec` for the call to fill. `CLOCK_MONOTONIC`
// exists on every supported system, so the call cannot fail.
unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut reading) };
```

## A reading order

Read from the bottom layer up. [architecture.md](architecture.md) §2.2 says what each
crate owns. Each crate's `src/lib.rs` starts with a module map.

| Step | Crate | Start with | What it teaches |
|---|---|---|---|
| 1 | `hypha_time` | `time.rs`, `duration.rs`, `cadence.rs` | Value types and saturating arithmetic |
| 2 | `hypha_wire` | `frame.rs` | `Result`, `?`, slices and lifetimes |
| 3 | `hypha_core` | `port/error.rs`, `frame_validation.rs` | Error enums and `match` |
| 4 | `hypha_cycle` | `history.rs`, `capture.rs`, `supervision.rs` | The cycle rules as plain state machines |
| 5 | `hypha_sys` | `clock.rs`, `shm.rs`, `bell.rs` | Every operating-system call and its `SAFETY` comment |
| 6 | `hypha_shm` | `ring.rs`, `masks.rs`, then `layout.rs`, `publisher/`, `subscriber.rs`, `wake.rs` | The lock-free transport; read [architecture/shm-transport.md](architecture/shm-transport.md) beside it |
| 7 | `hypha_node` | `safe.rs`, then `waitset/`, `cycle/tick.rs` | The runtime; traits and `dyn` in `timeline.rs` |
| 8 | `hypha_replay` | `lib.rs` | Simulated time behind the `timeline` traits |
| 9 | `hypha_ffi` | `boundary.rs`, then one wrapper file beside `include/hypha/hypha_ffi.h` | The C boundary and its raw pointers |

`hypha_log`, `hypha_msgdef`, `hypha_msggen` and `hypha_fieldbus` stand beside this path
and can be read in any order after step 3.

A unit test stands at the end of its file, or in a `tests.rs` beside it, under
`#[cfg(test)]`. A test of a crate's public functions is in the crate's `tests/` directory.
Read the tests of a function before the function: they state what it must do.

## Tools that help

- An editor with rust-analyzer shows the type of every `let` and every step of a chain
  beside the code. It also lists the types that implement a trait.
- `cargo doc --workspace --no-deps --open` builds the documentation of every crate from
  its doc comments.
