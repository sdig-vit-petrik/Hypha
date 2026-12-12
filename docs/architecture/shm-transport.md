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
| Growing ports | A port is chunks, one file a chunk. It grows by adding a chunk and shrinks by releasing one; mapped memory never moves, and each (publisher, subscriber) pair has one ring for the port's whole life (section 6.5). |
| Verification | loom models of the ring, masks, chunk placing and release and wake-up flag (section 6.6), Miri over the ring stress test, interleaving tests of every step pair of the ring, and the fault tests (`crates/hypha_shm/src/fault_tests`: `kill`, `corruption`, `churn`, `storm`, `crash`, `exhaust`, `chunks`, `chunks_process`; [failure-analysis.md](../failure-analysis.md)). |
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
  streams/<key>/ctl        a stream's control segment: name, port tables, flags (HYCTL004)
  streams/<key>/p<id>.s<n> slot chunk n of port id: 64-byte header, then slots (HYSLT001)
  streams/<key>/p<id>.r<r> region chunk of rank r: page-aligned subscriber regions, no header
  streams/<key>/p<pid>-<n>.new  a chunk being made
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
  name and the creator node (control magic `HYCTL004`);
- a publisher table of 64 entries of 5 words: state, node id, port id, `ADMITTED` (bit `j` set
  while subscriber slot `j` is admitted at the generation the publisher saw) and `STATUS` (0, or
  the cause of the publisher's last failed growth). A publisher has one port for life;
- a subscriber table of 64 entries: state, generation, node id, port id, depth, `CHUNKS` (a hint
  counter, §6.5), wake handle, pending flag;
- two epochs, bumped on every change of each table.

The segment is 976 words: 2 pages on 4 KiB pages. Publishers write `ADMITTED`, `STATUS` and
`CHUNKS` without the registry lock, as `PENDING`; they never change which entries exist.

Every stream has the one shape of `hypha_core::port::qos`, so any endpoint opens what another
created, a publisher or a subscriber alike. An opener refuses a header whose magic, tables or
deepest queue differ from its own build's (`Backend`, status 6, with a line that names the
segment), and a subscriber refuses a slot chunk of another magic, port or serial, or of a shape
past the port's index space, with the same line. A process of abi.revision 44 (`HYCTL002`) and
one of 46 (`HYCTL004`) cannot share a domain: run `./clean-shm.sh` or `hypha clean` after an
upgrade. Table entries are added and removed under the registry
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
the chunks `p<id>.*` of each dead port, node file, unheld bells, orphan graph marks, `ctl.new`, the
dead pid's `p<pid>-<n>.new` and `.tmp` files, and chunks whose port no entry names (a publisher
killed between its entry and its first chunk, or between freeing its entry and its files).
Adding a port to a stream under the registry write lock also probes each entry's node and frees
entries and chunks of dead nodes; their node files stay until `hypha clean`.
A reclaimed subscriber entry gets a new generation when reused; each publisher then clears its bit
from every slot mask and resets its ring before it delivers (`SHM-P4`).

## 6. Data plane

### 6.1 Chunks of a port

A port is its control-segment entry, its slot chunks and its region chunks, one file a chunk. A
chunk is written, sized, reserved whole with `posix_fallocate` and renamed into place, then mapped
and closed: a port holds no file descriptor. No page is written before it is reserved (`SHM-D1`).

- A slot chunk `p<id>.s<serial>` holds `n` slots of one slot size `s`, slot `k` at byte
  `64 + k·s`. Its 64-byte header is written before the rename and never changes: magic
  `HYSLT001`, port id, serial, base index, `n`, `s`, max payload. A subscriber reads it once with
  `read_exact_at`. Serials number a port's chunks from 1 and are never reused. Slot `k` has the
  global index `base + k` of the port's index space of 32768; the base is the lowest free range
  that fits `n`. A port holds at most 128 chunks.
- The publisher maps a slot chunk writable, a subscriber read-only and whole (`SHM-D2`).
- A region chunk `p<id>.r<rank>` holds the regions of subscriber slots `[2^(r-1), 2^r)`; rank 0
  holds slot 0, so seven files cover 64 slots. Region `j` holds subscriber `j`'s ring (260 words)
  and its hold bitset over the whole index space (512 words): 6176 bytes, rounded up to the page
  (8 KiB on 4 KiB pages, one page on 16 and 64 KiB pages).
- On 4 KiB pages a region's second page holds the hold words of indices 16128 and above. Each
  region's first page is reserved when its chunk is made. The second page of every region is
  reserved just before a slot chunk takes such an index; a region chunk made after that is
  reserved whole.
