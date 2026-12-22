//! An untrusted element count is checked before it reserves memory.

use hypha_wire::codec::CodecError::{LengthOutOfRange, Truncated};
use hypha_wire::codec::{MAX_UNBOUNDED_ARRAY_ELEMENTS, Reader};

#[test]
fn a_count_is_held_against_the_bytes_left_or_without_a_width_against_a_budget() {
    let budget = u32::try_from(MAX_UNBOUNDED_ARRAY_ELEMENTS).expect("the budget fits a count");
    let accepted = |count: u32| Ok(usize::try_from(count).expect("a u32 fits in a usize"));
    let refused = |claimed| Err(LengthOutOfRange { claimed });
    let cases = [
        // (count, bytes after it, width of an element or 0, read)
        (1_000_000, 0, 8, refused(1_000_000)),
        (2, 16, 8, accepted(2)),
        (3, 23, 8, refused(3)),
        (4, 4, 1, accepted(4)),
        (5, 4, 1, refused(5)),
        (0, 0, 8, accepted(0)),
        (0, 0, 0, accepted(0)),
        (budget, 0, 0, accepted(budget)),
        (budget + 1, 0, 0, refused(budget + 1)),
    ];
    for (count, after, width, read) in cases {
        let mut bytes = count.to_le_bytes().to_vec();
        bytes.resize(4 + after, 0);
        let mut reader = Reader::new(&bytes);
        assert_eq!(reader.read_array_len_bounded(width), read, "{count} of {width} in {after}");
        let left = if read.is_ok() { after } else { bytes.len() };
        assert_eq!(reader.remaining(), left, "a refused count is not consumed");
    }
}

#[test]
fn a_truncated_count_field_is_refused() {
    let read = Reader::new(&[1, 2, 3]).read_array_len_bounded(1);
    assert_eq!(read, Err(Truncated { needed: 4, available: 3 }));
}
