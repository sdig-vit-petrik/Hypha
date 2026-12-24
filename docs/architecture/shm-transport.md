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
| Ports | A port is a base chunk and one reader unit per admitted subscriber: the subscriber's region (its ring and hold bits) and its slot chunk, made together or not at all. Mapped memory never moves; each (publisher, subscriber generation) pair has one ring for its whole life (section 6.5). |
| Verification | loom models of the ring, masks, chunk placing and release and wake-up flag (section 6.6), Miri over the ring stress test, interleaving tests of every step pair of the ring, the fault tests (`crates/hypha_shm/src/fault_tests`; [failure-analysis.md](../failure-analysis.md)), and a reference model of the delivery rules (section 6.6). |
| Threads | None. Every call runs on the caller's thread (FSR-14). |

## 4. Domain layout

The domain `d` lives in `/dev/shm/hypha-d/`; the domain without a name in `/dev/shm/hypha/`.
A directory name never begins another one's, so `hypha clean` removes one domain alone.

On macOS the root is `/tmp`: plain files on the disk's file system, mapped shared, in the same
layout. `com.apple.tmp_cleaner` deletes, daily at midnight, files of `/tmp` whose access,
modification and change times are all over 3 days old, so a domain idle that long loses files.
A new directory takes the group of `/tmp` (`wheel`), so only the UID of a domain directory is
checked. `preallocate` uses `fcntl(F_PREALLOCATE)`, which reserves past the end of a file: a file is
reserved before it is sized.

```text
/dev/shm/hypha-d/
  registry.lock            flock'ed exclusively for every change below; a mapped table: id
                           counter, magic, listing epoch, release wake word
  bells                    shared bell table: domain graph epoch and 512 cache-line bell slots
  nodes/<id>.node          a node: name, pid, executable; flock'ed by its process while it lives
  streams/<key>/ctl        a stream's control segment: name, port tables, flags (HYCTL006)
  streams/<key>/p<id>.s<n> slot chunk n of port id: 64-byte header, then slots (HYSLT001)
  streams/<key>/p<id>.g<j>-<g>  region of subscriber slot j, generation g: its ring and hold bits
  streams/<key>/t<id>-<n>.new   a file of port id being made
  schemas/<topic md5>_<hash>  schema records
```

`<key>` is the hex MD5 of the stream's service name (`odom@<hash>`): a topic name may hold
any non-space character and be 238 bytes long, so it cannot be a file name. The control
segment stores the full name and an opener with another name is refused (a collision).

Every file is created with mode 0600 in a directory of mode 0700. Preflight refuses a
domain directory owned by another UID or GID, or open to a group or others: two users
cannot share a domain; a container must run as the same numeric UID and GID, sharing `/dev/shm`.
A port's files, its temporaries included, are named by its port id alone: ids never repeat
within a domain's life, so no two processes or containers name the same file.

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

The lock belongs to the open file, not to the process. A copy of the process made by `fork`
holds it too, so the node counts as alive until the last copy ends or calls `exec`
(FM-127). A node's process therefore does not fork without `exec` (AoU-31).

### 5.2 Streams and ports

A stream's control segment holds:

- the header: table sizes, the deepest queue (256), schema hash, and a text of the full service
  name and the creator node (control magic `HYCTL006`);
- a publisher table of 64 entries of 4 words: state, node id, port id and `ADMITTED` (bit `j` set
  while subscriber slot `j` is admitted at the generation the publisher saw). A publisher has one
  port for life;
- a subscriber table of 64 entries: state, generation, node id, port id, depth, `CHUNKS` (a hint
  counter, §6.5), wake handle, pending flag;
- two epochs, bumped on every change of each table.

The segment is 912 words: 2 pages on 4 KiB pages. Publishers write `ADMITTED` and `CHUNKS`
without the registry lock, as `PENDING`; they never change which entries exist.

