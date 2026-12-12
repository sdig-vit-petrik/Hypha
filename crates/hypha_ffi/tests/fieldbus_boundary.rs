#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! The fieldbus gateway's C ABI: null and invalid arguments, index limits, and the status
//! of each refused translation. The translation itself is tested in `hypha_fieldbus`.

mod common;

use std::ptr::{null, null_mut};

use hypha_ffi::*;

fn example_path() -> String {
    format!("{}/../../examples/gateway/udp.toml", env!("CARGO_MANIFEST_DIR"))
}

fn load(path: &str) -> (HyphaStatus, *mut HyphaFieldbusManifest) {
    let mut manifest = null_mut();
    // SAFETY: `path` is `path.len()` readable bytes and `manifest` is writable.
    let status = unsafe {
        hypha_fieldbus_manifest_load(path.as_ptr().cast(), path.len(), &raw mut manifest)
    };
    (status, manifest)
}

/// The text of an info field: `len` bytes at `text`, valid while its handle lives.
fn text<'a>(text: *const std::os::raw::c_char, len: usize) -> &'a str {
    // SAFETY: the library filled `text` and `len` from a live handle.
    let bytes = unsafe { std::slice::from_raw_parts(text.cast::<u8>(), len) };
    std::str::from_utf8(bytes).expect("UTF-8")
}

#[test]
fn a_manifest_loads_and_reports_its_routes_within_their_indices() {
    let (status, manifest) = load(&example_path());
    assert_eq!(status, HyphaStatus::Ok);
    let mut info =
        HyphaFieldbusManifestInfo { rate_hz: 0, silence_ms: 0, stagnation_ms: 0, route_count: 0 };
    // SAFETY: `manifest` is live and `info` writable.
    assert_eq!(unsafe { hypha_fieldbus_manifest_info(manifest, &raw mut info) }, HyphaStatus::Ok);
    assert_eq!((info.rate_hz, info.silence_ms, info.route_count), (100, 50, 2));
    let mut route = std::mem::MaybeUninit::<HyphaFieldbusRouteInfo>::uninit();
    // SAFETY: `manifest` is live and `route` writable.
    assert_eq!(
        unsafe { hypha_fieldbus_route_info(manifest, 0, route.as_mut_ptr()) },
        HyphaStatus::Ok
    );
    // SAFETY: the call returned Ok, so it wrote the whole struct.
    let route = unsafe { route.assume_init() };
    assert_eq!(text(route.name, route.name_len), "door_status");
    assert_eq!(text(route.endpoint_kind, route.endpoint_kind_len), "udp");
    assert_eq!(
        (route.direction, route.endianness, route.endpoint_param_count, route.field_count),
        (HyphaFieldbusDirection::In, HyphaFieldbusEndianness::Big, 2, 4)
    );
    let mut param = std::mem::MaybeUninit::<HyphaFieldbusEndpointParamInfo>::uninit();
    // SAFETY: `manifest` is live and `param` writable.
    assert_eq!(
        unsafe { hypha_fieldbus_endpoint_param_info(manifest, 0, 0, param.as_mut_ptr()) },
        HyphaStatus::Ok
    );
    // SAFETY: the call returned Ok, so it wrote the whole struct.
    let param = unsafe { param.assume_init() };
    assert_eq!(text(param.key, param.key_len), "ip");
    assert_eq!(param.kind, HyphaFieldbusParamKind::String);
    assert_eq!(text(param.string_value, param.string_value_len), "127.0.0.1");
    let mut field = std::mem::MaybeUninit::<HyphaFieldbusFieldInfo>::uninit();
    // SAFETY: `manifest` is live and `field` writable.
    assert_eq!(
        unsafe { hypha_fieldbus_field_info(manifest, 0, 1, field.as_mut_ptr()) },
        HyphaStatus::Ok
    );
    // SAFETY: the call returned Ok, so it wrote the whole struct.
    let field = unsafe { field.assume_init() };
    assert_eq!(text(field.msg, field.msg_len), "open");
    assert_eq!(
        (field.offset, field.size, field.scalar, field.bit, field.bits, field.address_len),
        (2, 1, HyphaFieldbusScalar::U8, 0, 1, 0)
    );
    let mut unwritten = std::mem::MaybeUninit::<HyphaFieldbusFieldInfo>::uninit();
    let mut unwritten_param = std::mem::MaybeUninit::<HyphaFieldbusEndpointParamInfo>::uninit();
    // SAFETY: `manifest` is live; out-of-range indices write nothing.
    unsafe {
        assert_eq!(
            hypha_fieldbus_route_info(manifest, 2, null_mut()),
            HyphaStatus::InvalidArgument
        );
        assert_eq!(
            hypha_fieldbus_endpoint_param_info(manifest, 0, 2, unwritten_param.as_mut_ptr()),
            HyphaStatus::InvalidArgument
        );
        assert_eq!(
            hypha_fieldbus_field_info(manifest, 0, 4, unwritten.as_mut_ptr()),
            HyphaStatus::InvalidArgument
        );
        assert_eq!(
            hypha_fieldbus_field_info(manifest, 9, 0, unwritten.as_mut_ptr()),
            HyphaStatus::InvalidArgument
        );
        assert_eq!(
            hypha_fieldbus_manifest_info(manifest, null_mut()),
            HyphaStatus::InvalidArgument
        );
        hypha_fieldbus_manifest_destroy(manifest);
        hypha_fieldbus_manifest_destroy(null_mut());
    }
}

