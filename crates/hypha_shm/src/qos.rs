//! The stream shape of a topic. The rules are `hypha_core::port::qos`; this module sizes
//! them in this transport's layout.

use hypha_core::port::{PayloadCapacity, PortError, TopicSpec};

pub use hypha_core::port::qos::{
    DEFAULT_QUEUE, MAX_LOANED_SAMPLES, MAX_PUBLISHERS, MAX_QUEUE, MAX_QUEUE_BYTES, MAX_SUBSCRIBERS,
    PoolSize, effective_queue, pool_samples_for, queue_depth,
};

/// The pool of one publisher for subscribers whose queues hold `depths` samples, whose
/// messages are at most `payload` bytes, holding `loaned_samples` loans:
/// [`pool_samples_for`] slots of the frame header and `payload`, each queue held to
/// [`MAX_QUEUE_BYTES`] ([`effective_queue`]).
#[must_use]
pub fn pool_size(
    depths: impl IntoIterator<Item = usize>,
    loaned_samples: usize,
    payload: usize,
) -> PoolSize {
    let sample_bytes = crate::layout::slot_size(payload);
    let queues = depths.into_iter().map(|depth| effective_queue(depth, sample_bytes));
    hypha_core::port::qos::pool_size(queues, loaned_samples, sample_bytes)
}

/// The payload capacity of a publisher of `spec`: the encoded size of a fixed-size type,
/// else what the spec asks.
///
/// # Errors
/// [`PortError::InvalidTopic`] for a definition that does not describe its type or does not
/// hash to its MD5, [`PortError::InvalidArgument`] for a limit of zero on a variable type.
pub(crate) fn resolve_payload(spec: &TopicSpec) -> Result<PayloadCapacity, PortError> {
    use hypha_msgdef::size::{EncodedSize, SizeError, verified_encoded_size};

    let refuse = |what: String| {
        log::error!(target: "hypha/transport", "hypha_shm: topic '{}': the definition of {} {what}",
            spec.name, spec.data_type);
        PortError::InvalidTopic
    };
    let fixed = match verified_encoded_size(&spec.data_type, &spec.md5, &spec.definition) {
        Ok(EncodedSize::Fixed(size)) => Some(size),
        Ok(EncodedSize::Variable) => None,
        // Only an empty message has empty text, and its MD5 says so.
        Err(_) if spec.definition.is_empty() => None,
        Err(SizeError::Unreadable) => return Err(refuse("does not fully describe it".to_owned())),
        Err(SizeError::Md5Mismatch { computed }) => {
            return Err(refuse(format!("hashes to {computed}, not to its MD5 {}", spec.md5)));
        }
        Err(SizeError::NestingTooDeep { limit }) => {
            return Err(refuse(format!("nests deeper than {limit} levels")));
        }
        Err(SizeError::TooLarge) => {
            return Err(refuse(format!(
                "expands to more than {} nested messages or {} bytes",
                hypha_msgdef::spec::MAX_EXPANDED_MESSAGES,
                usize::MAX
            )));
        }
    };
    hypha_core::port::qos::resolve_payload(spec.payload_capacity, fixed)
}

/// What one publisher's port maps and reserves in steady state, on pages of `page` bytes
/// (`docs/architecture/shm-transport.md` §6.5): the base chunk of the latch and the loans,
/// one chunk of each subscriber's queue plus 2, the subscriber regions and the stream's
/// control segment. A subscriber that leaves counts for 10 s, and a growable publisher's
/// previous slot class until it drains; nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortBytes {
    /// The page size of the figures.
    pub page: usize,
    /// Bytes of one slot: the frame header and the payload, aligned.
    pub slot_bytes: usize,
    /// Slots of the port: `1 + loans + Σ(q_i + 2)`.
    pub slots: usize,
    /// The regions the publisher maps, `W`: the next power of two at or above the highest
    /// subscriber slot plus one.
    pub regions: usize,
    /// Bytes of the slot chunks, each rounded up to a page.
    pub slot_chunks: u64,
    /// Bytes of one subscriber region, `G`: its ring and hold bitset rounded up to a page.
    pub region_bytes: u64,
    /// Bytes of the stream's control segment, rounded up to a page; mapped once per stream.
    pub control: u64,
    /// What the publisher maps: the slot chunks, `W` regions and the control segment.
    pub publisher_maps: u64,
    /// What a subscriber maps of the port at most: the slot chunks and its region. The
    /// control segment comes once per stream on top.
    pub reader_maps: u64,
    /// What the port reserves of `/dev/shm`: the slot chunks and the reserved part of the
    /// regions (on 4 KiB pages one page of each until an index needs the second).
    pub shm: u64,
}