- The publisher maps its region chunks writable. Subscriber `j` maps its own region alone,
  writable, at its place in its rank's chunk (`SHM-D2`).
- A slot is a frame header (56 bytes, the `hypha_wire` header) and the payload, aligned to 8.
- A ring entry is `serial << 16 | index`, `index` the global index; entry 0 never occurs.

Every chunk has owners. The base chunk is the publisher's: 1 latch slot and `L` loan slots
(1 to 64, `qos::MAX_LOANED_SAMPLES`; more are refused with `ResourceLimit`). Each admitted
subscriber owns a chunk of `q + 2` slots, `q` its queue in the current slot size: `min(depth,
max(1, 64 MiB / slot size))` (`qos::effective_queue`); a full queue drops its oldest frame and
counts it (`SHM-R4`), and the publisher logs one warning per admission whose queue is held below
the depth asked. A slot class is the chunks of one slot size; a loan claims the lowest free slot of
an owned chunk of the current class. So the owned slots are at least `1 + L + Σ(q_i + 2)` and a
loan finds a slot.

What a port maps and reserves is `qos::port_bytes`, the function `hypha topic pool` prints. `P` is
the page size, `s` the slot size, `G` the region stride, `W` the regions mapped (the next power of
two at or above the highest subscriber slot plus one), `ceil_P` a round-up to `P`:

| Item | Bytes |
|---|---|
| Slot chunks of a port | `ceil_P(64 + (1+L)·s) + Σ_i ceil_P(64 + (q_i+2)·s)` |
| The publisher maps | slot chunks + `W·G` + control `ceil_P(7808)` |
| A subscriber maps, per publisher, at most | slot chunks + `G`, plus `ceil_P(7808)` once per stream |
| `/dev/shm` of a port | slot chunks + `W·G` (on 4 KiB pages `W·4096` while no index reaches 16128) |

These hold in steady state. A subscriber that leaves counts for 10 s more, and a growable
publisher's previous class until it drains. A subscriber maps the chunks its entries name, so it
maps every subscriber's queue at most: a heavy topic can exceed a 32-bit address space in a
subscriber that wants one sample. A port is at most 128 slot chunks and 7 region files, one
mapping each in the publisher and in each subscriber that maps it; a host with many topics and
endpoints can reach `vm.max_map_count` (65530 by default: 300 topics of 5 endpoints take about
6,300). A refused mapping fails the growth or the receive with `ResourceLimit`, as below. Nothing is allocated on the heap on a loan, a send or a receive
of a port that is open (`SHM-D3`); a chunk's flags are allocated when it is made.

### 6.2 Slot ownership

Ownership is split across hardware-isolated places: publisher-private loan and latch bits on the
publisher's heap, 2 bits per slot, allocated with each slot chunk, and one hold bitset over the
port's index space inside each subscriber's own region. A hold bit sits at a slot's global index.
Rules, over global indices:

- `SHM-P1`: only the publisher sets bits, and only on a slot it claimed from zero.
- `SHM-P2`: a subscriber clears only its own hold bit in its own region, with `fetch_and` (`Release`).
- `SHM-P3`: the publisher reuses a slot only after reading zero (`Acquire`) in its own loan/latch
  bits and in every mapped region's hold bit for that slot, so every reader's last read happens
  before the write.
- `SHM-P4`: a dead or replaced subscriber `j` is reclaimed by zeroing subscriber `j`'s hold
  bitset, at its leave and again at the admission of the next subscriber of slot `j`.

A subscriber killed at any instruction leaves at most its own bit set on the slots it held
or had queued; `SHM-P4` frees them (`fault_tests::kill`). The publisher never waits for a subscriber.

### 6.3 Safely-overflowing ring

Each (publisher, subscriber slot) pair has a ring of 256 entries, a `head`, a `tail` and a drop
counter, in the subscriber's region of the publisher's port. `tail` is written by the publisher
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

A latched publisher keeps its last sent slot with the latch bit, in its slot: nothing moves it.
When it admits a subscriber (§6.5), it pushes that slot to the new ring before any newer slot. The
flag `FLAG_LATCHED` and the subscriber's history filter stay as they are.

### 6.5 Growing and shrinking ports

A port grows by adding a chunk and shrinks by releasing one; each (publisher, subscriber) pair has
one ring for the port's whole life (`publisher/chunks.rs`, `subscriber/chunks.rs`). A file
operation that returned is seen by every later system call on the host.

- `SHM-K1` publish: a chunk is written, sized, reserved and renamed before any ring entry names it.
  The push's `Release` store of `tail` (`SHM-R3`) follows the rename. A subscriber opens a chunk by
  name only after its pop's `Acquire` load of `tail`, so the file is there.
