# Native shared-memory transport (`hypha_shm`)

Part of [Architecture](../architecture.md).

`hypha_shm` is the native shared-memory transport of hypha on Linux and macOS (14.4 or
later). Fault modes and requirements are in [failure-analysis.md](../failure-analysis.md)
and [traceability.md](../traceability.md).

## 1. Freedom from interference

An assessor of a SIL 1 claim cannot argue freedom from interference for a large body of
third-party lock-free `unsafe` code that shares the node's address space. The wire layer
treats the transport as a black channel for message faults (`hypha_wire` CRC, topic code,
sequence, schema hash). The transport must also be small enough to argue that it cannot
corrupt the node itself: no stray write, no unbounded wait, no heap growth after open.

## 2. Scope

The transport carries samples between the processes of one host. It is not a network
transport. It does not change the wire frame, the stream shape or the topic names.

## 3. Architecture choices

| Area | Choice |
|---|---|
| Platforms | `hypha_shm` runs on Linux and on macOS 14.4 or later (section 4). `hypha_node` uses it on both. Windows is not supported. |
| Crate | `crates/hypha_shm`, depended on by `hypha_node` alone. It forbids `unsafe`. |
| Unsafe boundary | Every `unsafe` block is in `crates/hypha_sys`, module `shm` (mapping, atomic views, slot views, pre-allocation) and `bell` (the wait word and its wait and wake calls) (section 8). |
| Shared rules | The backend-neutral rules (the stream shape, pool sizes, subscriber slots, stream names, the dispatch loop's types) are in `hypha_core::port`. |
| Registry | A directory per domain, serialized by `flock` on one lock file. No `registry.shm` table: a directory of small files is enough for O(streams) discovery and is readable with `ls`. |
| Growing pools | A port holds the slots its subscribers need. A publisher replaces its port with one of twice the slot size when a loan does not fit, and with one sized to its subscribers when they need more or a quarter of it (section 6.5). |
| Verification | loom models of the ring, masks and wake-up flag (section 6.6), Miri over the ring stress test, interleaving tests of every step pair of the ring, and the fault tests (`crates/hypha_shm/src/fault_tests`: `kill`, `corruption`, `churn`, `storm`, `crash`, `exhaust`; [failure-analysis.md](../failure-analysis.md)). |
| Threads | None. Every call runs on the caller's thread (FSR-14). |

## 4. Domain layout

The domain `d` lives in `/dev/shm/hypha-d/`; the domain without a name in `/dev/shm/hypha/`.
A directory name never begins another one's, so `hypha clean` removes one domain alone.

On macOS the root is `/tmp`: plain files on the disk's file system, mapped shared, in the same
layout. `com.apple.tmp_cleaner` deletes, daily at midnight, files of `/tmp` whose access,
modification and change times are all over 3 days old, so a domain idle that long loses files.
A new directory takes the group of `/tmp` (`wheel`), so only the UID of a domain directory is
checked. `preallocate` uses `fcntl(F_PREALLOCATE)`: it reserves bytes for the file, not a range.

```text
/dev/shm/hypha-d/
  registry.lock            flock'ed exclusively for every change below; a mapped table: id
                           counter, magic, listing epoch, release wake word
  bells                    shared bell table: domain graph epoch and 512 cache-line bell slots
  nodes/<id>.node          a node: name, pid, executable; flock'ed by its process while it lives
  streams/<key>/ctl        a stream's control segment: name, port tables, flags
  streams/<key>/p<id>      a publisher's segment: slot masks, rings, payload slots
  schemas/<topic md5>_<hash>  schema records
```

`<key>` is the hex MD5 of the stream's service name (`odom@<hash>`): a topic name may hold
any non-space character and be 238 bytes long, so it cannot be a file name. The control
segment stores the full name and an opener with another name is refused (a collision).

Every file is created with mode 0600 in a directory of mode 0700. Preflight refuses a
domain directory owned by another UID or GID, or open to a group or others: two users
cannot share a domain; a container must run as the same numeric UID and GID, sharing `/dev/shm`.

## 5. Control plane

### 5.1 Identifiers and liveness

Under the registry lock a process reads, increments and writes a 64-bit counter, the first
8 bytes of `registry.lock`. Node, port and WaitSet ids come from it, so no id repeats within a
domain's life.

`registry.lock` is mapped as a table of one bell slot (magic `HYREG001`). A holder rings the
slot when it releases the `flock`. A waiter reads the slot, tries the lock, and sleeps on the
slot until a ring, so nobody polls. A holder that died rings nothing, and the kernel has
dropped its `flock`; its waiters try again after 100 ms. A waiter gives up after 2 s (code 20).
A file with another magic is refused (code 22).

A node creates its file as `nodes/<id>.node.new`, takes an exclusive `flock` on it, writes
it and renames it to `nodes/<id>.node`: a listed node file is always locked. It holds the
lock for its life. A prober takes a shared lock without waiting: `EWOULDBLOCK` means alive,
success means dead. A node file that cannot be opened for another reason than its absence (no
descriptor left) gives no answer and counts as alive. The kernel drops the lock when the process
dies in any way, SIGKILL included (`SHM-C1`).

### 5.2 Streams and ports

A stream's control segment holds:

- the header: table sizes, the deepest queue (256), schema hash, and a text of the full service
  name and the creator node (control magic `HYCTL003`);
- a publisher table of 128 entries, the 64 publishers a stream admits and 64 for retired ports
  that drain (§6.5): state, node id, port id, logical publisher id. A publisher keeps one
  retired port at most, so the table never refuses a growth or one of the 64 publishers;
- a subscriber table of 64 entries: state, generation, node id, port id, depth, wake handle,
  pending flag;
- two epochs, bumped on every change of each table.

Every stream has the one shape of `hypha_core::port::qos`, so any endpoint opens what another
created, a publisher or a subscriber alike. An opener refuses a header whose magic, tables or
deepest queue differ from its own build's (`Backend`, status 6, with a line that names the
segment), and a subscriber refuses a publisher segment
whose ring capacity differs from it. A process of abi.revision 44 (`HYCTL002`) and one of 45 cannot
share a domain: run `./clean-shm.sh` or `hypha clean` after an upgrade. Table entries are added and removed under the registry
lock only, so creation order is total: a publisher registered after a subscriber reads the subscriber
in its first scan, and a subscriber lists the publishers registered before it exactly. This replaces
the `SeqCst` fences of `PublishersBefore` (`SHM-C2`).

