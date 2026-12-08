# Native shared-memory transport (hypha_shm)

Status: the transport of hypha on Linux and macOS (milestone 17, #572, #654). This note
holds its layout, invariants and decisions; the code and the other documents cite its
section numbers and requirement IDs.

## 1. Why

An assessor of a SIL 1 claim cannot argue freedom from interference for a large body of
third-party lock-free `unsafe` code that shares the node's address space. The wire layer
treats the transport as a black channel for message faults (`hypha_wire` CRC, topic code,
sequence, schema hash). The transport must also be small enough to argue that it cannot
corrupt the node itself: no stray write, no unbounded wait, no heap growth after open.

## 2. Scope

The transport carries samples between the processes of one host. It is not a network
transport. It does not change the wire frame, the QoS policies or the topic names.

## 3. Decisions

| Question | Decision |
|---|---|
| Platforms | `hypha_shm` runs on Linux and on macOS 14.4 or later (owner, 2026-12-07; section 4). `hypha_node` uses it on both. Windows is not supported. |
| New crate | `crates/hypha_shm`, depended on by `hypha_node` alone. It forbids `unsafe`. |
| Unsafe boundary | Every `unsafe` block is in `crates/hypha_sys`, module `shm` (mapping, atomic views, slot views, pre-allocation) and `bell` (the wait word and its wait and wake calls). |
| Shared policy | The backend-neutral rules (QoS policies, pool sizes, subscriber slots, stream names, the dispatch loop's types) are in `hypha_core::port`. |
| Registry | A directory per domain, serialized by `flock` on one lock file. No `registry.shm` table: a directory of small files is enough for O(streams) discovery and is readable with `ls`. |
| Growable pools | Supported: undeclared variable-size topics (`PointCloud2`, images) exist in every application. A growable publisher replaces its port with one of twice the slot size when a loan does not fit (section 6.5). `HYPHA_BOUNDED_MEMORY=1` refuses them. |
| Verification | loom models of the ring, masks and wake-up flag (6.6), Miri over the ring stress test, interleaving tests of every step pair of the ring, and the fault tests of section 9. |
| Threads | None. Every call runs on the caller's thread (FSR-14). |

## 4. Domain layout

The domain `d` lives in `/dev/shm/hypha-d/`; the domain without a name in `/dev/shm/hypha/`.
A directory name never begins another one's, so `hypha clean` removes one domain alone.

On macOS the root is `/tmp`: plain files on the disk's file system, mapped shared, in the same
layout. `com.apple.tmp_cleaner` deletes, daily at midnight, files of `/tmp` whose access,
modification and change times are all over 3 days old, so a domain idle that long loses files.
A new directory takes the group of `/tmp` (wheel), so only the UID of a domain directory is
checked. `preallocate` uses `fcntl(F_PREALLOCATE)`: it reserves bytes for the file, not a range.

```
/dev/shm/hypha-d/
  registry.lock            flock'ed exclusively for every change below; holds the id counter
  nodes/<id>.node          a node: name, pid, executable; flock'ed by its process while it lives
  streams/<key>/ctl        a stream's control segment: policy stamp, port tables, flags
  streams/<key>/p<id>      a publisher's segment: slot masks, rings, payload slots
  graph, graph.d/<id>      the domain graph event: an epoch, and a mark for each watcher
  waitsets/<id>.bell       a WaitSet's bell: one page with its wait word
  schemas/<topic hex>/<hash>  schema records
```

`<key>` is the hex MD5 of the stream's service name (`odom@<hash>`): a topic name may hold
any non-space character and be 238 bytes long, so it cannot be a file name. The control
segment stores the full name and an opener with another name is refused (a collision).

Every file is created with mode 0600 in a directory of mode 0700. Preflight refuses a
domain directory owned by another UID or GID, or open to a group or others: two users
cannot share a domain; a container must run as the same numeric UID and GID, sharing `/dev/shm`.

## 5. Control plane

### 5.1 Identifiers and liveness

Under the registry lock a process reads, increments and writes a 64-bit counter in
`registry.lock`. Node, port and WaitSet ids come from it, so no id repeats within a
domain's life.

A node creates its file as `nodes/<id>.node.new`, takes an exclusive `flock` on it, writes
it and renames it to `nodes/<id>.node`: a listed node file is always locked. It holds the
lock for its life. A
prober takes a shared lock without waiting: `EWOULDBLOCK` means alive, success means dead.
A node file that cannot be opened for another reason than its absence (no descriptor left) gives no answer and counts as alive.
The kernel drops the lock when the process dies in any way, SIGKILL included (SHM-C1).

### 5.2 Streams and ports

A stream's control segment holds:

- the stamp: policy, limits, creator node, topic, schema hash, full service name;
- a publisher table of `max_publishers` entries: state, node id, port id, slot size, slot count;
- a subscriber table of `subscriber_capacity` entries: state, generation, node id, port id, depth,
  observer flag, wake address, pending flag;
- two epochs, bumped on every change of each table.

The first endpoint creates the segment and stamps its policy; an opener that declares another policy is
refused with `QosMismatch` (the rules of `hypha_core::port::qos`). An opener refuses a header whose
tables or `max_depth` differ from the stamp (code 22), and a subscriber a publisher segment whose slots
or ring capacity differ from it. Table entries are added and removed under the registry lock only, so a
creation order is total: a publisher registered after a subscriber reads the subscriber in its first scan,
and a subscriber lists the publishers registered before it exactly. This replaces the SeqCst fences of `PublishersBefore` (SHM-C2).

### 5.3 Discovery and reclaim

`list_nodes` reads `nodes/` and probes each lock. `list_service_ports` reads each stream's
control segment once, under the shared registry lock. Both cost O(nodes + streams).

A node reclaims at creation its own name's dead runs and dead `_hyphacli_*` tools: table entries, publisher segments, node file, unheld bells, orphan graph marks, `ctl.new`, and the dead pid's `p<pid>-<n>.new` and `.tmp` files.
Adding a port to a stream under the registry write lock also probes each entry's node and frees entries and segments of dead nodes (#678); their node files stay until `hypha clean`.
A reclaimed subscriber entry gets a new generation when reused; each publisher then clears its bit from every slot mask and resets its ring before it delivers (SHM-P4).

## 6. Data plane

### 6.1 Publisher segment

One file per publisher port, sized whole. In normal deployments it is sparse: its control part is reserved with `posix_fallocate`
before it is mapped, each payload slot is reserved the first time the publisher claims it, and the publisher
claims the lowest free slot, so a pool costs the slots it held at once. In a bounded
deployment (`HYPHA_BOUNDED_MEMORY=1`), the whole segment (control and all payload slots)
is reserved up front at creation so no loan later invokes `posix_fallocate` or fails with
`ENOSPC`. A full `/dev/shm` fails the create or the loan with `ResourceLimit`; no write
can raise SIGBUS (SHM-D1).

```
[header][masks: slots x words AtomicU64][rings: subscriber_capacity x ring] | page | [slots]
```

- The control part is mapped read-write by the publisher and every subscriber.
- The payload part is mapped read-write by the publisher alone and `PROT_READ` by every
  subscriber, so a subscriber cannot corrupt a payload (SHM-D2).
- A slot is a frame header (56 bytes, the `hypha_wire` header) and the payload, aligned to 8.

The pool holds `subscribers x (depth + 2) + 1 + loans` slots (`PoolSize`). Nothing is allocated on the heap after the
port is open (SHM-D3); `/dev/shm` pages are, a slot at a time (SHM-D1).

### 6.2 Slot ownership

Each slot has an owner mask of `ceil((subscriber_capacity + 2) / 64)` words: bit `j` for
subscriber slot `j`, plus a loan bit and a latch bit. Rules:

- SHM-P1: only the publisher sets bits, and only on a slot whose mask is zero.
- SHM-P2: a holder clears only its own bit, with `fetch_and` (Release).
- SHM-P3: the publisher reuses a slot only after reading its mask as zero (Acquire), so
  every reader's last read happens before the write.
- SHM-P4: a dead or replaced subscriber `j` is reclaimed by clearing bit `j` in every mask.

A subscriber killed at any instruction leaves at most its own bit set on the slots it held
or had queued; SHM-P4 frees them (`fault_tests::kill`). The publisher never waits for a subscriber.

### 6.3 Safely-overflowing ring

Each (publisher, subscriber slot) pair has a ring of `depth` entries, a `head`, a `tail`
and a drop counter, all in the publisher's control part. `tail` is written by the publisher
alone. `head` is advanced by compare-and-swap by both sides: by the subscriber to take an
entry, by the publisher to evict the oldest one when the ring is full.

```
push(slot):                         pop():
  loop                                loop
    h = head.load(Acquire)              h = head.load(Acquire)
    if tail - h < depth: break          t = tail.load(Acquire)
    e = entry[h % depth].load()         if h == t: return None
    if head.cas(h, h+1, AcqRel):        e = entry[h % depth].load()
      release(e, bit j); drops += 1     if head.cas(h, h+1, AcqRel): return e
      break
  entry[tail % depth].store(slot)
  tail.store(tail + 1, Release)
```

- SHM-R1: the side whose CAS wins owns the entry; the other retries. An entry read by a
  loser may already be overwritten; it is discarded.
- SHM-R2: `head` and `tail` are 64-bit and only grow, so no ABA.
- SHM-R3: the payload and header writes happen before `tail`'s Release store; a pop reads
  `tail` with Acquire, so it sees a complete frame. The same holds for the evicted slot's
  bit, cleared after the winning CAS.
- SHM-R4: an eviction is counted in the ring's drop counter (and reported to the
  subscriber via wire sequence gaps).
- SHM-R5: a ring holding more than `depth` entries, or a push that loses its swap more
  than `depth` times, was written by a peer. A pop takes nothing from it, and the push
  empties it and logs a warning. A receive pops at most `depth` and logs one line.
  A pop reads `head`, `tail`, then `head` again: a push into a full ring moves both, and
  only a `head` that stood between the two reads gives a count the ring held.

### 6.4 Latch

A latched publisher keeps its last sent slot with the latch bit. When it finds a new
subscriber generation (on a send, or on `replay_latched` after a graph event), it pushes
that slot to the new ring before any newer slot. The flag `FLAG_LATCHED` and the
subscriber's history filter stay as they are.

### 6.5 Growable publishers

A growable publisher starts with slots of its initial payload. A loan that does not fit
prepares a new port with slots of the next power of two that fits, registers it, and retires
the old port: its entry stays readable until its rings are empty and every mask is zero, then
its segment is unlinked. A subscriber drains a retired port's ring before the new port's,
and looks at it again before it reads the new one, so one publisher's frames keep order. A retired port takes no frame: a loan that was out
at the growth moves to a slot of the current port when it is sent. The growth allocates; a
bounded publisher never grows. A port is prepared before the registry lock: `p<pid>-<n>.new`
is sized and reserved. The lock covers the id, the rename to `p<id>` and the entry. A loan
takes it for that, or to remove a drained port, never with the `ports` mutex held.

### 6.6 Ordering evidence

`scripts/loom.sh` runs `crates/hypha_shm/tests/loom.rs` on the code of `ring.rs`,
`masks.rs` and the entry words of `layout.rs`: SHM-R1..R4, SHM-P1..P4 with one and two
subscribers, the generation reset, the lock-free reads of a subscriber and a publisher
entry, a listing during a growth, the replay of a latched slot, the reader's order across
a growth (`first_in_order`), and SHM-W1, W2 with one and two senders (the flag steps of
`wake_entry` and the WaitSet scan). No preemption bound is set (two minutes). Loom orders
a store against the last access of its atomic only, so a model pops on a spawned thread
and pushes on the main one (`loom.rs`). A payload is a Relaxed word (a missing edge shows
as a stale read) and a loom `UnsafeCell` (a write not ordered after the last read fails the
model). Threads stand for processes: the words are one coherent `MAP_SHARED` mapping,
ordered by the same memory model. The waker's compare-and-swap is one word, so a detach
never undoes a newer attach. Miri runs the ring stress test under 32 seeds. Planted bugs
fail the models (2026-12-05, 2026-12-08): the flag taken before the word is read, an entry
read without its second generation check or with Relaxed loads, an entry's state stored
before its fields, a Relaxed clear, a reader with no second look at the earlier ports, an
epoch bumped before its entry, and a replayed slot written again before it is free.

Each ordering of `ring.rs` and `masks.rs` was weakened to Relaxed in turn (2026-12-04).
The models fail for the push and pop CAS, `tail`'s Release store, the pop's loads of `head`
and `tail`, the mask clear, and `is_free` (when the holder's bit and the loan bit lie in
different words, past 62 subscriber slots). The rest are kept:

- `generation`, `reset` and `is_empty`: defence in depth. A stale `head` loses the CAS.
- The mask set's AcqRel: `is_free` and the ring already order the slot.
- The push's load of `head`, the CAS failure Acquire and the pop CAS's Release: they
  forbid an entry read after its overwrite (load buffering). Neither loom nor Miri
  produces that, so this rests on the argument of SHM-R1, not on a test.

## 7. Wake-up and WaitSet

- One bell per WaitSet: the page of `waitsets/<id>.bell`, a 32-bit wait word and a closed
  flag. The owner `flock`s it for its life (SHM-C1) and on drop sets the flag and removes
  the file. A sender maps it at its first wake of the id (the only allocating wake, SHM-D3)
  and keeps it; a missing file, a closed flag or an unlocked file means the WaitSet is gone.
- A subscriber entry holds its WaitSet's id and a pending flag. A publisher, after a push:
  `if pending.swap(1) == 0 { word += 1; FUTEX_WAKE(word) }` (on macOS `os_sync_wait_on_address`
  and `os_sync_wake_by_address_all`, which need macOS 14.4). A subscriber with the flag raised
  costs no call; an idle one costs one (SHM-W1). A failed wake lowers the flag.
- The WaitSet reads the word, then `pending.swap(0)` on each attached entry, dispatches,
  then `FUTEX_WAIT`s on the value it read: a ring after the read ends the wait (SHM-W2).
  The wait ends at the earliest of the dispatcher's deadline and the periodic registrations'
  next ticks, or at a ring; with none due it has no limit. A stop signal's handler and a
  node's shutdown ring every bell of the process (`bell::ring_all`, a fixed table of words).
  Apple documents no `os_sync_*` call as async-signal-safe, so on macOS the handler only
  counts the ring and a wait ends after 1 s at most (`bell::os::STOP_POLL`).
- `StopHandle` sets the stop flag and rings the bell. A graph change bumps the epoch in
  `graph` and rings each bell marked in `graph.d/`; `GraphWatch::wait` has a bell of its own.

## 8. Unsafe boundary (hypha_sys)

| Item | Contract |
|---|---|
| `shm::AtomicMapping::map(file, offset, len)` | writable `mmap` viewed only as aligned `&[AtomicU64]` (no byte or mixed-width views); unmapped on drop. |
| `shm::ReadMapping::map(file, offset, len)` | `PROT_READ` `mmap` viewed only as initialized `&[u8]`; bytes change under the reader only if a writer breaks SHM-P1..P3. |
| `shm::SlotPool::map(file, offset, len, slot_size)` | writable payload `mmap` cut into slots; `slot_mut(index)` hands out one `&mut` per slot in the process via an in-process claim flag. |
| `shm::preallocate(file, offset, len)` | `posix_fallocate`. |
| `bell::Bell::map(file)`, `wait(seen, timeout)`, `ring()` | one shared page viewed only as two aligned `AtomicU32` words (ring counter, closed flag); `FUTEX_WAIT` while the counter holds `seen`; increment plus `FUTEX_WAKE`. |

## 9. Transport fault table (freedom from interference)

The tests are in `crates/hypha_shm/src/fault_tests`: `kill` (a peer killed with SIGKILL at
each step of a loan, a send, a receive and a release), `corruption` (chosen and seeded
values in every shared word), `churn` (endpoints joining and leaving while frames flow),
`storm` (peers killed wherever they are, and nodes that churn together), `crash` (a node ended
at each step that changes a file or a table) and `exhaust` (a node short of file descriptors).

| Fault the transport could cause | Prevented or detected by | Test |
|---|---|---|
| Corruption of a payload | Wire CRC (black channel); SHM-D2 (subscribers map payloads read-only) | `kill`, `churn` (every frame verified); `corruption` (the slots map read-only) |
| Corruption of the node's own memory | No `unsafe` in `hypha_shm`; `hypha_sys` views are bounds-checked; shared memory is never handed out as Rust-owned memory | `corruption` (any value, no panic) |
| Loss | Ring drop counter (SHM-R4) and sequence gaps (wire). A publisher that leaves takes the frames of a subscriber that has not mapped its port yet: it maps it at its next receive (#616) | `churn` (pushed = received + dropped + unmapped) |
| Repetition | Wire sequence; a ring entry is taken once (SHM-R1) | loom; `corruption` (cleared masks, a repeated entry) |
| Reordering | One ring per publisher, FIFO; retired ports drained first (6.5) | loom; `churn` |
| Delay | Frame send time and the input supervision of `hypha_cycle` | `hypha_cycle/tests/input_supervision.rs` |
| Masquerade, wrong topic | Wire topic code and schema hash; stream key verified on open; headers checked against the stamp | `corruption` (segment and control headers) |
| Stale latch | `FLAG_LATCHED` and the send time against the subscriber's creation | `hypha_core` `port::stream` (`is_unlatched_history`); `tests/latch_history.rs` |
| Slot leak | SHM-P2, SHM-P4 | loom; `kill`, `churn` (every slot free at the end) |
| Blocked publisher | The publisher never waits: full rings evict (6.3), a full pool returns `PoolExhausted` (FSR-06); SHM-R5 | `corruption` (ring words, all masks set); `kill` |
| SIGBUS | SHM-D1 | `kill` (a held sample outlives its unlinked segment) |
| Deadlock | Registry lock taken alone, with a timeout; no lock on the data path | `registry.rs` (a lock held past the timeout) |
| Heap growth | SHM-D3; growth only on a graph change or a growable resize | `hypha_ffi/tests/cycle_emission.rs` (a steady tick allocates nothing) |
| CPU overrun | Bounded dispatch turns; every loop on the data path is bounded by the ring depth or the pool size (SHM-R5) | `corruption` |

## 10. Requirements

| Requirement | Mechanism |
|---|---|
| FSR-01 | Publisher segments and rings across processes (6) |
| FSR-02 | One push of a slot index per subscriber ring; the payload is written once |
| FSR-03 | No copy; 56 bytes of frame header per slot, under the 128 limit |
| FSR-04 | Payload bytes untouched; schema hash in the frame header |
| FSR-05 | One stream per schema hash (by service name); wire check of the hash |
| FSR-06 | `PoolExhausted` and `LoanLimit` at once, no wait |
| FSR-07 | Latch slot (6.4) |
| FSR-12 | `try_receive` is a ring pop: no system call |
| FSR-13 | Every publisher wakes event-driven subscribers (7) |
| FSR-14 | No thread in `hypha_shm` |
| FSR-15 | Periodic registrations computed in the WaitSet, `missed` counted |
| FSR-22 | An observer is one more subscriber slot (reserved) |
| FSR-41 | Discovery reads the stream tables (5.3) |
