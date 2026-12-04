# Native shared-memory transport (hypha_shm)

Status: design of milestone 17 (#572), built on the branch `hypha-shm`. This note settles
the layout, the invariants and the decisions of `hypha_shm`. It is folded into the
architecture and safety documents once the transport has replaced iceoryx2 on Linux.

## 1. Why

`libhypha_ffi` runs a patched iceoryx2 tree inside every node. An assessor of a SIL 1
claim cannot argue freedom from interference for ~100k lines of third-party lock-free
`unsafe` code that shares the node's address space. The wire layer already treats the
transport as a black channel for message faults (`hypha_wire` CRC, topic code, sequence,
schema hash). What is missing is a transport small enough to argue that it cannot corrupt
the node itself: no stray write, no unbounded wait, no heap growth after open.

## 2. Baseline (measured 2026-12-04, `origin/develop` 0f8af00d)

| Measure | Value | Method |
|---|---|---|
| Third-party crates of `libhypha_ffi`, normal deps, `aarch64-unknown-linux-gnu` | 51 | `cargo tree -p hypha_ffi -e normal --target aarch64-unknown-linux-gnu --prefix none`, unique, minus `hypha*` |
| Of those, iceoryx2 crates | 22 | the same list, names containing `iceoryx2` |
| Raw `src/**/*.rs` lines of the 51 crates | 1,071,236 | every line of every `.rs` under each crate's `src/` |
| Raw lines of the 22 iceoryx2 crates | 112,344 | as above |
| `vendor/iceoryx2-cal` (patched copy) | 14,956 lines, 736 KB | `find vendor/iceoryx2-cal -name '*.rs'`, `du -sh` |
| `crates/hypha_iceoryx2` | 6,543 lines in `src/` | `wc -l` |

## 3. Decisions

| Question | Decision |
|---|---|
| Platforms | `hypha_shm` is Linux only. macOS and Windows keep `hypha_iceoryx2` as a compatibility backend (owner, 2026-12-04). `hypha_node` picks the backend at compile time by `target_os`. Linux builds no iceoryx2 crate. |
| New crate | `crates/hypha_shm`, depended on by `hypha_node` alone. It forbids `unsafe`. |
| Unsafe boundary | Every `unsafe` block is in `crates/hypha_sys`, module `shm` (mapping, atomic views, slot views, pre-allocation) and `poll` (the timed wait). |
| Shared policy | The backend-neutral rules (QoS policies, pool sizes, subscriber slots, stream names, the dispatch loop's types) move to `hypha_core::port`, so the two backends cannot drift. |
| Registry | A directory per domain, serialized by `flock` on one lock file. No `registry.shm` table: a directory of small files is enough for O(streams) discovery and is readable with `ls`. |
| Growable pools | Kept in v1: undeclared variable-size topics (`PointCloud2`, images) exist in every application. A growable publisher replaces its port with one of twice the slot size when a loan does not fit (section 6.5). `HYPHA_BOUNDED_MEMORY=1` refuses them, as today. |
| loom | Not added (no new dependency). Verification: Miri on the in-memory pool and ring, deterministic interleaving tests of every step pair of the ring, an ARM64 stress test, and a multi-process SIGKILL test. |
| Performance margin | Publish-to-receive latency and throughput within 20 % of `hypha_iceoryx2` on the same host, for 64 B and 1 MB payloads. A worse result is a no-go. |
| Threads | None. Every call runs on the caller's thread (FSR-14). |

## 4. Domain layout

The domain `d` lives in `/dev/shm/hypha-d/`; the domain without a name in `/dev/shm/hypha/`.
A directory name never begins another one's, so `hypha clean` removes one domain alone.

```
/dev/shm/hypha-d/
  registry.lock            flock'ed exclusively for every change below; holds the id counter
  nodes/<id>.node          a node: name, pid, executable; flock'ed by its process while it lives
  streams/<key>/ctl        a stream's control segment: policy stamp, port tables, flags
  streams/<key>/p<id>      a publisher's segment: slot masks, rings, payload slots
  graph                    the domain graph event: an epoch and the wake addresses of watchers
  waitsets/<id>.sock       a WaitSet's datagram socket
  schemas/<topic hex>/<hash>  schema records, as today
```

`<key>` is the hex MD5 of the stream's service name (`odom@<hash>`): a topic name may hold
any non-space character and be 238 bytes long, so it cannot be a file name. The control
segment stores the full name and an opener with another name is refused (a collision).

Every file is created with mode 0600 in a directory of mode 0700. Preflight refuses a
domain directory owned by another UID or GID: two users cannot share a domain, and a
container must run as the same numeric UID and GID and share `/dev/shm` (one mount).

## 5. Control plane

### 5.1 Identifiers and liveness

Under the registry lock a process reads, increments and writes a 64-bit counter in
`registry.lock`. Node, port and WaitSet ids come from it, so no id repeats within a
domain's life.

A node creates `nodes/<id>.node` and holds an exclusive `flock` on it for its life. A
prober takes a shared lock without waiting: `EWOULDBLOCK` means alive, success means dead.
The kernel drops the lock when the process dies in any way, SIGKILL included (SHM-C1).

### 5.2 Streams and ports

A stream's control segment holds:

- the stamp: policy name and limits, creator node, topic, schema hash, full service name;
- a publisher table of `max_publishers` entries: state, node id, port id, slot size, slot
  count;
- a subscriber table of `subscriber_capacity` entries: state, generation, node id, port id,
  depth, observer flag, wake address, pending flag;
- two epochs, bumped on every change of each table.

The first endpoint creates the segment and stamps its policy; an opener that declares
another policy is refused with `QosMismatch` (unchanged rules, `hypha_core::port::qos`).
Table entries are added and removed under the registry lock only, so a creation order is
total: a publisher registered after a subscriber reads the subscriber in its first scan,
and a subscriber lists the publishers registered before it exactly. This replaces the
SeqCst fences of `PublishersBefore` (SHM-C2).

### 5.3 Discovery and reclaim

`list_nodes` reads `nodes/` and probes each lock. `list_service_ports` reads each stream's
control segment once, under the shared registry lock. Both cost O(nodes + streams).

A node reclaims, at creation, its own name's dead runs and dead `_hyphacli_*` tools: it
removes their table entries, their publisher segments and their node file. Other dead
nodes stay listed as dead until `hypha clean`. A subscriber entry that is reclaimed gets a
new generation when reused; each publisher then clears that subscriber's bit from every
slot mask and resets its ring before it delivers to the new one (SHM-P4).

## 6. Data plane

### 6.1 Publisher segment

One file per publisher port, sized whole. In normal deployments it is sparse, as
iceoryx2's are: its control part is reserved with `posix_fallocate` before it is mapped,
each payload slot is reserved the first time the publisher claims it, and the publisher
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
- A slot is a frame header (56 bytes, the `hypha_wire` header) and the payload, aligned
  to 8.

The pool holds `subscribers x (depth + 2) + 1 + loans` slots, the same count as before, so
`PoolSize` and its documentation do not change. Nothing is allocated on the heap after the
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
or had queued; SHM-P4 frees them. The publisher never waits for a subscriber.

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

### 6.4 Latch

A latched publisher keeps its last sent slot with the latch bit. When it finds a new
subscriber generation (on a send, or on `replay_latched` after a graph event), it pushes
that slot to the new ring before any newer slot. The flag `FLAG_LATCHED` and the
subscriber's history filter stay as they are.

### 6.5 Growable publishers

A growable publisher starts with slots of its initial payload. A loan that does not fit
opens a new port with slots of the next power of two that fits, registers it, and retires
the old port: the old port's entry stays readable until its rings are empty and every mask
is zero, then the old segment is unlinked. A subscriber drains a retired port's ring before
the new port's, so the order of one publisher's frames holds. The growth allocates; a
bounded publisher never grows.

### 6.6 Ordering evidence

`scripts/loom.sh` runs `crates/hypha_shm/tests/loom.rs`: SHM-R1..R4, SHM-P1..P4 and the
generation reset under every interleaving within a preemption bound of 3. A payload is a
Relaxed word (a missing edge shows as a stale read) and a loom `UnsafeCell` (a write not
ordered after the last read fails the model). `scripts/miri.sh` runs the ring stress test
under 32 seeds as well.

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

- One non-blocking `AF_UNIX` datagram socket per WaitSet, bound to `waitsets/<id>.sock`.
- An event-driven subscriber entry holds its WaitSet's id and a pending flag.
- A publisher, after a push: `if pending.swap(1) == 0 { sendto(socket) }`. `EAGAIN` means
  the socket already holds a datagram, so the WaitSet wakes anyway (SHM-W1).
- The WaitSet: drain the socket, then `pending.swap(0)` on each attached entry and mark the
  ready ones, then dispatch. The drain comes first, so a send after the scan leaves a
  datagram and the next wait returns at once (SHM-W2).
- The wait is `ppoll` with a nanosecond timeout: the earliest of the dispatcher's deadline,
  the periodic registrations' next ticks, and the 1 s backstop. No timerfd, no epoll: one
  file descriptor per WaitSet.
- `StopHandle` sets the stop flag and sends one datagram to the socket.
- The graph event: `graph` holds an epoch and a table of watcher sockets. Creating or
  dropping an endpoint bumps the epoch and wakes every watcher. `GraphWatch::changed`
  compares the epoch; `GraphWatch::wait` waits on a socket of its own.

## 8. Unsafe boundary (hypha_sys)

| Item | Contract |
|---|---|
| `shm::AtomicMapping::map(file, offset, len)` | writable `mmap` viewed only as aligned `&[AtomicU64]` (no byte or mixed-width views); unmapped on drop. |
| `shm::ReadMapping::map(file, offset, len)` | `PROT_READ` `mmap` viewed only as initialized `&[u8]`; bytes change under the reader only if a writer breaks SHM-P1..P3. |
| `shm::SlotPool::map(file, offset, len, slot_size)` | writable payload `mmap` cut into slots; `slot_mut(index)` hands out one `&mut` per slot in the process via an in-process claim flag. |
| `shm::preallocate(file, offset, len)` | `posix_fallocate`. |
| `poll::wait_readable(fd, timeout)` | `ppoll` of one descriptor. |

## 9. Transport fault table (freedom from interference)

| Fault the transport could cause | Prevented or detected by |
|---|---|
| Corruption of a payload | Wire CRC (black channel); SHM-D2 (subscribers map payloads read-only) |
| Corruption of the node's own memory | No `unsafe` in `hypha_shm`; `hypha_sys` views are bounds-checked; shared memory is never handed out as Rust-owned memory |
| Loss | Ring drop counter (SHM-R4) and sequence gaps (wire) |
| Repetition | Wire sequence; a ring entry is taken once (SHM-R1) |
| Reordering | One ring per publisher, FIFO; retired ports drained first (6.5) |
| Delay | Frame send time and the input supervision of `hypha_cycle` |
| Masquerade, wrong topic | Wire topic code and schema hash; stream key verified on open |
| Stale latch | `FLAG_LATCHED` and the send time against the subscriber's creation |
| Slot leak | SHM-P2, SHM-P4 |
| Blocked publisher | The publisher never waits: full rings evict (6.3), a full pool returns `PoolExhausted` (FSR-06) |
| SIGBUS | SHM-D1 |
| Deadlock | Registry lock taken alone, with a timeout; no lock on the data path |
| Heap growth | SHM-D3; growth only on a graph change or a growable resize |
| CPU overrun | Bounded dispatch turns; every loop on the data path is bounded by the ring depth or the pool size |

## 10. Requirements

| Requirement | Mechanism |
|---|---|
| FSR-01 | Publisher segments and rings across processes (6) |
| FSR-02 | One push of a slot index per subscriber ring; the payload is written once |
| FSR-03 | No copy; 56 bytes of frame header per slot, under the 128 limit |
| FSR-04 | Payload bytes untouched; schema hash in the frame header |
| FSR-05 | One stream per schema hash (unchanged naming); wire check of the hash |
| FSR-06 | `PoolExhausted` and `LoanLimit` at once, no wait |
| FSR-07 | Latch slot (6.4) |
| FSR-12 | `try_receive` is a ring pop: no system call |
| FSR-13 | Every publisher wakes event-driven subscribers (7) |
| FSR-14 | No thread in `hypha_shm` |
| FSR-15 | Periodic registrations computed in the WaitSet, `missed` counted |
| FSR-22 | An observer is one more subscriber slot (reserved, unchanged) |
| FSR-41 | Discovery reads the stream tables (5.3) |

## 11. Go/no-go (measured 2026-12-04)

`cargo bench -p hypha_sdk` on aarch64 Linux (OrbStack VM, 4 GiB `/dev/shm`), this branch
against `4d42d584`, the same tree with `hypha_node` still on iceoryx2. Medians:

| Bench | iceoryx2 | hypha_shm |
|---|---|---|
| `dispatch/publish_to_callback` (4 B) | 11.1 µs | 2.7 µs |
| `dispatch/publish_to_callback_beside_32_idle` | 96.8 µs | 4.5 µs |
| `dispatch/empty_run_1_subscription` | 9.6 µs | 0.58 µs |
| `dispatch/empty_run_33_subscriptions` | 79.6 µs | 2.4 µs |
| `large_frame/5MiB/publish` | 228 µs | 248 µs (second run; the first, 305 µs, was noisy) |
| `large_frame/5MiB/receive` | 90 µs | 88 µs |
| `large_frame/15MiB/*` | 833 µs / 276 µs | refused: 649 slots of 15 MiB need 10.2 GB |

Go: small messages are 4 to 30 times faster, and a large frame is within 10 %; its cost is
the copy and the CRC, the same in both. `libhypha_ffi` on Linux depends on 13 third-party
crates instead of 73, and `vendor/iceoryx2-cal` is removed (upstream `iceoryx2-cal` is
used on macOS and Windows).

Pool reservation: normal deployments use sparse segments (slots reserved on first use,
lowest free slot first, so `nav2d` holds ~9 MB of `/dev/shm`), while bounded deployments
(`HYPHA_BOUNDED_MEMORY=1`) reserve the entire segment up front at creation.