### 5.3 Discovery and reclaim

`list_nodes` reads `nodes/` and probes each lock. `list_service_ports` reads each stream's
control segment once, without the registry lock. Both cost O(nodes + streams).

A writer makes the table's epoch odd when it takes the lock and even when it lets it go. A
writer that died leaves it odd, and the next writer keeps it odd until it is done. A listing
reads the epoch before and after its read, and keeps an answer read between one even epoch
and the same. Otherwise it reads again, at most 3 times, sleeping on the release word while
the epoch is odd. Then it reads under the shared lock. A listing therefore never keeps a node
from starting, and a stream of changes never keeps a listing from an answer.

A node reclaims at creation its own name's dead runs and dead `_hyphacli_*` tools: table entries,
publisher segments, node file, unheld bells, orphan graph marks, `ctl.new`, and the dead pid's
`p<pid>-<n>.new` and `.tmp` files.
Adding a port to a stream under the registry write lock also probes each entry's node and frees
entries and segments of dead nodes; their node files stay until `hypha clean`.
A reclaimed subscriber entry gets a new generation when reused; each publisher then clears its bit
from every slot mask and resets its ring before it delivers (`SHM-P4`).

## 6. Data plane

### 6.1 Publisher segment

One file per publisher port, sized whole. It is sparse: its control part is
reserved with `posix_fallocate` before it is mapped, each payload slot is reserved the first time
the publisher claims it, and the publisher claims the lowest free slot, so a pool costs the slots
it held at once. A full `/dev/shm` fails the create or the loan with `ResourceLimit`; no
write can raise SIGBUS (`SHM-D1`).

