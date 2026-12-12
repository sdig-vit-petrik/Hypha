# Chunked ports: grow by adding, never by replacing

Design note for PR #869 (Refs #650), replacing §6.5 of
[shm-transport.md](../architecture/shm-transport.md); fold it in and delete it once implemented.
The stream shape of #869 and its API (`queueSize`, `latched`, `maxPayloadDynamic`) stay.

## 1. Why replacement goes

Review of #869 reproduced six defects of moving readers to a new segment (lost frames, lost
latches, retired ports, pinned ports, failed sends, undercounted sizes). Here mapped memory never
moves. A port grows by adding a chunk and shrinks by releasing one. Each (publisher, reader) pair
has one ring for the port's whole life.

## 2. Layout

A port is its control-segment entry, its slot chunks and its region chunks, one file a chunk.

```text
streams/<key>/ctl              control segment, magic HYCTL004
streams/<key>/p<id>.s<serial>  slot chunk: 64-byte header, then slots; magic HYSLT001
streams/<key>/p<id>.r<rank>    region chunk: page-aligned subscriber regions, no header
streams/<key>/p<pid>-<n>.new   a chunk being prepared
```

The loan and latch bits move to the publisher's heap, 2 bits per slot, allocated and freed with
each slot chunk. No other process reads them, and a fixed part would cost a page per port.

### 2.1 Slot chunks

- A slot chunk holds `n` slots of one slot size `s` (`layout::slot_size`), slot `k` at byte
  `64 + k·s`. Its header is written before the rename and never changes: magic, port id, serial,
  base index, `n`, `s`, max payload. A subscriber reads it once with `read_exact_at`.
- `serial` numbers a port's chunks from 1, never reused (48 bits). Slot `k` has the global index
  `base + k` of an index space of 32768; the base is the lowest free range that fits `n`.
- A chunk is reserved whole with `posix_fallocate` before it is mapped (§4.4). The publisher then
  closes the file, so a port holds no descriptor.
- Every chunk has owners. The base chunk is the publisher's: 1 latch slot and `L` loan slots. Any
  other chunk belongs to the readers it was made for and holds `q + 2` slots for each, with
  `q = effective_queue(depth, s)`. A chunk is not filled to its last page, so the index space and
  the sizing figures stay exact.
- A slot class is the chunks of one slot size. A loan claims only in owned chunks of the current
  class, lowest index first. Unowned chunks and chunks of an older class only drain.

### 2.2 Region chunks

- Region `j` holds subscriber `j`'s ring (260 words) and its hold bitset over the whole index space
  (512 words): 6176 bytes, rounded to the page. That is 8 KiB on 4 KiB pages and one page on 16 KiB
  and 64 KiB pages.
- Rank `r` holds the regions of subscriber slots `[2^(r-1), 2^r)`; rank 0 holds slot 0. Seven files
  cover 64 slots. A port whose readers sit below slot `2^r` maps `2^r` regions.
- On 4 KiB pages a region's second page holds the hold words of indices 16128 and above. It is
  reserved just before a slot chunk takes such an index; a region chunk made after that is reserved
  whole. No page is written before it is reserved (`SHM-D1`).
- Subscriber `j` maps its own region writable and nothing else of the chunk (`SHM-D2`).

### 2.3 Ring entries and masks

- A ring entry is `serial << 16 | index`, `index` the global index. Entry 0 never occurs.
- A hold bit sits at the global index in each region, so a chunk needs no layout of its own there.
  `Masks` takes a chunk (base, `n`, its heap flag words) and a fixed array of 64 hold slices, one
  per mapped region. `SHM-P1` to `P4` hold over global indices.
- The ring code, its capacity of 256 and `SHM-R1` to `R5` stay.

### 2.4 Control segment

- The publisher table goes back to 64 entries. `PortState::Retired` and the logical publisher id
  go: a publisher has one port for life, so #761 holds by construction.
- A publisher entry has 5 words: `STATE`, `NODE`, `PORT`, `ADMITTED` (bit `j` set while slot `j` is
  admitted at the generation the publisher saw) and `STATUS` (0, or the code of the last failed
  growth). The segment is 976 words: 2 pages on 4 KiB pages, one fewer than today.
