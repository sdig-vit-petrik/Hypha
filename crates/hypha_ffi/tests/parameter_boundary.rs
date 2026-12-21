#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! Reading parameters through the C ABI: what each read writes, a text value borrowed from
//! the configuration, a name that is not UTF-8, and the unread-keys buffer. What a read finds
//! is tested over the safe functions in `hypha_node/tests/runtime/parameters.rs`.

mod common;
use crate::common::{
    config_list_value, config_value, create_node_with_file, empty_config_value, stored_text, unique,
};

use std::ptr;

use hypha_ffi::*;

const PARAMETERS: &str = "port = 7\nratio = 0.5\nflag = true\ngreeting = 'hello world'\n\
                          names = [\"imu\", \"gps\"]\n[[sensors]]\ntopic = \"/imu\"\n";

fn create_node(label: &str) -> *mut HyphaNode {
    let path = std::env::temp_dir().join(unique("parameters.toml"));
    std::fs::write(&path, PARAMETERS).expect("write parameter fixture");
    let node = create_node_with_file(&unique(label), Some(&path));
    std::fs::remove_file(&path).expect("remove parameter fixture");
    node
}

/// A read of the test configuration.
type Read = Box<dyn Fn(*const HyphaConfig) -> (HyphaStatus, HyphaConfigValue)>;

fn length(config: *const HyphaConfig, list: &[u8]) -> (HyphaStatus, usize) {
    let mut out = 77_usize;
    let result =
        unsafe { hypha_config_list_len(config, list.as_ptr().cast(), list.len(), &raw mut out) };
    (result, out)
}