```text
[header + pub_flags] | page | [sub 0: ring + holds] | page | ... | [sub N-1: ring + holds] | page | [slots]
```

- Page 0 (header and publisher-private loan/latch flags, magic `HYPUB002`) is mapped read-write
  by the publisher alone; subscribers read the header once with `read_exact_at` and never map
  page 0 writable.
- Each subscriber slot `j` has its own page-aligned control region holding subscriber `j`'s ring
  and slot-hold bitset (`ceil(slots / 64)` `AtomicU64` words). The publisher maps all regions
  read-write; subscriber `j` maps only its own region `[sub_offset(j)..+sub_region_bytes)`
  read-write, so a stray write in subscriber A cannot corrupt the header, publisher loan/latch
  bits, or subscriber B's ring or hold bits (`SHM-D2`).
- The payload part is mapped read-write by the publisher alone and `PROT_READ` by every
  subscriber, so a subscriber cannot corrupt a payload (`SHM-D2`).
- A slot is a frame header (56 bytes, the `hypha_wire` header) and the payload, aligned to 8.

A port holds the slots its subscribers need: each one's queue plus 2, plus 1 for the latch and the
loans (`qos::pool_samples_for`). It holds one subscriber region for each subscriber slot up to
the highest in use. A publisher's first port, with no subscriber yet, holds what one subscriber of
the default queue (32) needs. A queue holds at most 64 MiB of samples in one port
(`qos::MAX_QUEUE_BYTES`): a subscriber's queue in a port is `min(depth, max(1, 64 MiB / slot
size))` (`qos::effective_queue`). The publisher sizes the port and pushes to the ring by that
queue; a full queue drops its oldest frame and counts it (`SHM-R4`), as any full queue. The
publisher logs one warning per subscriber slot and port that names the depth asked, the queue
held to and the message size. A publisher holds 1 to 64 loans (`qos::MAX_LOANED_SAMPLES`); more
are refused with `ResourceLimit`. The worst case, `64 x (256 + 2) + 1 + loans` slots and 64 regions
(`qos::worst_case_pool_samples`), is the most a port grows to (§6.5). Nothing is allocated on
the heap after the port is open (`SHM-D3`); `/dev/shm` pages are, a slot at a time (`SHM-D1`).

### 6.2 Slot ownership

Ownership is split across hardware-isolated regions: publisher-private loan and latch bits
(`ceil(slots / 32)` `AtomicU64` words on page 0, 2 bits per slot) and one private hold bitset
(`ceil(slots / 64)` `AtomicU64` words) inside each subscriber slot's own page-aligned region.
Rules:

- `SHM-P1`: only the publisher sets bits, and only on a slot it claimed from zero.
- `SHM-P2`: a subscriber clears only its own hold bit in its own page, with `fetch_and` (`Release`).
- `SHM-P3`: the publisher reuses a slot only after reading zero (`Acquire`) in its own loan/latch
  bits and in every subscriber's hold bit for that slot, so every reader's last read happens
  before the write.
- `SHM-P4`: a dead or replaced subscriber `j` is reclaimed by zeroing subscriber `j`'s hold
  bitset.

A subscriber killed at any instruction leaves at most its own bit set on the slots it held
or had queued; `SHM-P4` frees them (`fault_tests::kill`). The publisher never waits for a subscriber.

### 6.3 Safely-overflowing ring

Each (publisher, subscriber slot) pair has a ring of `depth` entries, a `head`, a `tail`
and a drop counter, all in the publisher's control part. `tail` is written by the publisher
alone. `head` is advanced by compare-and-swap by both sides: by the subscriber to take an
entry, by the publisher to evict the oldest one when the ring is full.

```text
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