- Subscriber entry word 5, unused today, becomes `CHUNKS`, a hint counter (§3).
- Publishers write `ADMITTED`, `STATUS` and `CHUNKS` without the registry lock, as `PENDING` today.
  They never change which entries exist, so `SHM-C2` holds.

## 3. Discovery and ordering

A file operation that returned is seen by every later system call on the host, as today's open
of a listed `p<id>` assumes.

- `SHM-K1` publish: a chunk is written, sized, reserved and renamed before any ring entry names it.
  The push's `Release` store of `tail` (`SHM-R3`) follows the rename. A subscriber opens a chunk by
  name only after its pop's `Acquire` load of `tail`, so the file is there.
- `SHM-K2` release: a slot chunk is released only after `Acquire` reads of zero in its loan and
  latch bits and in each region's hold bit of each of its slots. `hand_over` sets a hold bit before
  the push, and a subscriber clears its bit (`Release`) only after its sample is gone. No ring
  entry names a released chunk, no sample reads it, and a remaining mapping stays valid (`SHM-D1`).
- `SHM-K3` admission: the publisher maps region `j`, clears its hold bits (`SHM-P4`), resets the
  ring to generation `g` (`Release`), pushes the latched slot, sets bit `j` of `ADMITTED` and wakes
  `j`. A ring is reset to `g` at admission only, so a ring of the reader's own generation means
  admitted. A subscriber pops only such a ring (`Acquire`), as today.
- `SHM-K4` hint: after it makes a region chunk or releases a slot chunk, the publisher increments
  `CHUNKS` (`Release`) in each active subscriber entry. A receive loads its hint once (`Acquire`).
  On a change it opens the region it lacks, and drops each cached chunk mapping that holds no
  sample and whose name is gone. A missed hint costs one receive of delay; admission also wakes.
- `SHM-K5` lookup: a subscriber finds a chunk by the entry's serial, maps it once read-only and
  checks `base <= index < base + n`. It peeks at the head entry and maps its chunk before it pops,
  so a chunk it cannot map loses no entry uncounted (§5). An unknown serial or an index outside
  its chunk was written by a faulty peer: the entry is skipped and logged (`SHM-R5`).
- `SHM-K6` region release: a region chunk is released under the registry write lock, after the
  publisher has read again that no slot of its rank is active. A subscriber joins under the same
  lock, so none maps a region chunk being released.

## 4. Growth and admission

### 4.1 When and what

A publisher admits waiting subscribers at its next loan, at a send, and at the session's
graph-event hook (`Transport::replay_latched`, extended to every publisher). A send admits only
when no file must be made, so a send never creates a file. Growth follows a new reader, a reader
with a deeper queue (a new entry), or a larger message (§4.2).

For waiting subscriber `j` the publisher adopts an unowned chunk of the current class with exactly
`q_j + 2` slots, or makes one owned by `j`. It makes the region chunk of `j`'s rank when missing.
Then it admits `j` (`SHM-K3`). A burst of joins found in one pass makes one slot chunk for all.
Admitted readers keep their ring, queued entries and borrowed samples. The latched sample stays in
its slot, and a new reader gets that slot pushed. Nothing moves the latch any more.

### 4.2 Slot class growth

A growable publisher's loan above its slot size makes one chunk of the next power of two that
fits. It holds the base and every admitted reader's queue at the new size, owned by them together.
It is made under the growth mutex while other threads go on in the old class, whose sends still
deliver. Old chunks lose their owners and go as each drains (§6). Admitted readers stay admitted.
A refused class growth fails that loan (`ResourceLimit`). A bounded publisher keeps its class.

### 4.3 Who is served

A publisher serves exactly its admitted readers. Its owned slots of the current class are at least
`1 + L + Σ(q_i + 2)` over them, so a loan finds a slot. Each admitted reader gets every frame or a
counted eviction of its own full queue (`SHM-R4`). A waiting reader gets nothing from that
publisher. Its stream from it starts at admission, with no sequence gap counted before.

### 4.4 Reservation

A chunk is reserved whole when made, and a reader is admitted only after. A loan never calls
`posix_fallocate`. A full `/dev/shm` mid-run can then stop a growth, never a send to an admitted
reader. Reserved slots are never given back, so a kept chunk is reused, not made again. The price:
an idle reader's queue takes its `/dev/shm` at admission rather than over the first sends (§7).

### 4.5 What the user sees

