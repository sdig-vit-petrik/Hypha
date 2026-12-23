//! The keys of an input port table: allowed set, declared limits and ranges.
#![cfg(test)]

use std::sync::atomic::{AtomicUsize, Ordering};

use hypha_core::parameters::Parameters;
use hypha_cycle::SupervisionLimits;
use hypha_cycle::port_limits::{Declared, MISSING_SILENCE, Port, PortError, supervise};

const SUPERVISED: Declared = Declared { unsupervised: false, stagnation: false };
const BOTH: Declared = Declared { unsupervised: false, stagnation: true };
const STAGNATION: Declared = Declared { unsupervised: true, stagnation: true };
const UNSUPERVISED: Declared = Declared { unsupervised: true, stagnation: false };

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Load `source` through the production file loader.
fn parameters(source: &str) -> Parameters {
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("hypha_cycle_port_limits_{}_{number}.toml", std::process::id());
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, source).expect("write fixture file");
    let loaded = Parameters::from_toml_file(&path);
    let _ = std::fs::remove_file(&path);
    loaded.expect("valid parameter text")
}

/// The silence and stagnation limits in milliseconds, or the text of the refusal.
type Limits = Result<(u64, u64), String>;

fn limits(outcome: Result<SupervisionLimits, PortError>) -> Limits {
    let millis = |nanos: u64| {
        assert_eq!(nanos % 1_000_000, 0, "a limit is whole milliseconds");
        nanos / 1_000_000
    };
    outcome
        .map(|found| (millis(found.silence_nanos), millis(found.stagnation_nanos)))
        .map_err(|error| error.message().to_owned())
}

/// What `supervise` gives for the enabled port `in` whose table holds `keys`.
fn supervised(declared: Declared, keys: &str, takes_topic: bool, read_limits: bool) -> Limits {
    let parameters = parameters(&format!("[ports.inputs.in]\n{keys}\n"));
    let port = Port { parameters: &parameters, entry: "ports.inputs.in" };
    limits(supervise(port, declared, takes_topic, read_limits))
}

#[test]
fn an_input_reads_the_limits_it_declares_in_whole_milliseconds() {
    let silence_range = "key 'silence_ms' is outside its range";
    let stagnation_range = "key 'stagnation_ms' is outside its range";
    let cases = [
        (SUPERVISED, "silence_ms = 250", Ok((250, 0))),
        (SUPERVISED, "silence_ms = 1", Ok((1, 0))),
        (SUPERVISED, "silence_ms = 3600000", Ok((3_600_000, 0))),
        (SUPERVISED, "silence_ms = 3600001", Err(silence_range)),
        (SUPERVISED, "silence_ms = -1", Err(silence_range)),
        // The first value past an `i64` of nanoseconds, and one that wraps to a small `u64`.
        (SUPERVISED, "silence_ms = 9223372036855", Err(silence_range)),
        (SUPERVISED, "silence_ms = 18446744073711", Err(silence_range)),
        (SUPERVISED, "silence_ms = \"250\"", Err("key 'silence_ms' has another type")),
        (SUPERVISED, "", Err(MISSING_SILENCE)),
        // An input has no time limit only when it says so, by a zero or by the tag (#238).
        (SUPERVISED, "silence_ms = 0", Ok((0, 0))),
        (UNSUPERVISED, "", Ok((0, 0))),
        (UNSUPERVISED, "silence_ms = 250", Err("key 'silence_ms' on a port tagged unsupervised")),
        (BOTH, "silence_ms = 250\nstagnation_ms = 500", Ok((250, 500))),
        (BOTH, "silence_ms = 0\nstagnation_ms = 50", Ok((0, 50))),
        (BOTH, "stagnation_ms = 500", Err(MISSING_SILENCE)),
        (BOTH, "silence_ms = 250", Err("missing key 'stagnation_ms'")),
        (STAGNATION, "stagnation_ms = 1", Ok((0, 1))),
        (STAGNATION, "stagnation_ms = 3600000", Ok((0, 3_600_000))),
        (STAGNATION, "stagnation_ms = 3600001", Err(stagnation_range)),
        (STAGNATION, "stagnation_ms = 0", Err(stagnation_range)),
        (STAGNATION, "stagnation_ms = 0.5", Err("key 'stagnation_ms' has another type")),
    ];
    for (declared, keys, expected) in cases {
        let found = supervised(declared, &format!("topic = \"/t\"\n{keys}"), true, true);
        assert_eq!(found, expected.map_err(str::to_owned), "{declared:?} {keys}");
    }
}

