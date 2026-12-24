# Rail standards

Where hypha stands against two rail standards: EN 50159 (safety-related communication) and
EN 50716 (software development). For each topic it names what hypha has, where the evidence is
and what is missing.

Readers: an integrator who uses hypha in a rail system, and their assessor.

## 1. Status

- hypha is SIL 0: it claims no safety integrity, and compliance with neither standard. It does not
  claim the basic integrity of EN 50716 ([safety-manual.md](safety-manual.md) §1). This document is a
  map, not a claim.
- One author made the mapping, from secondary sources and not from the text of the standards. Check
  each clause number and each threat against the edition your contract names.
- EN 50716:2023 replaces EN 50128 and EN 50657. The standards bodies list an amendment to it
  (A1) and a 2026 edition of EN 50159.
- The other evidence of this repository is written for IEC 61508-3. [isa-checklist.md](isa-checklist.md)
  §2 has that mapping, and section 3 points to its rows.

## 2. EN 50159: communication

EN 50159 is about messages between equipment over a transmission system. hypha carries messages
between processes of one host. The first table applies the same list of threats to both sides of a
system that uses hypha:

- The bus: a message from one hypha node to another ([communication-integrity.md](communication-integrity.md) §3).
- An incoming gateway route: a dataset from a fieldbus or a network ([gateway.md](gateway.md) §5).

The bus fits the idea of a closed system (category 1) only while AoU-12 and AoU-13 of the
[safety manual](safety-manual.md) hold: every process under the domain's user belongs to the system.
A radio link between vehicles is an open system. hypha gives it no protection.

### 2.1 Threats

| Threat | On the bus | On an incoming gateway route | What the system adds |
|---|---|---|---|
| Repetition | Refused by the sequence number (FM-13) | TRDP: a telegram with the last sequence counter is not published again. Other routes: not detected | A sequence number in the payload (AoU-10) |
| Deletion | Counted in `loss.sequence` (FM-15). Silence makes the input `Stale` (FM-17) | Not counted. Silence makes the subscriber's input `Stale` | A sequence number in the payload (AoU-10); a queue sized for the traffic (AoU-07) |
| Insertion | Not detected (FM-20) | Not detected | A source identity in the payload (AoU-10); no other process in the domain (AoU-12, AoU-13) |
| Re-sequencing | Refused by the sequence number (FM-14) | Not detected | A sequence number in the payload (AoU-10) |
| Corruption | Refused by the CRC-32C (FM-10, FM-11) | Refused by the CRC-32 when the route or its message declares one. Without one: not detected | A residual error rate that fits the function, or a safety code in the payload (AoU-09) |
| Delay | The input is `Stale` after `silence_ms`, counted from the send time (FM-16) | Not detected: the age counts from the gateway's receive | A time stamp from the source in the payload (AoU-10) |
| Masquerade | A frame of another topic is refused (FM-20a). Another sender on the right topic is not detected (FM-20) | Not detected | A source identity in the payload (AoU-10); a cryptographic code on an open network |

The checks of the payload belong to the node that uses the value, or to a safety layer such as SDTv2
below the application. The gateway refuses `sdtv2` for now and passes a safety trailer through as
bytes ([gateway.md](gateway.md) §7). A life sign shows a source that stopped behind a relay that
still sends: `setAlive()` with `stagnation_ms` on the input, `alive_field` on an outgoing route
(AoU-08).

### 2.2 Defences

| Defence | In hypha | Missing |
|---|---|---|
| Sequence number | `sequence` of each frame, checked for each publisher | On fieldbus datasets |
| Time stamp | `transport_sent_nanos`, on the monotonic clock of the host | It cannot be compared between two hosts |
| Time-out | `silence_ms` of a cycle input and of an outgoing gateway route | An input tagged `unsupervised`, a plain subscriber (AoU-03) |
| Source and destination identifiers | Destination: the topic code in the CRC. Source: `publisher_id` separates senders | The sender is not checked against an expected one |
| Feedback message | None. A send does not report delivery | A reply topic, written by the application |
| Identification procedure | None | All of it |
| Safety code | CRC-32C on the bus, CRC-32 on a route | A calculated residual error rate; independence of the code from the transport, which runs in the same process |
| Cryptographic techniques | None | All of it |

## 3. EN 50716: software development

"Evidence" names the document, and the row of the audit list with the same topic.

| Topic | Clause | Evidence | Missing |
|---|---|---|---|
| Organization, roles, independence, competence | 5 | [safety-plan.md](safety-plan.md) §3; ISA-20 | An independent verifier, validator and assessor (#855). No competence records |
| Lifecycle and documents | 5, Annex C | [safety-plan.md](safety-plan.md) §2, §6 | A document plan in the terms of the standard |
| Testing and verification | 6 | [verification-plan.md](verification-plan.md) §2; ISA-11 to ISA-14 | A person independent of the author |
| Validation and assessment | 6 | None; ISA-21, ISA-24 | The integrator validates the system. No assessment exists (#855) |
| Quality assurance and configuration management | 6 | [safety-plan.md](safety-plan.md) §5; [release-policy.md](release-policy.md); ISA-17 | A quality system that an outside body has checked |
| Traceability | 6.5 | [traceability.md](traceability.md); ISA-05 | — |
| Modification and change control | 6 | [safety-plan.md](safety-plan.md) §4; ISA-18 | The impact check names no requirement (#855) |
| Support tools, classes T1 to T3 | 6.7 | [tool-qualification.md](tool-qualification.md); ISA-15 | A qualified compiler (ISA-22) |
| Requirements | 7 | [requirements-specification.md](requirements-specification.md); ISA-04 | — |
| Architecture and interfaces | 7 | [architecture.md](architecture.md); [interface-specification.md](interface-specification.md); ISA-06, ISA-08 | — |
| Pre-existing software | 6.5, 7.3 | [dependency-assessment.md](dependency-assessment.md); ISA-16 | The kernel is accepted by the integrator (AoU-23) |
| Component design and coding standards | 7, Annex A | [rust-style.md](rust-style.md); [cpp-style.md](cpp-style.md); ISA-09, ISA-10 | A component design document. The `unsafe` code has no second reviewer |
| Integration with the hardware | 7 | None; ISA-23 | Tests and timing figures on the target |
| Techniques by integrity level | Annex A | [verification-plan.md](verification-plan.md) §2 names the tables of IEC 61508-3 | The same selection against the tables of EN 50716 |
| Application data and parameters | 8 | A refused configuration ends the start with exit code 78 ([tools/running.md](tools/running.md)) | The integrator checks the parameter values |
| Deployment and maintenance | 9 | [release-policy.md](release-policy.md); [examples/systemd](../examples/systemd/README.md) | A deployment record for each vehicle |

## 4. Use in a rail system

- hypha is pre-existing software in the integrator's project. Its safety manual, failure analysis and
  assumptions of use are the input to the integrator's argument.
- Give a function with a SIL its own protection in the payload, and a safe state that needs no
  message from hypha (AoU-01, AoU-10).
- Keep the functions that only advise the driver, record or display apart from it, each in its own
  process (AoU-15).