Every stream has the one shape of `hypha_core::port::qos`, so any endpoint opens what another
created, a publisher or a subscriber alike. An opener refuses a header whose magic, tables or
deepest queue differ from its own build's (`Backend`, status 6, with a line that names the
segment), and a subscriber refuses a slot chunk of another magic, port or serial, or of a shape
past the port's index space, with the same line. A process of abi.revision 44 (`HYCTL002`) and
one of this build (`HYCTL006`) cannot share a domain: run `./clean-shm.sh` or `hypha clean` after
an upgrade. Table entries are added and removed under the registry lock only, so creation order is
total: a publisher registered after a subscriber reads the subscriber in its first scan, and a
subscriber lists the publishers registered before it exactly (`SHM-C2`).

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
the files `p<id>.*` and `t<id>-*.new` of each dead port, node file, unheld bells, orphan graph
marks, `ctl.new`, and files whose port no entry names (a publisher killed between its entry and
its first file, or between freeing its entry and its files). Adding a port to a stream under the
registry write lock also probes each entry's node and frees entries and files of dead nodes;
their node files stay until `hypha clean`. Each session's probe does the same for the streams it
publishes or reads (`SHM-K7`). A node is dead
only when its node file exists and its lock can be taken: a node file that is gone gives no pid to
check, so that node's entries stay until `hypha clean`. A reclaimed subscriber entry gets a new
generation when reused.

## 6. Data plane

### 6.1 Files of a port

A port is its control-segment entry, its slot chunks and its regions, one file each. A file is made
under `t<port>-<n>.new`: reserved whole with `posix_fallocate`, written, mapped, then renamed
into place and closed, so a port holds no file descriptor. No page is written or read before it is
reserved (`SHM-D1`).

- A slot chunk `p<id>.s<serial>` holds `n` slots of one slot size `s`, slot `k` at byte `64 + k·s`.
  Its 64-byte header is written before the rename and never changes: magic `HYSLT001`, port id,
  serial, base index, `n`, `s`, max payload. Serials number a port's chunks from 1 and are never
  reused. Slot `k` has the global index `base + k` of the port's index space of 32768; the base is
  the lowest free range that fits `n`. The publisher maps a slot chunk writable; a subscriber maps
  it read-only, whole, and never writable (`SHM-D2`).
- A region `p<id>.g<j>-<g>` belongs to subscriber slot `j` at generation `g`: its ring (260
  words) and its hold bitset over the whole index space (512 words), 6176 bytes rounded up to the
  page and reserved whole. The publisher maps it writable; subscriber `j` of generation `g` maps it
  writable; no one else maps it (`SHM-D2`). A region is never reused: a new generation gets a new
  file, so no subscriber can map a region being released.
- A slot is a frame header (56 bytes, the `hypha_wire` header) and the payload, aligned to 8.
- A ring entry is `serial << 16 | index`, `index` the global index; entry 0 never occurs.

The base chunk holds the latch slot and the `L` loan slots (1 to 64, `qos::MAX_LOANED_SAMPLES`).
A reader unit is one subscriber's region and a slot chunk of `q + 2` slots, `q` its queue in the
current slot size: `min(depth, max(1, 64 MiB / slot size))` (`qos::effective_queue`). The publisher
logs one warning per admission whose queue is held below the depth asked. A loan claims the lowest
free slot of the current class's base chunk and units' chunks. So the slots a loan may claim are
`1 + L + Σ(q_i + 2)` over the admitted subscribers, which hold at most `q_i + 2` each, and a loan
finds a slot.

What a port maps and reserves is `qos::port_bytes`, the function `hypha topic pool` prints. `P` is
the page size, `s` the slot size, `R` the admitted subscribers, `G` a region rounded to `P` (8 KiB
on 4 KiB pages, one page on 16 and 64 KiB pages), `ceil_P` a round-up to `P`:

| Item | Bytes |
|---|---|
| Slot chunks of a port | `ceil_P(64 + (1+L)·s) + Σ_i ceil_P(64 + (q_i+2)·s)` |
| The publisher maps | slot chunks + `R·G` + control `ceil_P(7296)` |
| A subscriber maps, per publisher, at most | slot chunks + `G`, plus `ceil_P(7296)` once per stream |
| `/dev/shm` of a port | slot chunks + `R·G` |

These hold in steady state. Note:

- A unit whose subscriber left counts until the publisher's next housekeeping releases it (§6.5
  Release).
- The growth of a slot class holds the old class and the new one until the old one drains.
  `hypha topic pool` prints both figures for a growable port.
- A container's memory limit must hold these figures (§6.5 Sizing a container).
- A subscriber maps the chunks that its entries name, so at most every subscriber's queue. A
  heavy topic can exceed a 32-bit address space in a subscriber that wants one sample.
- A port is at most `1 + 2R` files and mappings in its publisher, `R ≤ 64`, plus the old class
  during a growth. A host with many topics and endpoints can reach `vm.max_map_count` (65530 by
  default).