/// The [`PortBytes`] of a publisher holding `loaned_samples` loans whose messages are at most
/// `payload` bytes, for subscribers in slots 0 up whose queues hold `depths`, on pages of
/// `page` bytes.
#[must_use]
pub fn port_bytes(
    depths: &[usize],
    loaned_samples: usize,
    payload: usize,
    page: usize,
) -> PortBytes {
    use crate::layout::{chunk_bytes, high_index, region_stride, slot_size};
    let page = page.max(crate::layout::WORD);
    let round =
        |bytes: usize| u64::try_from(bytes.div_ceil(page).saturating_mul(page)).unwrap_or(u64::MAX);
    let slot_bytes = slot_size(payload);
    let queues: Vec<usize> = depths
        .iter()
        .map(|depth| {
            effective_queue(*depth, slot_bytes)
                .saturating_add(hypha_core::port::qos::MAX_BORROWED_SAMPLES)
        })
        .collect();
    let base = loaned_samples.saturating_add(hypha_core::port::qos::HISTORY_SIZE);
    let slots = queues.iter().fold(base, |total, queue| total.saturating_add(*queue));
    let slot_chunks = std::iter::once(base)
        .chain(queues.iter().copied())
        .map(|count| round(chunk_bytes(count, slot_bytes)))
        .fold(0, u64::saturating_add);
    let regions = if depths.is_empty() { 0 } else { depths.len().next_power_of_two() };
    let stride = region_stride(page);
    let region_bytes = u64::try_from(stride).unwrap_or(u64::MAX);
    let reserved = if stride > page && slots <= high_index(page) { page } else { stride };
    let count = u64::try_from(regions).unwrap_or(u64::MAX);
    let control = round(crate::control::control_bytes());
    let region_maps = count.saturating_mul(region_bytes);
    PortBytes {
        page,
        slot_bytes,
        slots,
        regions,
        slot_chunks,
        region_bytes,
        control,
        publisher_maps: slot_chunks.saturating_add(region_maps).saturating_add(control),
        reader_maps: slot_chunks.saturating_add(region_bytes),
        shm: slot_chunks
            .saturating_add(count.saturating_mul(u64::try_from(reserved).unwrap_or(u64::MAX))),
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use hypha_core::port::{PortError, TopicSpec};

    use super::{port_bytes, resolve_payload};
    use crate::test_log::{install, logged};

    /// The figures of §7 of the chunk design: 64-byte messages, one default subscriber, 4
    /// KiB pages. The base chunk is a page, the queue of 32 two pages, the region one page of
    /// /dev/shm and two mapped, the control segment two pages.
    #[test]
    fn a_port_of_one_default_subscriber_takes_what_the_design_states() {
        let idle = port_bytes(&[], 2, 64, 4096);
        assert_eq!((idle.slot_chunks, idle.shm, idle.regions), (4096, 4096, 0));
        assert_eq!(idle.publisher_maps, 4096 + 8192, "the base chunk and the control segment");
        let one = port_bytes(&[32], 2, 64, 4096);
        assert_eq!(one.slot_bytes, 120);
        assert_eq!(one.slots, 3 + 34);
        assert_eq!(one.slot_chunks, 4096 + 8192);
        assert_eq!(one.shm, 4096 + 8192 + 4096, "a region reserves its first page");
        assert_eq!(one.publisher_maps, 4096 + 8192 + 8192 + 8192);
        assert_eq!(one.reader_maps, 4096 + 8192 + 8192);
        let three = port_bytes(&[2, 2, 2], 2, 64, 4096);
        assert_eq!(three.regions, 4, "slots 0 to 2 map ranks 0 to 2: four regions");
        let large = port_bytes(&[256; 64], 2, 64, 4096);
        assert_eq!(large.slots, 16_515);
        assert_eq!(large.shm, large.slot_chunks + 64 * 8192, "past index 16128: whole regions");
        let pages = port_bytes(&[256; 64], 2, 64, 65_536);
        assert_eq!(pages.region_bytes, 65_536);
        assert_eq!(pages.shm, pages.slot_chunks + 64 * 65_536);
    }

    /// A chain of `levels` types, `p/T0` first, the last holding an `int32`.
    fn chain(levels: usize) -> String {
        let mut text = String::new();
        for level in 0..levels {
            if level != 0 {
                let _ = writeln!(text, "{}\nMSG: p/T{level}", "=".repeat(80));
            }
            if level.saturating_add(1) < levels {
                let _ = writeln!(text, "p/T{} child", level.saturating_add(1));
            } else {
                text.push_str("int32 value\n");
            }
        }
        text
    }

    /// A definition that does not describe its type, hash to its MD5, or fit the limits of
    /// a size is refused as an invalid topic, with a line that says which.
    #[test]
    fn a_definition_that_cannot_size_its_type_is_refused_with_the_reason() {
        install();
        let huge = "uint8[18446744073709551615] a\nuint8[18446744073709551615] b";
        let huge_md5 = hypha_msgdef::md5::md5_from_definition("p/Huge", huge).expect("md5");
        let fixed_md5 =
            hypha_msgdef::md5::md5_from_definition("p/Fixed", "int32 value").expect("md5");
        let zero = "0123456789abcdef0123456789abcdef";
        let rows = [
            (
                "unreadable",
                "p/A",
                zero,
                "q/Missing m".to_owned(),
                "p/A does not fully describe it".to_owned(),
            ),
            (
                "mismatch",
                "p/Fixed",
                zero,
                "int32 value".to_owned(),
                format!("p/Fixed hashes to {fixed_md5}, not to its MD5 {zero}"),
            ),
            ("nested", "p/T0", zero, chain(65), "p/T0 nests deeper than 64 levels".to_owned()),
            (
                "huge",
                "p/Huge",
                huge_md5.as_str(),
                huge.to_owned(),
                "p/Huge expands to more than 65536 nested messages".to_owned(),
            ),
        ];
        for (label, data_type, md5, definition, said) in rows {
            let name = format!("/qos_refused_{label}");
            let spec = TopicSpec::new(&name)
                .with_type(data_type)
                .with_md5(md5)
                .with_definition(&definition);
            assert_eq!(resolve_payload(&spec), Err(PortError::InvalidTopic), "{label}");
            let line = format!("topic '{name}': the definition of {said}");
            assert!(logged(log::Level::Error, &line), "{label}: no line holds '{line}'");
        }
    }
}