- `SHM-R1`: the side whose CAS wins owns the entry; the other retries. An entry read by a
  loser may already be overwritten; it is discarded.
- `SHM-R2`: `head` and `tail` are 64-bit and only grow, so no ABA.
- `SHM-R3`: the payload and header writes happen before `tail`'s `Release` store; a pop reads
  `tail` with `Acquire`, so it sees a complete frame. The same holds for the evicted slot's
  bit, cleared after the winning CAS.
- `SHM-R4`: an eviction is counted in the ring's drop counter (and reported to the
  subscriber via wire sequence gaps).
- `SHM-R5`: a ring holding more than its capacity, or a push or pop that loses its swap more
  than its capacity times, was written by a peer. A pop takes nothing from it (`None`), and a
  push evicts excess entries until `queued < depth` (or empties it and logs a warning when
  corrupt). A receive pops at most `depth` and logs one line.
  A pop reads `head`, `tail`, then `head` again: a push into a full ring moves both, and
  only a `head` that stood between the two reads gives a count the ring held.

### 6.4 Latch

A latched publisher keeps its last sent slot with the latch bit. When it finds a new
subscriber generation (on a send, or on `replay_latched` after a graph event), it pushes
that slot to the new ring before any newer slot. The flag `FLAG_LATCHED` and the
subscriber's history filter stay as they are.

### 6.5 Growing ports

A publisher replaces its port at a loan, by the one replacement below (`publisher/growth.rs`). A
loan first takes the changes of the subscriber table. The port is replaced when a loan does not fit
its slots, when its subscribers need more slots or more regions than it has, or when it holds four
times the slots or the regions they need (`SHRINK_FACTOR`). The replacement takes the slots they
need, at least those of a first port, and the regions up to the highest slot in use rounded up to
4, at most 64: slots and regions in one step. A port between the need and four times it stays, so
subscribers that come and go do not replace it each time.

A port serves a subscriber slot when the slot has a region and the pool still covers its queue: its
slots are the port's, less the latch, the loans and the queues of the slots it serves already. A
slot served once stays served for its subscriber's generation. So the pool never runs out for the
slots a port serves, and a subscriber that joins never takes slots from one already served.

What the publisher guarantees:

- A subscriber served by the current port gets every frame sent, or a counted drop of its own
  full queue (`SHM-R4`).
- A subscriber that the current port does not serve gets no frame from it: one past its regions, or
  one whose queue its pool cannot cover. It gets frames from the next port, from the next loan on.
  A subscriber that joins between a loan and that loan's send is not in the regions the loan's port
  was checked for: it may miss that one frame, and no counter counts it.
- A replacement that fails never stops a send that fits the current port: the current port keeps
  serving, and the subscriber it cannot hold waits. A failure is a refused `/dev/shm` reservation, a
  mapping refused with `ENOMEM` or `EAGAIN` (`ResourceLimit`), or a table with no free entry. The
  publisher warns at most once a second, naming the topic, the current and the wanted size and the
  cause. It tries again after 1, 2, 4 … up to 1024 loans that want a replacement, never at each.
  Only a loan larger than the current slots fails when its growth fails, with the growth's error.
- `PoolExhausted` stays for loans held past the pool, and `LoanLimit` for loans past the
  publisher's own limit.

