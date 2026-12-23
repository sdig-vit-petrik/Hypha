//! Publisher identifiers differ between the publishers of a process and between processes.

use hypha_wire::integrity::{next_publisher_id, publisher_id_from};

/// The seed mixes the clock and the process id of the first call: without either, two processes
/// would hand out the same identifiers, and a subscriber would take two publishers for one.
#[test]
fn the_identifiers_of_a_process_count_on_from_a_seed_of_its_clock_and_its_id() {
    // Rotated, the clock has the bits 0 and 41, the process id 41 and 42.
    let seed = (1 << 42) | 1;
    assert_eq!(next_publisher_id((1 << 47) | (1 << 24), 3), publisher_id_from(seed, 0));
    assert_eq!(next_publisher_id(7, 7), publisher_id_from(seed, 1));
}

#[test]
fn the_ordinals_on_both_sides_of_the_wrap_give_distinct_identifiers() {
    let seed = 0x1234_5678_9ABC_DEF1_u64;
    let ordinals = [u64::MAX - 1, u64::MAX, 0, 1];
    for (index, left) in ordinals.iter().enumerate() {
        for right in ordinals.iter().skip(index.saturating_add(1)) {
            assert_ne!(publisher_id_from(seed, *left), publisher_id_from(seed, *right));
        }
    }
}