#[test]
fn a_key_that_the_port_does_not_know_is_refused() {
    let cases = [
        (UNSUPERVISED, "colour = \"red\"", "unknown key 'colour'"),
        (UNSUPERVISED, "zeta = 1\nalpha = 2", "unknown key 'alpha'"),
        (UNSUPERVISED, "extra.deep = 3", "unknown key 'extra.deep'"),
        (SUPERVISED, "silence_mss = 250", "unknown key 'silence_mss'"),
        (SUPERVISED, "silence_ms = 250\nstagnation_ms = 5", "unknown key 'stagnation_ms'"),
    ];
    for (declared, keys, said) in cases {
        for enabled in [true, false] {
            assert_eq!(supervised(declared, keys, true, enabled), Err(said.to_owned()), "{keys}");
        }
    }
}

#[test]
fn a_disabled_port_reads_no_limit_and_a_port_needs_no_table() {
    for keys in ["", "topic = \"/t\"", "topic = \"/t\"\nsilence_ms = 250"] {
        assert_eq!(supervised(BOTH, keys, true, false), Ok((0, 0)), "{keys}");
    }
    let port = Port { parameters: &Parameters::new(), entry: "ports.inputs.absent" };
    assert_eq!(limits(supervise(port, UNSUPERVISED, true, true)), Ok((0, 0)));
}

#[test]
fn a_port_that_reads_a_source_refuses_a_topic_and_reads_its_limit() {
    let refused = Err("a port that reads a Source takes no topic".to_owned());
    assert_eq!(supervised(UNSUPERVISED, "topic = \"/t\"", false, true), refused);
    assert_eq!(supervised(SUPERVISED, "silence_ms = 250", false, true), Ok((250, 0)));
}

/// An application may put keys of its own in a port table: one that it has read is known.
#[test]
fn a_key_is_known_once_the_application_has_read_it_in_this_table() {
    const TABLES: &str = "\
[ports.inputs.in]
silence_ms = 250
stagnation_ms = 500
priority = 100
[ports.inputs.in_two]
priority = 10
";
    let priority = "ports.inputs.in.priority";
    let cases = [
        (BOTH, &[priority][..], Ok((250, 500))),
        (BOTH, &[], Err("unknown key 'priority'")),
        (BOTH, &["ports.inputs.in_two.priority"], Err("unknown key 'priority'")),
        // A key of the framework stays its own, whoever read it.
        (
            SUPERVISED,
            &[priority, "ports.inputs.in.stagnation_ms"],
            Err("unknown key 'stagnation_ms'"),
        ),
    ];
    for (declared, read, expected) in cases {
        for enabled in [true, false] {
            let parameters = parameters(TABLES);
            for key in read {
                assert!(parameters.value(key).is_some(), "the fixture sets {key}");
            }
            let port = Port { parameters: &parameters, entry: "ports.inputs.in" };
            let found = limits(supervise(port, declared, true, enabled));
            let expected = expected.map(|limits| if enabled { limits } else { (0, 0) });
            assert_eq!(found, expected.map_err(str::to_owned), "{read:?} {enabled}");
            // The check reads the keys it knows and leaves the one it refuses unread.
            let refused = !read.contains(&priority);
            assert_eq!(parameters.unread_keys().contains(&priority.to_owned()), refused);
        }
    }
}