- `hypha_shm` allocates nothing on the heap on a loan, a send or a receive of an open port
  (`SHM-D3`). The exception is the housekeeping that a loan or a receive runs (§6.5): at most
  once a second of steady time, and only when a file waits for its release or a probe is due.

### 6.2 Slot ownership

Ownership is split across hardware-isolated places: publisher-private loan and latch bits on the
publisher's heap, 2 bits per slot, allocated with each slot chunk, and one hold bitset over the
port's index space in each subscriber's region. A hold bit sits at a slot's global index. The
publisher also keeps, on its heap, a record of the slots it handed to each admitted subscriber: 1
bit per index, 4 KiB a subscriber, allocated at its admission. Rules, over global indices:

- `SHM-P1`: only the publisher sets bits, and only on a slot it claimed from zero.
- `SHM-P2`: a subscriber clears only its own hold bit in its own region, with `fetch_and` (`Release`).
- `SHM-P3`: the publisher reuses a slot only after reading zero (`Acquire`) in its own loan/latch
  bits and in the hold bit of every admitted subscriber it handed the slot to.
- `SHM-P4`: a subscriber that left or died is reclaimed by taking its region out of the bitsets
  the publisher reads (`SHM-K6`); the region file is then released.
- `SHM-P5`: a hold bit counts only for a slot of the publisher's record. A slot leaves the record
  when the publisher evicts its ring entry, or when the publisher finds its hold bit cleared. After
  each send, a subscriber holds at most its queue plus 2 slots: its ring and the samples it may
  borrow. One that holds more wrote into its region or lost track of its samples, and the
  publisher expels it: it leaves as in `SHM-K6`, with one error line, and is admitted again only
  at another generation of its entry (the subscriber created again).