- `Subscriber::waiting_publishers()` counts live publishers of its streams that have not admitted
  it. It reaches `InputState.transport.waiting_publishers`, C and C++. This changes the C ABI
  (`HyphaInputState`) and needs the owner's approval.
- A subscriber that has waited for a publisher for 2 s of its session's steady time logs one
  warning for that port and generation, naming the topic, the publisher's node and the `STATUS`
  cause. It logs one info line when admitted after that.
- `Publisher::waiting_subscribers()` counts the subscribers it has not admitted. `hypha topic
  list -v` adds the count from `ADMITTED`, `2 subscribers (1 waiting)`; that needs approval.

## 5. Failure

A growth fails on a refused `posix_fallocate` (full `/dev/shm`), `EMFILE`, `ENOMEM` (`RLIMIT_AS`,
a 32-bit address space), `EAGAIN` (`RLIMIT_MEMLOCK` under `HYPHA_MLOCK=1`), no free index range, or
a full record table (128 chunks).

- Existing chunks keep serving every admitted reader; nothing mapped is touched. The reader that
  waits stays waiting and visible (§4.5), and `STATUS` names the cause.
- Tries go by the session's steady source (`Pace`), never by loans: after 1, 2, 4, 8, 16, then
  every 32 s. A leave makes the next try due 1 s after the last, since it may free space. Under a
  manual pace the driven clock decides. Between tries no loan opens a file.
- The publisher warns at the first failure, then at most once a minute with the count held back,
  and logs one info line at the first success after a warning.
- A half-made chunk unlinks its temporary when it drops. A waiting reader's chunk stays, counted.
- A subscriber that cannot map a slot chunk does not pop. Its receive returns `ResourceLimit`, and
  it tries the mapping again after 1 s of steady time, not at each receive. Its ring evicts
  meanwhile, counted, so the loss shows as missing sequences.

## 6. Shrink

- An unowned current-class slot chunk is released once its slots are free (`SHM-K2`) and both held
  for 10 s of steady time. A reader reconnecting meanwhile at the same depth adopts it: no files.
- An older class's chunk goes once its slots are free; with the record table full, so does the
  oldest free unowned chunk. A region chunk goes once its rank was inactive 10 s (`SHM-K6`).
- A release drops the record, unlinks the file, unmaps it and bumps `CHUNKS`. A subscriber drops its
  mapping at its next receive once it holds no sample of it; a borrowed sample keeps it (`SHM-D1`).
- A reader that never drops its samples pins 2 slots, so at most 2 chunks of a publisher beyond the
  need. New frames evict its queued entries into owned chunks.

## 7. Sizing facts

`P` is the page size, `s` the slot size, `L` the loans (default 2), `q_i` each reader's queue,
`G` the region stride (8, 16 or 64 KiB for 4, 16 or 64 KiB pages), `W` the regions mapped (the
next power of two at or above the highest reader slot plus one), `ceil_P` a round-up to `P`.

| Item | Bytes |
|---|---|
| Slot chunks of a port | `ceil_P(64 + (1+L)·s) + Σ_i ceil_P(64 + (q_i+2)·s)` |
| Publisher maps | slot chunks + `W·G` + control `ceil_P(7808)` |
| A reader maps, per publisher | slot chunks + `G`, plus `ceil_P(7808)` once per stream |
| `/dev/shm` of a port | slot chunks + `W·G` (on 4 KiB pages `W·4096` below index 16128) |

- These are what is mapped and reserved in steady state. A reader that leaves counts for 10 s. A
  growable publisher's previous class counts until it drains, and after a class growth a reader
  that leaves counts until its shared chunk has no owner. Nothing else: no first-port floor, no
  old and new port at once.
- `hypha topic pool` prints these rows from the function the transport sizes with
  (`qos::port_bytes`); today it omits the floor and the regions. The output change needs approval.
- A reader maps every reader's queue (the pool is shared), so a heavy topic can exceed a 32-bit
  address space in a reader that wants one sample.
- AoU-24 becomes: `RLIMIT_MEMLOCK` (or `CAP_IPC_LOCK`) covers the baseline `VmLck` plus, from
  `hypha topic pool`, the publisher row of each port the process owns and the reader row of each
  port it reads, at the most readers the topic has at once, with the exceptions above. `/dev/shm`
  covers the ports' `/dev/shm` rows and the control segments.