#[test]
fn each_read_writes_its_value_with_its_kind() {
    let node = create_node("kinds");
    let config = unsafe { hypha_node_config(node) };
    let (result, port) = config_value(config, "port");
    assert_eq!((result, port.kind, port.int_value), (HyphaStatus::Ok, HYPHA_CONFIG_VALUE_INT, 7));
    let (result, ratio) = config_value(config, "ratio");
    let read = (result, ratio.kind, ratio.float_value);
    assert_eq!(read, (HyphaStatus::Ok, HYPHA_CONFIG_VALUE_FLOAT, 0.5));
    let (result, flag) = config_value(config, "flag");
    assert_eq!((result, flag.kind, flag.bool_value), (HyphaStatus::Ok, HYPHA_CONFIG_VALUE_BOOL, 1));
    assert_eq!(length(config, b"names"), (HyphaStatus::Ok, 2));
    let (result, topic) = config_list_value(config, "sensors", 0, "topic");
    assert_eq!((result, topic.kind), (HyphaStatus::Ok, HYPHA_CONFIG_VALUE_TEXT));
    assert_eq!(stored_text(&topic), b"/imu");
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn a_read_that_finds_no_value_writes_nothing() {
    let node = create_node("nothing");
    let config = unsafe { hypha_node_config(node) };
    let cases: [(Read, HyphaStatus, &str, &str); 4] = [
        (
            Box::new(|config| config_value(config, "never_set")),
            HyphaStatus::NotAvailable,
            "is not set",
            "an absent scalar",
        ),
        (
            Box::new(|config| config_value(config, "names")),
            HyphaStatus::InvalidArgument,
            "not a value",
            "a list read as a scalar",
        ),
        (
            Box::new(|config| config_list_value(config, "names", 2, "")),
            HyphaStatus::NotAvailable,
            "is not set",
            "an absent index",
        ),
        (
            Box::new(|config| config_list_value(config, "sensors", 0, "")),
            HyphaStatus::InvalidArgument,
            "not a value",
            "a table",
        ),
    ];
    for (read, expected, reason, case) in cases {
        let (result, value) = read(config);
        assert_eq!((result, value.kind), (expected, empty_config_value().kind), "{case}");
        assert!(common::last_error().contains(reason), "{case}: {}", common::last_error());
    }
    assert_eq!(length(config, b"port"), (HyphaStatus::InvalidArgument, 77), "a scalar");
    assert_eq!(length(config, b"never_set"), (HyphaStatus::NotAvailable, 77), "an absent list");
    let not_utf8 = length(config, &[0xff]);
    assert_eq!(not_utf8, (HyphaStatus::InvalidArgument, 77), "a name that is not UTF-8");
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn a_text_value_borrows_its_bytes_from_the_configuration() {
    let node = create_node("text");
    let config = unsafe { hypha_node_config(node) };
    let (result, greeting) = config_value(config, "greeting");
    let read = (result, greeting.kind, greeting.text_len);
    assert_eq!(read, (HyphaStatus::Ok, HYPHA_CONFIG_VALUE_TEXT, 11));
    assert_eq!(stored_text(&greeting), b"hello world");
    let (result, name) = config_list_value(config, "names", 0, "");
    assert_eq!((result, name.text_len), (HyphaStatus::Ok, 3));
    assert_eq!(stored_text(&name), b"imu");
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn standalone_config_reads_parameters_and_reports_unread_keys() {
    let path = std::env::temp_dir().join(unique("standalone_config.toml"));
    std::fs::write(&path, "rate = 25\n[ctrl]\nkp = 1.5\nunused = 2.0\n").expect("write fixture");
    let path_str = path.to_string_lossy();
    let mut config: *mut HyphaConfig = ptr::null_mut();
    let status =
        unsafe { hypha_config_create(path_str.as_ptr().cast(), path_str.len(), &raw mut config) };
    std::fs::remove_file(&path).expect("remove fixture");
    assert_eq!(status, HyphaStatus::Ok);
    assert!(!config.is_null());
    let (read_status, rate) = config_value(config, "rate");
    assert_eq!(
        (read_status, rate.kind, rate.int_value),
        (HyphaStatus::Ok, HYPHA_CONFIG_VALUE_INT, 25)
    );
    let mut len = 0_usize;
    assert_eq!(
        unsafe {
            hypha_config_unread_keys(config, ptr::null(), 0, ptr::null_mut(), 0, &raw mut len)
        },
        HyphaStatus::TooLarge
    );
    let mut buf = vec![0_u8; len];
    assert_eq!(
        unsafe {
            hypha_config_unread_keys(
                config,
                ptr::null(),
                0,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &raw mut len,
            )
        },
        HyphaStatus::Ok
    );
    assert_eq!(buf.as_slice(), b"ctrl.kp\nctrl.unused");
    unsafe { hypha_config_destroy(config) };
}

#[test]
fn check_unread_names_every_unread_key_until_each_is_read_or_ignored() {
    let path = std::env::temp_dir().join(unique("check_unread.toml"));
    std::fs::write(&path, "rate = 25\n[ctrl]\nkp = 1.5\nunused = 2.0\n").expect("write fixture");
    let path_str = path.to_string_lossy();
    let mut config: *mut HyphaConfig = ptr::null_mut();
    let status =
        unsafe { hypha_config_create(path_str.as_ptr().cast(), path_str.len(), &raw mut config) };
    std::fs::remove_file(&path).expect("remove fixture");
    assert_eq!(status, HyphaStatus::Ok);
    assert_eq!(unsafe { hypha_config_check_unread(ptr::null()) }, HyphaStatus::InvalidArgument);
    assert_eq!(unsafe { hypha_config_check_unread(config) }, HyphaStatus::InvalidArgument);
    let refusal = |keys: &str| {
        format!(
            "unread parameter(s) in {path_str}: {keys}; \
             delete or comment out a key the node does not need"
        )
    };
    assert_eq!(common::last_error(), refusal("ctrl.kp, ctrl.unused, rate"));
    assert_eq!(config_value(config, "rate").0, HyphaStatus::Ok);
    let ignore = |key: &str| unsafe {
        hypha_config_ignore(config, key.as_ptr().cast(), key.len(), c"set in code".as_ptr(), 11)
    };
    assert_eq!(ignore("ctrl.unused"), HyphaStatus::Ok);
    assert_eq!(unsafe { hypha_config_check_unread(config) }, HyphaStatus::InvalidArgument);
    assert_eq!(common::last_error(), refusal("ctrl.kp"));
    assert_eq!(ignore("ctrl"), HyphaStatus::Ok);
    assert_eq!(unsafe { hypha_config_check_unread(config) }, HyphaStatus::Ok);
    assert_eq!(common::last_error(), "");
    unsafe { hypha_config_destroy(config) };
}
