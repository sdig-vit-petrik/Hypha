# hypha_shm agent rules

The native shared-memory transport of Linux and macOS: segments, rings, the domain registry, WaitSet wake-ups, QoS and loans. Only `hypha_node` depends on it, through its module `backend`. The root `AGENTS.md` applies as well. The architecture and its requirement IDs (SHM-P, SHM-R, SHM-W, SHM-C, SHM-D) are in `docs/architecture/shm-transport.md`.

- The crate forbids `unsafe`. A mapping, a lock or a wait that needs an OS call goes through `hypha_sys` (`shm`, `bell`).
- Change a table of a stream's control segment only under the registry's write lock (SHM-C2). Drop every value that takes the registry lock itself (`SchemaRelease`, a `StreamEntry`, a publisher's `Shared`) after the lock is released: a second lock of the same process waits for 2 s and fails.
- A read of the domain that changes nothing, a listing, runs through `registry::read_unlocked` and takes no lock; a change takes the write lock, which keeps the listing epoch.
- A change of a word layout in `layout.rs` changes the magic numbers in the same change.
- A chunk is reserved whole with `posix_fallocate` before it is mapped (`chunk.rs`); on 4 KiB pages a region's second page only once a slot chunk needs it. Never write or read a page that is not reserved. A port's rules are `SHM-K1` to `K6` (shm-transport §6.5).
- Its tests run on Linux and macOS. A test that needs `/proc` is Linux only. Run them in a `t_` domain with `cargo nextest`.
- The `WaitSet`'s wait and a subscriber's creation stamp read no clock of their own: the wait reads it through the session's `Pace` (`hypha_core::port::dispatch`), the stamp from the session's steady source. `scripts/check-size-and-boundaries.sh` (rule 1b) refuses a clock read in `waitset.rs` and `subscriber*`. A new wait or stamp that ends in a node's ages or deadlines takes the same route.