#[test]
fn a_missing_or_invalid_manifest_is_refused_with_a_reason() {
    let (status, manifest) = load("/nonexistent/gateway.toml");
    assert_eq!((status, manifest), (HyphaStatus::NotAvailable, null_mut()));
    assert!(common::last_error().contains("/nonexistent/gateway.toml"));
    let invalid =
        std::env::temp_dir().join(format!("hypha_fieldbus_boundary_{}.toml", std::process::id()));
    std::fs::write(&invalid, "[cycle]\nrate_hz = 0\n").expect("write a temporary manifest");
    let (status, _) = load(invalid.to_str().expect("UTF-8"));
    std::fs::remove_file(&invalid).expect("remove the temporary manifest");
    assert_eq!(status, HyphaStatus::InvalidArgument);
    assert!(common::last_error().contains("rate_hz"), "{}", common::last_error());
    // SAFETY: null arguments are refused before any read.
    unsafe {
        let mut out = null_mut();
        assert_eq!(
            hypha_fieldbus_manifest_load(null(), 3, &raw mut out),
            HyphaStatus::InvalidArgument
        );
        assert_eq!(
            hypha_fieldbus_manifest_load(c"x".as_ptr(), 1, null_mut()),
            HyphaStatus::InvalidArgument
        );
    }
}

fn advertise_door_status(node: *mut HyphaNode) -> *mut HyphaPublisher {
    let topic = "/train/door_status";
    let data_type = "train_msgs/DoorStatus";
    let md5 = "736fe693fd956cddc7574700c38f478f";
    let definition = concat!(
        "std_msgs/Header header\n",
        "uint16 door_id\n",
        "bool open\n",
        "float32 speed_kmh\n",
        "uint32 life_sign\n",
        "================================================================================\n",
        "MSG: std_msgs/Header\n",
        "uint32 seq\n",
        "time stamp\n",
        "string frame_id\n",
    );
    let options = HyphaPublisherOptions { latch: 0, loaned_samples: 0, qos: common::test_qos() };
    let mut peer = null_mut();
    let opened = unsafe {
        hypha_publish_with_qos(
            node,
            topic.as_ptr().cast(),
            topic.len(),
            data_type.as_ptr().cast(),
            data_type.len(),
            md5.as_ptr().cast(),
            md5.len(),
            definition.as_ptr().cast(),
            definition.len(),
            &raw const options,
            &raw mut peer,
        )
    };
    assert_eq!(opened, HyphaStatus::Ok, "{}", common::last_error());
    peer
}