- `SHM-K2` release: a slot chunk is released only after `Acquire` reads of zero in its loan and
  latch bits and in each region's hold bit of each of its slots. `hand_over` sets a hold bit before
  the push, and a subscriber clears its bit (`Release`) only after its sample is gone. No ring
  entry names a released chunk, no sample reads it, and a remaining mapping stays valid (`SHM-D1`).
- `SHM-K3` admission: the publisher maps region `j`, clears its hold bits (`SHM-P4`), resets the
  ring to generation `g` (`Release`), pushes the latched slot, sets bit `j` of `ADMITTED` and wakes
  `j`. A ring is reset to `g` at admission only, so a ring of the subscriber's own generation means
  admitted. A subscriber pops only such a ring (`Acquire`).
- `SHM-K4` hint: after it makes a region chunk or releases a slot or region chunk (a shrink, or a
  full chunk table that makes room), the publisher increments `CHUNKS` (`Release`) in each active
  subscriber entry, before an admission wakes. A
  receive loads its hint once (`Acquire`). On a change it opens the region it lacks, and drops each
  chunk mapping of a listed port that holds no sample and whose file is gone. A port whose
  publisher left keeps its mappings until its ring is read out.
- `SHM-K5` lookup: a subscriber finds a chunk by the entry's serial, maps it once read-only and
  checks `base <= index < base + n`. It peeks at the head entry and maps its chunk before it pops,
  so a chunk it cannot open or map (no memory, no descriptor) loses no entry uncounted. An unknown
  serial, an index outside its chunk or a chunk file of another build or shape was written by a
  faulty peer: the entry is popped and skipped, one warning per receive (`SHM-R5`), the file named
  once. A chunk that is gone while its port left the table is a departed publisher's, skipped with
  no warning. Every entry a subscriber pops and does not take lets go of its hold bit, where the
  bit lies on a reserved page.
- `SHM-K6` region release: a region chunk is released under the registry write lock, after the
  publisher has read again that no slot of its rank is in the subscriber table. A subscriber joins
  under the same lock, so none maps a region chunk being released.

Admission and growth:

- A subscriber in the table that the publisher has not admitted waits. The publisher admits it
  when its region and an owned chunk of the current class exist: it adopts an unowned chunk of
  exactly `q + 2` slots of the current class, or makes one owned by it, and makes the region chunk
  of its rank when missing. Each subscriber gets a chunk of its own, so the sizes of §6.1 do not
  depend on the order of joins.
- Files are made at a loan, at the session's graph event and at its housekeeping tick
  (`Transport::replay_latched`, for every publisher of the session; a node's `WaitSet` calls it at
  each graph event and once a second while it runs), so an idle publisher admits and shrinks too.
  A send makes no file: it admits a waiting subscriber only when its region and a chunk of its size
  exist. Files are made with no port lock held, under a growth mutex, while other threads go on
  sending. A loan that finds a subscriber whose admission is due waits for a growth another
  thread runs, so a subscriber in the table before a loan gets its frame. The thread that makes a
  subscriber's chunk pays its `posix_fallocate`: a 65 MiB queue cost a loan 8.1 ms on the
  reference host, against 1.4 ms for a send. A node's `WaitSet` usually makes it first, at the
  graph event of the join.
- Each waiting subscriber's region and chunk are made on their own, smallest first: one the
  system refuses keeps no other waiting.
- A growable publisher's loan above its slot size makes a new slot class of the next power of two
  that fits: a base chunk of the latch and the loans, and a chunk of each admitted subscriber's
  queue at the new size, owned as at an admission, all made or none. The old chunks lose their
  owners and go as each drains; subscribers keep their rings, and each one's queue is from then on
  the one its new chunk holds: the next push evicts what its ring holds past it, counted. A refused
  class growth fails that loan (`ResourceLimit`); it keeps tries of its own, apart from the
  admissions. A bounded publisher keeps its class. No subscriber is admitted while a class growth
  makes its files.
- A publisher serves exactly its admitted subscribers. Each gets every frame sent from its
  admission on, or a counted eviction of its own full queue (`SHM-R4`). A waiting subscriber gets
  nothing from that publisher, and no sequence gap is counted before its admission.

Failure:

- A growth fails on a refused `posix_fallocate` (full `/dev/shm`), `EMFILE`, `ENOMEM` (a 32-bit
  address space or `RLIMIT_AS`), `EAGAIN` (`RLIMIT_MEMLOCK` under `HYPHA_MLOCK=1`), no free index
  range, or a full chunk table. Existing chunks keep serving every admitted subscriber; nothing
  mapped is touched. The waiting subscriber stays waiting, and `STATUS` names the cause.