Idle cost per topic, 4 KiB pages, payload 64 bytes, one publisher. With no reader, `/dev/shm` holds
12 KiB (control 8, base chunk 4) against 20 KiB today. With one default reader it holds 24 KiB
(plus region 4, reader chunk 8) against 20 KiB today before sends and 28 KiB after 37 sends. The
publisher's `VmLck` per topic is 28 KiB, as today. 200 such topics take 4.7 MiB of `/dev/shm`,
the figure measured on #869; T8 checks it. A larger payload pays its queues at admission (§4.4).

Worst case, 64 readers of 256, `L = 2`. Slot chunks are mapped by the publisher and by each reader.
Regions add 512 KiB (4 KiB pages) or 4 MiB (64 KiB pages) to the publisher.

| Payload | Slot `s` | `q` | Slots | Slot chunks, 4 KiB pages | 64 KiB pages |
|---|---|---|---|---|---|
| 64 B | 120 | 256 | 16515 | 2.00 MiB | 4.06 MiB |
| 1 KiB | 1080 | 256 | 16515 | 17.25 MiB | 20.06 MiB |
| 64 KiB | 65592 | 256 | 16515 | 1033.2 MiB | 1036.3 MiB |
| 1 MiB | 1048632 | 63 | 4163 | 4163.3 MiB | 4167.1 MiB |
| 5 MB mono8 | 5038952 | 13 | 963 | 4627.9 MiB | 4630.4 MiB |

## 8. Crash and upgrade

- A dead node's reclaim removes `p<id>.*` of each of its ports and the `.new` files of its pid.
- A publisher killed mid-growth leaves a temporary, reclaimed by pid, or a placed chunk that no ring
  names, reclaimed with the port. A live publisher whose growth fails after the rename unlinks it.
- Magics move to `HYCTL004` and `HYSLT001`. Two revisions refuse each other's streams with status 6
  and a line naming the segment. Run `hypha clean` after the upgrade. Wire format and bells stay.

## 9. User-visible failure modes

| Condition | Publisher | Admitted reader | New reader | Log (throttled) | Recovery |
|---|---|---|---|---|---|
| `/dev/shm` full at a join | sends succeed | every frame | waiting, `ResourceLimit` | warn, then 1/min | timed try once space frees |
| `/dev/shm` full, no join | sends succeed | every frame | none | none | none needed |
| Publisher `RLIMIT_MEMLOCK`, `RLIMIT_AS` | sends succeed | every frame | waiting | as above | timed try, or a leave |
| Record table or index space full | sends succeed | every frame | waiting, cause named | as above | a release |
| Class growth refused | that loan `ResourceLimit` | every frame sent | waiting if new class | as above | a later large loan, timed |
| Reader cannot map a chunk | none | `ResourceLimit`; loss as missing sequences | as admitted | one error, one info | mapping tried each 1 s |
| Reader holds samples forever | none | it alone stops | unaffected | borrow warning | it drops them |
| Corrupt ring entry | none | entry skipped | none | one warn per receive | none needed |
| Publisher killed mid-growth | gone | publisher count drops | none | reclaim line | node reclaim |
| Previous revision's domain | status 6 | refused | refused | error naming segment | `hypha clean` |

## 10. Test plan