/// An `out` that overlaps `input` is refused before any read or write; one that only touches
/// it is not. `dataset` is a valid dataset of the plan.
///
/// # Safety
/// `plan` is a live plan of the door status route.
unsafe fn refuses_overlapping_buffers(plan: *mut HyphaFieldbusPlan, dataset: &[u8; 12]) {
    // SAFETY: every pointer is into `buffer`, which is live and sized as passed.
    unsafe {
        let mut buffer = [0_u8; 39];
        buffer[..12].copy_from_slice(dataset);
        let base = buffer.as_mut_ptr();
        let mut written = 0_usize;
        for (offset, status) in
            [(0, HyphaStatus::InvalidArgument), (11, HyphaStatus::InvalidArgument)]
        {
            let rx =
                hypha_fieldbus_execute_rx(plan, base, 12, base.add(offset), 27, &raw mut written);
            assert_eq!((rx, written), (status, 0), "rx out at {offset}");
        }
        let rx = hypha_fieldbus_execute_rx(plan, base, 12, base.add(12), 27, &raw mut written);
        assert_eq!((rx, written), (HyphaStatus::Ok, 27), "an out that touches the input");
        // The message the receive wrote is at 12..39.
        for offset in [1, 27] {
            let tx = hypha_fieldbus_execute_tx(
                plan,
                base.add(12),
                27,
                base.add(offset),
                12,
                &raw mut written,
            );
            assert_eq!((tx, written), (HyphaStatus::InvalidArgument, 27), "tx out at {offset}");
        }
        let tx = hypha_fieldbus_execute_tx(plan, base.add(12), 27, base, 12, &raw mut written);
        assert_eq!((tx, written), (HyphaStatus::Ok, 12), "an out that touches the input");
        // A null or an oversized `out` is refused whatever its capacity.
        assert_eq!(
            hypha_fieldbus_execute_rx(plan, base, 12, null_mut(), 27, &raw mut written),
            HyphaStatus::InvalidArgument
        );
        assert_eq!(
            hypha_fieldbus_execute_rx(plan, base, 12, base.add(12), usize::MAX, &raw mut written),
            HyphaStatus::InvalidArgument
        );
    }
}

/// A null output of `hypha_fieldbus_plan_health` is refused and nothing is written.
fn assert_health_refuses_a_null_output(plan: *const HyphaFieldbusPlan) {
    let (mut verdict, mut stagnant, mut late) = (HYPHA_CYCLE_VERDICT_USABLE, 1_u8, 1_u8);
    // SAFETY: `plan` is live and each output is writable or null.
    let refused = unsafe {
        [
            hypha_fieldbus_plan_health(plan, null_mut(), &raw mut stagnant, &raw mut late),
            hypha_fieldbus_plan_health(plan, &raw mut verdict, null_mut(), &raw mut late),
            hypha_fieldbus_plan_health(plan, &raw mut verdict, &raw mut stagnant, null_mut()),
        ]
    };
    assert_eq!(refused, [HyphaStatus::InvalidArgument; 3]);
    assert_eq!((verdict, stagnant, late), (HYPHA_CYCLE_VERDICT_USABLE, 1, 1), "nothing written");
}