- Tries go by the session's steady time (`Pace`), never by loans: after 1, 2, 4, 8, 16, then
  every 32 s, at the next loan or housekeeping tick. A leave, of an admitted or a waiting
  subscriber, makes the next try due 1 s after the last. Between tries no loan opens a file. A
  steady source that fails leaves the next try due at once.
- The warning names the bytes each waiting subscriber's queue needs.
- The publisher warns at the first failure, then at most once a minute with the count held back,
  and logs one info line at the first success after a warning. A half-made chunk unlinks its
  temporary; a chunk made for a subscriber before a later step failed stays, owned.
- With the chunk table full, a growth first releases the oldest free unowned chunk.
- A subscriber that cannot open or map a slot chunk or its region does not pop. Its receive fails
  with that error (`ResourceLimit`, or `Backend` with no descriptor left), and it tries again after
  1 s of steady time, not at each receive; one error line, one info line once it maps. Its ring
  evicts meanwhile, counted, so the loss shows as missing sequences.
- A subscriber that has waited for a live publisher for 2 s of steady time warns once for that
  port, naming the topic, the publisher's node and the `STATUS` cause, and logs one info line once
  admitted. `Subscriber::waiting_publishers` (C `HyphaInputTransport.waiting_publishers`) counts
  the live publishers that have not admitted it; `Publisher::waiting_subscribers` and `hypha topic
  list -v` (`2 subscribers (1 waiting)`) count the other side.

Shrink:

- An unowned current-class chunk is released once its slots are free (`SHM-K2`) and 10 s of steady
  time after it lost its last owner; a subscriber that reconnects meanwhile at the same depth
  adopts it and makes no file. An older class's chunk goes once its slots are free. A region chunk
  goes once its rank had no subscriber for 10 s, counted from the rank's last leave (`SHM-K6`).
- A loan looks for what may go at most once a second of steady time, so a chunk that a subscriber
  pins costs no scan per loan. A dead publisher's reclaim also removes the chunk temporaries
  `p<pid>-<n>.new` of its pid, when no live node has that pid.
- A release drops the chunk's record, unlinks its file, unmaps it and bumps `CHUNKS`. A subscriber
  drops its mapping at its next receive once it holds no sample of it.
- A subscriber that never drops its samples pins 2 slots: it alone stops, with `BorrowLimit`.

### 6.6 Ordering evidence

`scripts/loom.sh` runs `crates/hypha_shm/tests/loom.rs` (with `tests/loom/order.rs`) on the code of `ring.rs`, `masks.rs` and
the entry words of `layout.rs`: `SHM-R1`..`R4`, `SHM-P1`..`P4` with one and two subscribers and
across the 64 hold bitsets, the generation reset, the lock-free reads of a subscriber and a
publisher entry, a listing during an add and a free or across two adds, the replay of a latched
slot, a popped entry that names a placed chunk (`SHM-K1`), a chunk release against a pop that holds
its bit (`SHM-K2`), commit-time sequencing across concurrent senders, and `SHM-W1`, `W2` with one and two senders (the flag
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

The chunked port's tests (`fault_tests::chunks`, `chunks_pressure`, `chunks_process`) count and
drive steady time with a test clock. Loss is the subscriber's own count of missing sequences. They
cover growth and shrink across processes, four sender threads with joins and leaves, a latched
sample across growths and a shrink, eviction, the sizes of `qos::port_bytes` against `st_blocks`
and the publisher's mappings, a refused growth (injected at the chunk's creation; a real full tmpfs
in the ignored `t3_tmpfs` test), a full chunk table, the second region page, a chunk or region a
subscriber cannot open, a slot retaken while its chunk is made, a join under a region release, and
an idle publisher. Not covered: a subscriber's mapped bytes and `VmLck` against `port_bytes` (its
mappings depend on which chunks its frames came from), and a child under a real
`RLIMIT_MEMLOCK` (the refusal is injected at the open instead). Each test was checked against the
mutation it names (2026-12-12).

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
| `shm::SlotPool::map(file, offset, len, first, slot_size)` | writable `mmap` whose bytes from `first` on (after a chunk's header) are cut into slots; `slot_mut(index)` hands out one `&mut` per slot in the process via an in-process claim flag. |
| `shm::preallocate(file, offset, len)` | `posix_fallocate` (on macOS `fcntl(F_PREALLOCATE)`). |
| `bell::Bell::map(file)`, `wait(seen, timeout)`, `ring()` | one shared page viewed only as two aligned `AtomicU32` words (ring counter, closed flag); `FUTEX_WAIT` while the counter holds `seen`; increment plus `FUTEX_WAKE`. |