Tests count, never time (#64); a test clock drives steady time. Loss is the reader's own
`loss.sequence`, never a transport counter. A child is the test binary run again with a role.

| Test | Proves | Mutations it kills |
|---|---|---|
| T1 cross-process growth | a child reader keeps up while 63 readers join and leave in bursts; `loss.sequence` 0, order kept | replace instead of add; push before rename; entry without serial; reader mapping dropped on growth |
| T2 cross-process shrink | after leaves and 10 s of test clock the files are gone; a sample a child holds across the release still verifies; the child's maps lose the chunk after the drop | release with a held bit; release before 10 s; unmap with a sample held; no `CHUNKS` bump |
| T3 full `/dev/shm` | a child in a user and mount namespace with a 4 MiB tmpfs at `/dev/shm`: 2000 of 2000 sends succeed, the admitted reader's `loss.sequence` is 0, the new reader shows `waiting_publishers == 1` and one warning, at most one creation per second of test clock; after the filler goes and 1 s passes it is admitted | reserve at loan; try at each loan; existing chunks dropped on failure; admission before reservation |
| T4 `RLIMIT_MEMLOCK`, `RLIMIT_AS` | a child reader under a limit gets `ResourceLimit`, its `loss.sequence` equals sent less received, another reader is untouched; a child publisher under a limit keeps admitted readers whole | pop before map; retry at each receive; a failed growth that stops sends |
| T5 concurrency | 4 sender threads and threads that join and leave, one reader in a child: each publisher's sequence is strictly increasing and gap-free for admitted readers | deliver outside the port lock; latched push before the reset; `ADMITTED` before the reset |
| T6 latch | a latched sample survives 10 growths; each late reader gets the same bytes once; no reader gets it twice | latch copied or moved; latched push to an admitted ring |
| T7 eviction | a reader that drains one in three: `loss.sequence` equals sent less received | uncounted eviction; drop counter reset at growth |
| T8 sizing | over readers, depths, payloads and the host page: `st_blocks` of `p<id>.*`, the publisher's and a child reader's mapped bytes, and the child's `VmLck` under `HYPHA_MLOCK=1` equal `qos::port_bytes`; `hypha topic pool` prints the same | page fill; a floor chunk; rank off by one; tool and transport apart |
| T9 crash | a child publisher killed after each growth step (create, reserve, rename, reset) leaves no `p<id>.*` and no `.new` after reclaim | reclaim of `p<id>` only; temporary kept |
| T10 revision | a `HYCTL003` stream and a slot chunk of another magic are refused with status 6 and a line | old magic kept |
| T11 loom | chunk publish, pop, lookup; release against a pop that holds its bit; entry encode and decode | `Relaxed` hold read at release; push before publish; release before the bit read |
| T12 limits | full record table, fragmented index space, second region page reserved before index 16128 | write before reserve; no early release when full |

T3 needs unprivileged user namespaces and otherwise fails naming the sysctl. T8 and T4's `VmLck`
part are Linux only. `RLIMIT_AS` in T4 stands for a 32-bit target.

## 11. Migration from the current branch

Goes: `publisher/growth.rs` except retry and warning state (`replace`, `build`, `remove`,
`retire_into`, `adopt_latched`, `target`, `SHRINK_FACTOR`, `REGION_STEP`, `Backoff`, `MAX_BACKOFF`);
`Ports.retired`, `PortSync.retired` and `reserved`; `removed_drops`, `stranded`;
`PortState::Retired`; `MIN_RETIRED_HEADROOM`; the logical publisher id; `first_in_order`,
`take_in_order`, `Unread::holds_back`; the growth models of `tests/loom/order.rs`;
`qos::first_port_*`; `fault_tests/growth.rs`, rewritten as T1 to T7.

Comes: `chunk.rs` (make, open, release a chunk), admission in `publisher/`, a chunk cache in
`subscriber/`, `Masks` over chunks, `qos::port_bytes`, and a first-slot offset in
`hypha_sys::shm::SlotPool::map` (a shm-transport §8 change). Estimate: about 1,000 production
lines out and 1,000 in, and 800 test lines rewritten. Steps, each green and its own pull request:

1. Ring entry with serial, `Masks` over chunks, `SlotPool` offset, magics, loom; one chunk a port.
2. Reader-owned slot chunks reserved whole, admission by `SHM-K3`; slot-size growth still replaces.
3. Region chunks, `CHUNKS`, locked region release, class growth by chunks; replacement, the
   128-entry table and `take_in_order` deleted.
4. Shrink with hysteresis; retries on steady time.
5. After approval: `ADMITTED`, `STATUS`, `waiting_publishers` in Rust, C, C++, and tool output.
6. Docs (shm-transport §5.2, §6.1, §6.5, §6.6, AoU-24, FM-113, features.md, cpp-api/qos.md,
   tools/observing.md); this note is deleted.

## 12. Open questions for the owner

1. §4.4 reserves a reader's queue at admission, for the full-`/dev/shm` guarantee. An idle topic
   with readers then pays its queues up front. Accept?
2. The C ABI field `waiting_publishers` and the output of `hypha topic list -v` and `pool`.
3. On 64 KiB pages each chunk costs 64 KiB at least. Should a reader whose queue fits the base
   chunk's last page get no chunk? Sizing would then depend on join order.
4. T3 makes unprivileged user namespaces a test-host requirement.
