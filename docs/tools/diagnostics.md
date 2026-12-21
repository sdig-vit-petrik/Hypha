# Diagnostics for technicians

`hypha_sovd` keeps the fault memory of a vehicle and serves it over SOVD (ISO 17978) to a
technician's screen (#822). This page grows with the server; today it holds the fault memory.

## What becomes a fault

A developer writes checks (#819). The check's name is the fault code, `CHECK:<name>`. Its
description is the fault's name, and its message is what the technician reads.

| Source | Code | Fault while |
|---|---|---|
| A declared check | `CHECK:<name>` | `ERROR` or `STALE`; `WARN` is a fault of severity warning |
| A node | `NODE_DEAD` | It was seen and is dead, or its state went silent |

## Rules

- A fault is stored after 2 failing reports in a row. Nodes report once a second.
- A stored fault stays, active or not, until a technician clears it. Clear removes the record. A
  fault that still fails is stored again after 2 reports.
- A record holds the code, the name, the worst severity, whether it fails now, the times it
  became active since the last clear, the first and last time, and the last message.
- A time is the boot number, the nanoseconds since that boot and UTC as the host had it. UTC can
  be wrong before the host's time is set; boot and time since boot order the records then.
- The memory holds 256 records. When it is full, the oldest record that is not active goes first,
  and the loss is counted. When all are active, the new fault is not stored and is counted.
- The engine reads no clock. The rules are in `apps/hypha_sovd/src/fault.rs`.

## The file

- The memory is one file, `faults`, in the server's state directory. It is written whole: to
  `faults.tmp`, synced, the old file renamed to `faults.prev`, the new one to `faults`, and the
  directory synced.
- Each file has a format version, a generation that counts the writes, and a CRC-32C.
- At start the server takes the newest file that verifies. If the current file does not verify,
  the server says so as a fault of its own and keeps the bad file. It never guesses a record.
- A new fault and a clear are written at once. A pass only changes the record's state, and is
  written at most once every 10 s and at a clean stop.
- The format is in `apps/hypha_sovd/src/memory.rs`.