A growable publisher starts with slots of its initial payload. A loan that does not fit prepares a
new port with slots of the next power of two that fits; a bounded publisher's slots never grow in
size. A replacement checks the free space of `/dev/shm` as a first port does, and warns. It
registers the new port under the same logical publisher id (#761), transfers any latched sample to
the new port without duplicating it to existing subscribers, and retires the old port. A retired
port takes no frame: a loan that was out at the replacement moves to a slot of the current port
when it is sent.

A publisher keeps one retired port at most. Once every active subscriber ring of a retired port is
empty, its table entry is freed and its segment is unlinked. A replacement that finds a retired port
left removes it first, drained or not, under the same registry lock that places the new port: it
frees the entry and unlinks the segment. A subscriber that has the removed port mapped keeps its
mapping and its held samples (`SHM-D1`) and reads what the port queued for it. A subscriber that
never mapped it loses those frames: the logical publisher id stays the same across ports, so its
next frame shows the loss as a sequence gap, counted in the subscriber's missing sequences. The
publisher logs a warning with the frames the removed port still queued. A subscriber's reader of a
port no longer listed goes once its ring is empty, without an error. So a publisher holds two table
entries at most, and the 128 entries hold 64 publishers and their retired ports.

A subscriber drains a retired port's ring before the new port's, and looks at it again before it
reads the new one, so one publisher's frames keep order. Each look of a receive starts at the first
port (`take_in_order` in `ring.rs`), grouped by logical publisher id so independent publishers on
one node do not hold each other back. A port with frames the receive cannot take now holds back the
later ports of its logical publisher until the receive ends: its reader holds the most samples it
may (`BorrowLimit`), its queue's depth of pops gave nothing to take, or its segment is not open yet.
A listing of the publisher table counts only when the epoch is the same after it as before;
otherwise it is made again. A port is prepared before the registry lock: `p<pid>-<n>.new` is sized
and reserved. The lock covers the removal of the retired port, the id, the rename to `p<id>` and the
entry. A loan takes it for that, or to remove a drained port, never with the `ports` mutex held. A
replacement creates and maps a segment and costs what that costs on the host; it allocates.

### 6.6 Ordering evidence

`scripts/loom.sh` runs `crates/hypha_shm/tests/loom.rs` (with `tests/loom/order.rs`) on the code of `ring.rs`, `masks.rs` and
the entry words of `layout.rs`: `SHM-R1`..`R4`, `SHM-P1`..`P4` with one and two subscribers, the
generation reset, the lock-free reads of a subscriber and a publisher entry, a listing during a
growth or across two adds, the replay of a latched slot, the reader's order across a growth and
past a skipped frame (`take_in_order`), commit-time sequencing across concurrent senders, and `SHM-W1`, `W2` with one and two senders (the flag
steps of `wake_entry` and the `WaitSet` scan). No preemption bound is set (two minutes). Loom
orders a store against the last access of its atomic only, so a model pops on a spawned thread
and pushes on the main one (`loom.rs`). A payload is a `Relaxed` word (a missing edge shows as a
stale read) and a loom `UnsafeCell` (a write not ordered after the last read fails the model).
Threads stand for processes: the words are one coherent `MAP_SHARED` mapping, ordered by the
same memory model. The waker's compare-and-swap is one word, so a detach never undoes a newer
attach. Miri runs the ring stress test under 32 seeds. Planted bugs fail the models (2026-12-05,
2026-12-08, 2026-12-09): the flag taken before the word is read, an entry read without its
second generation check or with `Relaxed` loads, an entry's state stored before its fields, a
`Relaxed` clear, a reader with no second look at the earlier ports, a reader that goes on from a
port it skipped, a listing taken without its second epoch read, an epoch bumped before its
entry, and a replayed slot written again before it is free.

Each ordering of `ring.rs` and `masks.rs` was weakened to `Relaxed` in turn (2026-12-04).
The models fail for the push and pop CAS, `tail`'s `Release` store, the pop's loads of `head`
and `tail`, the mask clear, and `is_free` (when the holder's bit and the loan bit lie in
different words, past 62 subscriber slots). The rest are kept:

- `generation`, `reset` and `is_empty`: defence in depth. A stale `head` loses the CAS.
- The mask set's `AcqRel`: `is_free` and the ring already order the slot.
- The push's load of `head`, the CAS failure `Acquire` and the pop CAS's `Release`: they
  forbid an entry read after its overwrite (load buffering). Neither loom nor Miri
  produces that, so this rests on the argument of `SHM-R1`, not on a test.

## 7. Wake-up and WaitSet

- One fixed shared-memory bell table per domain (`bells`, 512 cache-line slots): header holds
  the table magic (`HYBEL001`) and the domain graph epoch; each slot holds a 32-bit wait word,
  flags (open, graph-watching), a 48-bit monotonic generation, and the owning node id. Every
  node maps `bells` once at session start, so waking a peer allocates nothing and opens no
  file (`SHM-D3`, #771). A `WaitSet` frees its slot on drop; a dead node's slots are cleared
  by reclaim (and dead graph watchers immediately on `Graph::notify`).
- A subscriber entry holds the packed `(slot, generation)` handle of its `WaitSet` and a
  pending flag. A publisher, after a push:
  `if pending.swap(1) == 0 { word += 1; FUTEX_WAKE(word) }` (on macOS `os_sync_wait_on_address`
  and `os_sync_wake_by_address_all`, which need macOS 14.4). A subscriber with the flag raised
  costs no call; an idle one costs one (`SHM-W1`). A failed wake lowers the flag.
- The `WaitSet` reads the word, then `pending.swap(0)` on each attached entry, dispatches,
  then `FUTEX_WAIT`s on the value it read: a ring after the read ends the wait (`SHM-W2`).
  The wait ends at the earliest of the dispatcher's deadline and the periodic registrations'
  next ticks, or at a ring; with none due it has no limit. A stop signal's handler and a
  node's shutdown ring every bell of the process (`bell::ring_all`, a fixed table of words).
  Apple documents no `os_sync_*` call as async-signal-safe, so on macOS the handler only
  counts the ring and a wait ends after 1 s at most (`bell::os::STOP_POLL`).
- A session has a pace (`Pace`), set when it opens: `Host` reads the host clocks and sleeps
  as above; `Manual` reads no clock and never enters the native wait. Under `Manual` every
  periodic registration ticks once per turn, a run's deadline ends it after its first turn,
  and `WaitSet::run_for` fails with `InvalidState`. The caller that drives the turns decides
  what time it is (#647). `Transport::native_waits` counts the native waits a session's
  `WaitSet`s entered. The one read of the host clocks in a run's wait is `Pace` in
  `hypha_core::port::dispatch`.
- A subscriber stamps its creation from the session's steady source, which the session is
  opened with (`Transport::with_clock`; `with_name` uses the host's monotonic clock). A
  pattern subscriber stamps each later stream it joins from the same source, so a virtual
  clock decides which samples count as history (section 6.4).
- `StopHandle` sets the stop flag and rings the bell slot. A graph change bumps the graph
  epoch in `bells` and rings each live slot with the graph-watching flag set; `WaitSet` tracks
  its graph-watching registrations with a reference count (#770), and `GraphWatch` holds a
  bell slot of its own.

## 8. Unsafe boundary (`hypha_sys`)

| Item | Contract |
|---|---|
| `shm::AtomicMapping::map(file, offset, len)` | writable `mmap` viewed only as aligned `&[AtomicU64]` (no byte or mixed-width views); unmapped on drop. |
| `shm::ReadMapping::map(file, offset, len)` | `PROT_READ` `mmap` viewed only as initialized `&[u8]`; bytes change under the reader only if a writer breaks `SHM-P1`..`P3`. |
| `shm::SlotPool::map(file, offset, len, slot_size)` | writable payload `mmap` cut into slots; `slot_mut(index)` hands out one `&mut` per slot in the process via an in-process claim flag. |
| `shm::preallocate(file, offset, len)` | `posix_fallocate` (on macOS `fcntl(F_PREALLOCATE)`). |
| `bell::Bell::map(file)`, `wait(seen, timeout)`, `ring()` | one shared page viewed only as two aligned `AtomicU32` words (ring counter, closed flag); `FUTEX_WAIT` while the counter holds `seen`; increment plus `FUTEX_WAKE`. |