A subscriber killed at any instruction leaves at most its own bit set on the slots it held or had
queued; `SHM-P4` frees them (`fault_tests::kill`). The publisher never waits for a subscriber.
What a subscriber writes into its own region refuses no loan (`SHM-P5`, #949): a bit it was not
handed holds nothing, and a subscriber never pins more than the `q + 2` slots of its own unit.

### 6.3 Safely-overflowing ring

Each (publisher, subscriber slot) pair has a ring of 256 entries, a `head`, a `tail` and a drop
counter, in the subscriber's region (§6.1). `tail` is written by the publisher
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
When it admits a subscriber (`SHM-K3`), it pushes that slot, as the entry of its chunk's serial and
its global index, to the new ring before any newer slot. `FLAG_LATCHED` and the subscriber's
history filter stay as they are.

### 6.5 Admission, release and class growth

#### States

The publisher keeps, under its port lock, one state per subscriber slot and one per chunk. No other
state exists: a waiting subscriber owns nothing.

| State | Holds | Who changes it | Lock |
|---|---|---|---|
| Slot `Free` | nothing | `sync`: an entry appears (`→ Waiting`) | port |
| Slot `Waiting{g, depth, retry}` | its own try time and backoff | `sync`: entry gone or regenerated (`→ Free` / `→ Waiting{g'}`); `admit`: unit installed (`→ Admitted`); a refusal backs off its `retry` | port; files made under the growth mutex with no port lock |
| Slot `Admitted{g, depth, queue, unit}` | its unit: region `g<j>-<g>` and a chunk of the class; its ring of generation `g`; the record of the slots handed to it | `sync`: entry gone, regenerated or node dead (`→ Free` / `→ Waiting{g'}`; its chunk `→ Unowned`, its region to the release); a send after which it holds more than `q + 2` slots (`SHM-P5`, `→ Expelled{g}`, its unit as at a leave); a class growth swaps its unit's chunk | port |
| Slot `Expelled{g}` | nothing | `sync`: entry gone or regenerated (`→ Free` / `→ Waiting{g'}`) | port |
| Chunk `Unowned` | a chunk of a subscriber that left, or of an old class | `sync` at a leave; a class growth | port |
| Released | — | `release` at a housekeeping or a class growth | port, then the file unlinked with no lock |
| Class `Current(s)` / old class | the slot class of loans / chunks that drain | `grow_class` | growth mutex, then port |

`ADMITTED` and the `CHUNKS` hints are written from these states only; they hold no state of their
own.

#### Transitions

- `SHM-K1` place: a file is written, sized, reserved and renamed before any ring entry or any
  `ADMITTED` bit names it. The push's `Release` store of `tail` (`SHM-R3`) follows the rename.
- `SHM-K2` free: a slot chunk is free when `Acquire` reads give zero in its loan and latch bits and in
  every admitted region's hold bit of each of its slots. No ring entry then names it: `hand_over` sets
  a hold bit before the push, and a subscriber clears its bit (`Release`) only after its sample is gone.
- `SHM-K3` admit, all or none: for a `Waiting{g}` slot `j` whose try is due, the publisher makes the
  region `g<j>-<g>` and a slot chunk of `q + 2` slots of the current class, both as temporaries.
  Both are reserved, then both renamed, the chunk first; a refusal of either unlinks both. Under the
  port lock it then re-reads the table (`sync`): when slot `j` still waits at `g`, it installs the
  unit, resets the ring to `g` (`Release`), pushes the latched slot, sets bit `j` of `ADMITTED`,
  bumps `CHUNKS` of entry `j` and wakes it; else the files go to the release. A ring of the
  subscriber's own generation means admitted; it pops only such a ring.
- `SHM-K4` hint: after a release, and after an admission for its own entry, the publisher bumps
  `CHUNKS` (`Release`). A receive loads its hint once (`Acquire`). On a change it opens its region
  `g<j>-<g>` if it has none, and drops each chunk mapping of a listed port that holds no sample and
  whose file is gone. A port whose publisher left keeps the mappings it has until its ring is read
  out; an entry of a chunk it had not mapped is popped and dropped, uncounted.
- `SHM-K5` lookup: a subscriber finds a chunk by the entry's serial, maps it once read-only, and
  checks `base <= index < base + n`. It peeks at the head entry and maps its chunk before it pops.
  An open or a mapping refused for memory, descriptors or `RLIMIT_MEMLOCK` pops nothing: the receive
  fails with that error and tries again after 1 s of steady time. An unknown serial, an index
  outside its chunk or a chunk file of another build was written by a faulty peer: the entry is
  popped and skipped, one warning per receive, the file named once. A chunk that is gone while its
  port left the table is a departed publisher's, skipped with no warning. Every entry popped and
  not taken clears its hold bit when its index lies in the index space: every page of a region is
  reserved.
- `SHM-K6` leave: `sync` finds entry `j` gone or regenerated. The publisher resets `j`'s ring to
  generation 0, so a peer that still maps it pops nothing, stops reading its hold bitset (`SHM-P4`),
  clears bit `j` of `ADMITTED`, marks its chunk `Unowned` and its region for release, and makes
  every waiting slot's next try due 1 s after its last. A waiting slot that leaves owns nothing and
  leaves nothing.
- `SHM-K7` dead: each session probes the node lock of every node of the streams it publishes or
  reads, every 5 s of steady time, the first 5 s after it starts. Its housekeeping tick, a loan's
  housekeeping and a receive run the probe when it is due. For a dead node it tries the registry
  write lock without waiting and, when it gets it, frees the dead node's entries and files in each
  of those streams, temporaries included, as a reclaim does (§5.3); `sync` then sees the leave
  (`SHM-K6`), and a subscriber lets go of a dead publisher's mappings once it has read its ring
  out. Within about 5 s of a publisher's death its frames that are still queued in chunks a
  subscriber had not mapped are dropped, uncounted: the reclaim unlinks those chunks, also under
  another subscriber. The no-publisher warning and the input's silence limit report the source's
  loss. While another holder has the lock the probe is due again 1 s later. The probe holds
  neither the growth mutex nor a port lock.

#### When each runs

The housekeeping of a port runs at a loan, at the graph event and at the housekeeping tick (each
second while the node's `WaitSet` runs; `Transport::housekeep`). It runs when a waiting
slot's try is due, and otherwise at most once a second of steady time when a file waits for its
release or the probe is due. It takes the table (`sync`), runs the probe when due (`SHM-K7`),
releases (§Release), then admits each due slot, smallest unit first (`SHM-K3`). A housekeeping
with an admission due waits for a growth another thread of the publisher runs, so a frame sent
meanwhile reaches a subscriber that was in the table before it; one with none due is skipped
while another thread grows. A housekeeping whose steady source fails does nothing; the next one
tries again.

| Event | sync | housekeeping | class growth |
|---|---|---|---|
| A loan | yes | yes | first, when the loan exceeds the class |
| A send | yes | no | no |
| Graph event, housekeeping tick | yes | yes | no |

A publisher whose node runs no `WaitSet` (a publish and sleep loop) therefore releases and probes at
its loans; it never waits for the registry there.

A send never makes or releases a file. A join therefore gets its first try at the joiner's graph
event in the publisher's node, or at the publisher's next loan, whichever comes first; the thread
that makes the unit pays its `posix_fallocate` (a 65 MiB queue costs about 8 ms).

#### Retries

Each waiting slot keeps its own retry: due at once for a new generation; after a refusal, after 1,
2, 4, 8, 16, then every 32 s of steady time; 1 s after the last try when any subscriber leaves. A
refused slot delays only itself; the others are tried, smallest unit first. The class growth keeps
one retry of its own for every loan above the class: a refused class growth backs off the larger
and the smaller ones alike. The publisher warns at the first refusal of an admission or a class
growth, then at most once a minute for both together, with the count held back, and logs one info
line at the next success after a warning. The admission warning names each waiting slot and the
bytes its unit needs; the class growth warning says that loans above the slot size fail until it
grows.

#### Release

One rule, applied at each housekeeping before its admissions and at the start of each class
growth: every region whose subscriber left (`SHM-K6` reset its ring) and every `Unowned` chunk that
is free (`SHM-K2`) is released. A release drops the record, unlinks the file, unmaps it and bumps
`CHUNKS` (`SHM-K4`). A subscriber that leaves and joins again makes its unit again. A subscriber
that never drops its samples pins 2 slots: it alone stops, with `BorrowLimit`.

#### Class growth

A growable publisher's loan above its slot size makes a new class of the next power of two that
fits: a base chunk and a unit chunk for each admitted subscriber at the new size, planned under the
port lock and made with none, all or none, as a unit is (`SHM-K3`). Regions and rings stay. All are
reserved, then renamed; a refusal of any unlinks all, fails that loan with `ResourceLimit` and backs
off the class retry. The chunk of a subscriber that left while they were made is installed unowned. Once all exist, under the port lock,
each admitted subscriber's unit takes its new chunk and its queue becomes the new one: the next
push evicts what its ring holds past it, counted. The old chunks only drain. No admission runs while
a class growth makes its files. A bounded publisher sizes its base chunk and units from its payload
bound and never grows; removing class growth leaves the rest of this section as it is.

#### Failure

A growth is refused for a refused `posix_fallocate` (full `/dev/shm`), `EMFILE`, `ENOMEM` (a 32-bit
address space or `RLIMIT_AS`), `EAGAIN` (`RLIMIT_MEMLOCK` under `HYPHA_MLOCK=1`), no free index range
or a full chunk table (130). A class growth needs index ranges for the old and the new class at once,
of the 32,768 a port has: with 64 subscribers whose queues are 256 deep it is refused. Existing units keep serving every admitted subscriber; nothing mapped is
touched. A subscriber that has waited for a live publisher for 2 s warns once, naming the topic and
the publisher's node. The warning says that the publisher tries at its next loan or its node's
`WaitSet` tick, and that a refused try is named in that node's log. One info line follows once
admitted. A subscriber that cannot open its own region names that refusal and does not warn. A subscriber that cannot open or map a chunk or its region names the error text (`errno`)
and the publisher's node once, and one line when it maps again. `Subscriber::waiting_publishers`
(C `HyphaInputTransport.waiting_publishers`) counts the live publishers that have not admitted it;
`Publisher::waiting_subscribers` and `hypha topic list -v` (`2 subscribers (1 waiting)`) count the
other side.

#### Sizing a container

A container's memory limit must hold, for each publishing process, the shared memory `hypha topic
pool` gives for its ports, plus the peak of every process in the container. tmpfs pages count
against the container of the process that reserves them, and past the limit the kernel's OOM
killer ends a process of the container: hypha does not check the limit.

#### Where a subscriber's stream starts

A subscriber's stream from a publisher starts at its admission. Frames the publisher sends before it
admits the subscriber do not reach it. Whether `missing_sequences` counts them depends on which of
the two came first ([communication-integrity.md](../communication-integrity.md) §3.1). The publisher admits a waiting subscriber at its next loan (each send takes one), housekeeping
tick or graph event. That is at once, unless the reservation is refused (§Failure). To receive the first
frames, wait until the subscriber's `waiting_publishers` is 0 before the publisher starts sending:
`InputState.transport.waitingPublishers` in C++, `InputState::transport.waiting_publishers` in Rust.
Meanwhile the publisher's node runs its `WaitSet`, or takes loans, so that the admission happens.

### 6.6 Ordering evidence

`scripts/loom.sh` runs `crates/hypha_shm/tests/loom.rs` (with `tests/loom/order.rs`) on the code of `ring.rs`, `masks.rs` and
the entry words of `layout.rs`: `SHM-R1`..`R4`, `SHM-P1`..`P3` with one and two subscribers and
across the 64 hold bitsets, the generation reset, the lock-free reads of a subscriber and a
publisher entry, a listing during an add and a free or across two adds, the replay of a latched
slot, a popped entry that names a placed chunk (`SHM-K1`), a chunk release against a pop that holds
its bit (`SHM-K2`), a reader unit whose region and chunk are both placed before its hint or an
entry names them (`SHM-K3`), the release of a departed generation's region beside the read of the
next generation's, commit-time sequencing across concurrent senders, and `SHM-W1` and `W2` with
one and two senders and with a subscriber that moves to another `WaitSet` (the flag steps of
`wake_entry` and the `WaitSet` scan). No preemption bound is set (two minutes). Loom
orders a store against the last access of its atomic only, so a model pops on a spawned thread
and pushes on the main one (`loom.rs`). A payload is a `Relaxed` word (a missing edge shows as a
stale read) and a loom `UnsafeCell` (a write not ordered after the last read fails the model).
Threads stand for processes: the words are one coherent `MAP_SHARED` mapping, ordered by the
same memory model. The waker's compare-and-swap is one word, so a detach never undoes a newer
attach. Miri runs the ring stress test under 32 seeds. Planted bugs fail the models.

The chunked port's tests (`fault_tests::chunks*`) count and drive steady time with a test clock;
loss is the subscriber's own count of missing sequences. Not covered: a subscriber's mapped bytes
and `VmLck` against `port_bytes` (its mappings depend on which chunks its frames came from), and a
child under a real `RLIMIT_MEMLOCK` (the refusal is injected at the open instead).

`tests/delivery_model.rs` checks the delivery rules against a reference model; its header states
the rules and what is not modelled. A case is a drawn sequence of opens, closes, loans, sends,
receives, holds and releases on one topic, with one session per endpoint, in one process and one
thread. After each operation the transport and the model must agree, and a case leaves no file in
the domain. The model accepts the loss of the frames a publisher leaves queued when it closes
(#616). Planted bugs fail it (2026-12-19): a ring one entry deeper, a third borrowed sample, a held
slot taken as free, a send that skips a subscriber, and an eviction that keeps its hold bit.

Planted bugs in `SHM-P5` fail the tests (2026-12-19): a hold bit counted for a slot outside the
record, a limit that never trips, a limit taken from the record without reading what the
subscriber let go of, an eviction that keeps its slot in the record, and a limit one slot lower.
The last two are caught by `masks.rs` and by the delivery model.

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
  file (`SHM-D3`, #771). A `WaitSet` frees its slot on drop. Any other
  clear of a slot is a reclaim's, of a dead node's slots, under the registry write lock that a
  bind holds too: no clear can meet a slot that a live node has just taken.
- A subscriber entry holds the packed `(slot, generation)` handle of its `WaitSet` and a
  pending flag. A publisher, after a push:
  `if pending.swap(1) == 0 { word += 1; FUTEX_WAKE(word) }` (on macOS `os_sync_wait_on_address`
  and `os_sync_wake_by_address_all`, which need macOS 14.4). It reads the handle after it raised the
  flag, so a subscriber that moves to another `WaitSet` meanwhile is woken there. A subscriber with the flag raised
  costs no call; an idle one costs one (`SHM-W1`). A failed wake lowers the flag.
- The `WaitSet` reads the word, then `pending.swap(0)` on each attached entry, dispatches,
  then `FUTEX_WAIT`s on the value it read: a ring after the read ends the wait (`SHM-W2`).
  A run that starts, or that finds a new registration, takes the flags first: one that is up already
  rings no bell.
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
| `bell::BellTable::map(file, slots)`, `wait(slot, seen, timeout)`, `ring(slot)` | one shared table; each slot is viewed only as two aligned `AtomicU32` words (ring counter, flags) and two `AtomicU64` fields; `FUTEX_WAIT` while the counter holds `seen`; increment plus `FUTEX_WAKE`. |
