//! The fieldbus gateway's manifest reader and translation plans on arbitrary bytes.
//!
//! The first byte picks the surface; the rest is its input:
//! - 0: the rest is a manifest text. A manifest that loads has each of its routes
//!   compiled against each of the four schemas below, and a plan that compiles runs on
//!   the bytes of the input as well.
//! - 1, 2, 3, 4: the rest is a dataset for `execute_rx` and a ROS 1 message for
//!   `execute_tx`, on a fixed plan: a big-endian route with a bit field, a scale and a
//!   CRC, a little-endian one with a supervised field, a route over a message with a
//!   string and a variable array, and an auto-packed one with an inline `##@CRC`.
//!
//! Invariants: no panic; a translation that succeeds reports the size the plan names; a
//! dataset the plan sealed is never refused for its size or its CRC.
#![no_main]

use std::cell::RefCell;

use hypha_fieldbus::{Plan, RosSchema, TranslateError, parse_manifest};
use hypha_msgdef::parse::parse_message;
use hypha_msgdef::resolve::{SpecSet, message_identity};
use hypha_msgdef::spec::TypeName;
use libfuzzer_sys::fuzz_target;

/// The types of the plans: a fixed message, a second one, one with a string and a variable
/// array, and one with padding and its own CRC.
const SCHEMAS: [(&str, &str); 4] = [
    ("fuzz_msgs/Status", "uint16 door_id\nbool open\nfloat32 speed_kmh\nuint32 life_sign\n"),
    ("fuzz_msgs/Command", "uint16 door_id\nbool release\nuint32 life_sign\n"),
    ("fuzz_msgs/Tag", "string label\nuint16 id\nfloat64[] samples\nuint32 life_sign\n"),
    (
        "fuzz_msgs/Sealed",
        "uint16 id\n##@Padding uint32 reserve\n##@CRC fcs32\nuint32 crc\nuint8 last\n",
    ),
];

const MANIFEST: &str = r#"
[cycle]
rate_hz = 100

[supervision]
silence_ms = 50
stagnation_ms = 200

[[routes]]
name = "status"
direction = "in"
shm_topic = "/status"
msg_type = "fuzz_msgs/Status"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5000 }
endianness = "be"
dataset_size = 12
[[routes.fields]]
msg = "door_id"
offset = 0
type = "u16"
[[routes.fields]]
msg = "open"
offset = 2
bit = 0
bits = 1
type = "u8"
[[routes.fields]]
msg = "speed_kmh"
offset = 3
type = "u8"
scale = 0.5
[[routes.fields]]
msg = "life_sign"
offset = 4
type = "u32"
[routes.integrity]
kind = "fcs32"
crc_offset = 8
coverage = "before_crc"

[[routes]]
name = "command"
direction = "out"
shm_topic = "/command"
msg_type = "fuzz_msgs/Command"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5001 }
dataset_size = 8
alive_field = "life_sign"
[[routes.fields]]
msg = "door_id"
offset = 0
type = "u16"
[[routes.fields]]
msg = "release"
offset = 2
bit = 7
bits = 1
type = "u8"
[[routes.fields]]
msg = "life_sign"
offset = 4
type = "u32"

[[routes]]
name = "tag"
direction = "out"
shm_topic = "/tag"
msg_type = "fuzz_msgs/Tag"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5002 }
dataset_size = 6
[[routes.fields]]
msg = "id"
offset = 0
type = "u16"
[[routes.fields]]
msg = "life_sign"
offset = 2
type = "u32"

[[routes]]
name = "sealed"
direction = "in"
shm_topic = "/sealed"
msg_type = "fuzz_msgs/Sealed"
endpoint = { kind = "udp", ip = "127.0.0.1", port = 5003 }
endianness = "be"
"#;

fn schema(index: usize) -> Option<RosSchema> {
    let (data_type, definition) = *SCHEMAS.get(index)?;
    let (package, name) = data_type.split_once('/')?;
    let root = TypeName::new(package, name);
    let mut specs = SpecSet::new();
    specs.insert(parse_message(root.clone(), definition).ok()?);
    let md5 = message_identity(&specs, &root).ok()?;
    RosSchema::from_record(data_type, &md5, definition).ok()
}

/// The plans of the fixed manifest, built once per process.
fn plans() -> Vec<Plan> {
    let manifest = parse_manifest(MANIFEST).expect("the fixed manifest loads");
    manifest
        .routes
        .iter()
        .enumerate()
        .map(|(index, route)| {
            let schema = schema(index).expect("the fixed schema loads");
            Plan::compile(route, schema).expect("the fixed route compiles")
        })
        .collect()
}

thread_local! {
    static PLANS: RefCell<Vec<Plan>> = RefCell::new(plans());
}

/// Both translations on `bytes`, with the invariants of the module.
fn translate(plan: &mut Plan, bytes: &[u8]) {
    let mut message = vec![0_u8; plan.message_len().saturating_add(64)];
    if let Ok(written) = plan.execute_rx(bytes, &mut message) {
        assert_eq!(written, plan.message_len(), "execute_rx reports the message length");
    }
    let mut dataset = vec![0_u8; plan.dataset_size().saturating_add(64)];
    if let Ok(written) = plan.execute_tx(bytes, &mut dataset, 1_000_000) {
        assert_eq!(written, plan.dataset_size(), "execute_tx reports the dataset size");
        // What the plan wrote is a dataset it accepts: only a value the ROS field cannot
        // hold may refuse it.
        let sealed = dataset.get(..written).unwrap_or_default();
        let mut again = vec![0_u8; plan.message_len().saturating_add(64)];
        match plan.execute_rx(sealed, &mut again) {
            Ok(_) | Err(TranslateError::OutOfRange { .. }) => {}
            Err(other) => panic!("a sealed dataset is refused: {other:?}"),
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&selector, rest)) = data.split_first() else {
        return;
    };
    if selector == 0 {
        let Ok(text) = std::str::from_utf8(rest) else {
            return;
        };
        let Ok(manifest) = parse_manifest(text) else {
            return;
        };
        for route in &manifest.routes {
            for (index, (data_type, _)) in SCHEMAS.iter().enumerate() {
                let mut route = route.clone();
                route.msg_type = (*data_type).to_owned();
                let Some(schema) = schema(index) else {
                    continue;
                };
                if let Ok(mut plan) = Plan::compile(&route, schema) {
                    translate(&mut plan, rest);
                }
            }
        }
        return;
    }
    PLANS.with(|plans| {
        let mut plans = plans.borrow_mut();
        let index = usize::from(selector).wrapping_sub(1) % 4;
        if let Some(plan) = plans.get_mut(index) {
            translate(plan, rest);
        }
    });
});