#[test]
fn each_refused_translation_has_its_status() {
    let node = common::create_unique_node("fieldbus_boundary");
    let (_, manifest) = load(&example_path());
    let mut plan = null_mut();
    // Before any live peer opens `/train/door_status`, compiling returns NotAvailable.
    let pending = unsafe { hypha_fieldbus_plan_compile(node, manifest, 0, &raw mut plan) };
    assert_eq!(pending, HyphaStatus::NotAvailable, "{}", common::last_error());
    let peer = advertise_door_status(node);
    let compiled = unsafe { hypha_fieldbus_plan_compile(node, manifest, 0, &raw mut plan) };
    assert_eq!(compiled, HyphaStatus::Ok, "{}", common::last_error());
    let mut info = std::mem::MaybeUninit::<HyphaFieldbusPlanInfo>::uninit();
    // SAFETY: `plan` is live and `info` writable.
    assert_eq!(unsafe { hypha_fieldbus_plan_info(plan, info.as_mut_ptr()) }, HyphaStatus::Ok);
    // SAFETY: the call returned Ok, so it wrote the whole struct.
    let info = unsafe { info.assume_init() };
    assert_eq!(text(info.data_type, info.data_type_len), "train_msgs/DoorStatus");
    assert_eq!((info.message_len, info.dataset_size), (27, 12));
    let mut message = [0_u8; 27];
    let mut written = 0_usize;
    let mut verdict = HYPHA_CYCLE_VERDICT_USABLE;
    let (mut stagnant, mut late) = (1_u8, 1_u8);
    let mut dataset = [0_u8; 12];
    // SAFETY: every pointer is live and sized as passed.
    unsafe {
        let health =
            hypha_fieldbus_plan_health(plan, &raw mut verdict, &raw mut stagnant, &raw mut late);
        assert_eq!(health, HyphaStatus::Ok);
        assert_eq!(
            (verdict, stagnant, late),
            (HYPHA_CYCLE_VERDICT_NEVER_ARRIVED, 0, 0),
            "an input that never arrived is not late"
        );
        assert_health_refuses_a_null_output(plan);
        let tx = hypha_fieldbus_execute_tx(
            plan,
            message.as_ptr(),
            27,
            dataset.as_mut_ptr(),
            12,
            &raw mut written,
        );
        assert_eq!((tx, written), (HyphaStatus::Ok, 12), "an empty message is a valid one");
        let mut corrupt = dataset;
        corrupt[11] ^= 1;
        let rx = |input: &[u8], out: &mut [u8], written: &mut usize| {
            hypha_fieldbus_execute_rx(
                plan,
                input.as_ptr(),
                input.len(),
                out.as_mut_ptr(),
                out.len(),
                written,
            )
        };
        assert_eq!(rx(&dataset[..11], &mut message, &mut written), HyphaStatus::InvalidFrame);
        assert_eq!(rx(&corrupt, &mut message, &mut written), HyphaStatus::CorruptPayload);
        assert_eq!(rx(&dataset, &mut message[..26], &mut written), HyphaStatus::TooLarge);
        let tx = hypha_fieldbus_execute_tx(
            plan,
            message.as_ptr(),
            3,
            corrupt.as_mut_ptr(),
            12,
            &raw mut written,
        );
        assert_eq!(tx, HyphaStatus::InvalidFrame);
        assert_eq!(
            hypha_fieldbus_execute_rx(plan, null(), 12, message.as_mut_ptr(), 27, &raw mut written),
            HyphaStatus::InvalidArgument
        );
        assert_eq!(
            hypha_fieldbus_execute_tx(
                null_mut(),
                message.as_ptr(),
                27,
                corrupt.as_mut_ptr(),
                12,
                &raw mut written
            ),
            HyphaStatus::InvalidArgument
        );
        refuses_overlapping_buffers(plan, &dataset);
        assert_eq!(
            hypha_fieldbus_plan_compile(node, manifest, 5, &raw mut plan),
            HyphaStatus::InvalidArgument
        );
        assert_eq!(
            hypha_fieldbus_plan_compile(null(), manifest, 0, &raw mut plan),
            HyphaStatus::InvalidArgument
        );
        hypha_fieldbus_plan_destroy(plan);
        hypha_fieldbus_plan_destroy(null_mut());
        hypha_publisher_destroy(peer);
        hypha_fieldbus_manifest_destroy(manifest);
        hypha_node_destroy(node);
    }
}

#[test]
fn each_fieldbus_value_maps_to_its_c_code_and_each_parameter_kind_fills_its_field() {
    use hypha_node::fieldbus::{Direction, Endianness, EndpointParam, ScalarType};
    assert_eq!(HyphaFieldbusDirection::from(Direction::Out) as u32, 1);
    assert_eq!(HyphaFieldbusEndianness::from(Endianness::Little) as u32, 1);
    let scalars = [
        ScalarType::Bool,
        ScalarType::U8,
        ScalarType::U16,
        ScalarType::U32,
        ScalarType::U64,
        ScalarType::I8,
        ScalarType::I16,
        ScalarType::I32,
        ScalarType::I64,
        ScalarType::F32,
        ScalarType::F64,
    ];
    for (code, scalar) in scalars.into_iter().enumerate() {
        assert_eq!(HyphaFieldbusScalar::from(scalar) as usize, code, "{scalar:?}");
    }
    let param = |value| HyphaFieldbusEndpointParamInfo::from(&("key".to_owned(), value));
    let integer = param(EndpointParam::Integer(-5));
    assert_eq!((integer.kind, integer.int_value), (HyphaFieldbusParamKind::Integer, -5));
    let float = param(EndpointParam::Float(2.5));
    assert_eq!(
        (float.kind, float.float_value.to_bits()),
        (HyphaFieldbusParamKind::Float, 2.5_f64.to_bits())
    );
    let flag = param(EndpointParam::Bool(true));
    assert_eq!((flag.kind, flag.bool_value), (HyphaFieldbusParamKind::Bool, 1));
    let string = param(EndpointParam::String("v".to_owned()));
    assert_eq!((string.kind, string.string_value_len), (HyphaFieldbusParamKind::String, 1));
}
