//! Tests of the frame ring of `record --ring` (#823).

use super::*;

const MS: u64 = 1_000_000;

fn push(ring: &mut FrameRing, stamp_ms: u64, size: usize) -> Option<RingWindow> {
    let sample = SampleIdentity {
        topic: "/t",
        transport_sent_nanos: stamp_ms * MS,
        framework_sent_nanos: stamp_ms * MS,
        schema_hash: 1,
    };
    ring.push(&sample, &vec![0; size])
}

fn stamps_ms(window: &RingWindow) -> Vec<u64> {
    window.frames.iter().map(|frame| frame.stamp() / MS).collect()
}

fn ring(before_ms: u64, after_ms: u64, byte_limit: usize) -> FrameRing {
    let span = Duration::from_millis;
    FrameRing::new(span(before_ms), span(after_ms), byte_limit)
}

#[test]
fn a_window_holds_exactly_the_frames_stamped_in_it() {
    let mut ring = ring(300, 200, usize::MAX);
    for stamp in (0..=1000).step_by(100) {
        assert!(push(&mut ring, stamp, 1).is_none(), "no trigger, no window");
    }
    assert!(ring.trigger(), "the trigger takes the newest stamp, 1000 ms");
    assert!(push(&mut ring, 1100, 1).is_none());
    assert!(push(&mut ring, 1200, 1).is_none(), "1200 is the window's last stamp");
    let window = push(&mut ring, 1300, 1).expect("a frame past the window closes it");
    assert_eq!(window.trigger, 1000 * MS);
    assert_eq!(stamps_ms(&window), [700, 800, 900, 1000, 1100, 1200]);
    assert_eq!((window.merged, window.cut), (0, 0));
    assert!(ring.close().is_none(), "the window was taken");
}

#[test]
fn a_trigger_during_an_open_window_is_counted() {
    let mut ring = ring(100, 100, usize::MAX);
    assert!(!ring.trigger(), "no frame yet: no time to trigger at");
    push(&mut ring, 100, 1);
    assert!(ring.trigger());
    push(&mut ring, 150, 1);
    assert!(ring.trigger(), "merged into the open window");
    let window = push(&mut ring, 300, 1).expect("closed");
    assert_eq!((window.trigger, window.merged), (100 * MS, 1));
    assert_eq!(stamps_ms(&window), [100, 150]);
}

#[test]
fn memory_stays_within_the_bound_and_a_cut_is_counted() {
    let mut ring = ring(10_000, 1000, 1000);
    for stamp in 0..50 {
        push(&mut ring, stamp, 100);
        assert!(ring.bytes() <= 1000, "{} bytes held", ring.bytes());
    }
    assert!(ring.trigger());
    for stamp in 50..55 {
        push(&mut ring, stamp, 100);
    }
    let window = ring.close().expect("closed at the end");
    assert_eq!(window.frames.len(), 10, "ten frames of 100 bytes fit");
    assert_eq!(window.cut, 5, "each later frame pushed one frame of the window out");
    assert_eq!(stamps_ms(&window), (45..55).collect::<Vec<_>>());
}

#[test]
fn an_unstamped_frame_is_counted_not_kept() {
    let mut ring = ring(100, 100, usize::MAX);
    let sample = SampleIdentity {
        topic: "/t",
        transport_sent_nanos: 5,
        framework_sent_nanos: 0,
        schema_hash: 1,
    };
    assert!(ring.push(&sample, &[1]).is_none());
    assert_eq!((ring.unstamped(), ring.bytes()), (1, 0));
}
