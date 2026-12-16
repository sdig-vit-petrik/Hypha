//! The configuration and parameter calls of the bridge, and the two C calls that read a node's
//! parameters: `hypha_node_config` and `hypha_param_topic` (#939 moves them with the node).

use std::os::raw::c_char;
use std::ptr;

use crate::HyphaStatus;
use crate::boundary::{borrow_str, handle_ref, require_non_null, try_guard, write_out, write_text};
use crate::bridge::{ConfigCreated, ConfigKind, ConfigLen, ConfigValue, NumberKind, Status, Text};
use hypha_core::parameter_constraints::{NumberConstraint, nonempty};
use hypha_core::parameters::ParamValue;
use hypha_node::safe::{self, HyphaConfig, HyphaNode, ParamRead, node_config, param_topic};
use hypha_node::status::Error;

/// A parameter configuration of the bridge. It has the layout of a `hypha_node` configuration,
/// so the C++ SDK reads the pointer that `hypha_node_config` returns as a `&Config`; step 7 of
/// #939 removes that cast with the C node.
#[repr(transparent)]
pub(crate) struct Config(pub(crate) HyphaConfig);

/// Borrow the configuration of `node`. The pointer lives as long as `node` and
/// must not be passed to `hypha_config_destroy`. Returns null when `node` is null.
///
/// # Safety
/// `node` must come from `hypha_node_create`, or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_config(node: *const HyphaNode) -> *const HyphaConfig {
    hypha_node::last_error::clear();
    // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety` of
    // this function).
    unsafe { handle_ref(node) }
        .map_or(ptr::null(), |session| std::ptr::from_ref(node_config(session)))
}

/// Read the topic of port `name`, as written, from the parameter file of `node` into
/// `out`. `direction` is a `HYPHA_PORT_*` value. `rule` `HYPHA_PORT_TOPIC_REQUIRED`
/// refuses an unset topic with `NotAvailable` and `topic = ""` with `InvalidArgument`;
/// `HYPHA_PORT_TOPIC_OPTIONAL` gives length 0 for both. `InvalidArgument`: another
/// direction or rule, an empty name or an entry that is not a table with a text `topic`.
/// `InvalidTopic`: an invalid topic or a subscription pattern (`/*/state`). `TooLarge`: a
/// short buffer.
///
/// # Safety
/// `node` is live. `name` holds `name_len` bytes. `out` is null or `out_capacity`
/// writable bytes. `out_len` points to a writable `size_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_param_topic(
    node: *const HyphaNode,
    direction: u32,
    name: *const c_char,
    name_len: usize,
    rule: u32,
    out: *mut c_char,
    out_capacity: usize,
    out_len: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_param_topic", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        require_non_null(out_len)?;
        // SAFETY: `name` is null or points to `name_len` readable bytes (`# Safety` of this
        // function).
        let name_str = unsafe { borrow_str(name, name_len) }?;
        let topic = match param_topic(session, direction, name_str, rule) {
            Ok(topic) => topic,
            Err(error) => {
                // SAFETY: `out_len` is null or writable storage for one value (`# Safety` of this
                // function).
                unsafe { write_out(out_len, 0) }?;
                return Err(HyphaStatus::from(error));
            }
        };
        // SAFETY: `out` is null or `out_capacity` writable bytes, and `out_len` is null or a
        // writable `usize` (`# Safety` of this function).
        unsafe { write_text(&topic, out, out_capacity, out_len) }
    })
}

impl Text {
    fn found(text: String) -> Self {
        Self { status: Status::ok(), text }
    }

    fn refused(status: Status) -> Self {
        Self { status, text: String::new() }
    }
}

impl ConfigValue {
    fn of(value: &ParamValue) -> Self {
        let empty = Self::refused(Status::ok());
        match value {
            ParamValue::Bool(flag) => Self { kind: ConfigKind::Bool, bool_value: *flag, ..empty },
            ParamValue::Int(number) => Self { kind: ConfigKind::Int, int_value: *number, ..empty },
            ParamValue::Float(number) => {
                Self { kind: ConfigKind::Float, float_value: *number, ..empty }
            }
            ParamValue::Text(text) => Self { kind: ConfigKind::Text, text: text.clone(), ..empty },
        }
    }

    /// A value that was not read: every field is zero or empty, and `kind` means nothing.
    fn refused(status: Status) -> Self {
        Self {
            status,
            kind: ConfigKind::Bool,
            bool_value: false,
            int_value: 0,
            float_value: 0.0,
            text: String::new(),
        }
    }
}

/// `bytes` as text, or the refusal of `call` for the argument `what`.
fn utf8<'a>(call: &str, what: &str, bytes: &'a [u8]) -> Result<&'a str, Status> {
    std::str::from_utf8(bytes).map_err(|_| {
        Status::refused(Error::InvalidArgument, format!("{call}: {what} is not UTF-8"))
    })
}

/// The refusal of a read of a name that nothing sets. Not logged: an optional key is read as a
/// matter of course.
fn absent(name: &str) -> Status {
    Status::refused(Error::NotAvailable, format!("parameter '{name}' is not set"))
}

/// The refusal of a read of a value that has another shape than the read asked for.
fn malformed(name: &str) -> Status {
    Status::refused(
        Error::InvalidArgument,
        format!(
            "parameter '{name}' is not a value this read returns: a list read as a scalar, a scalar as a list, or a table as a value"
        ),
    )
}

/// Load a parameter file without joining the bus; an empty name makes an empty configuration.
/// The refusal of a file is logged by the loader.
pub(crate) fn config_create(parameter_file: &[u8]) -> ConfigCreated {
    let refused = |status| ConfigCreated { status, config: ptr::null_mut() };
    let file = if parameter_file.is_empty() {
        None
    } else {
        match utf8("config_create", "the parameter file name", parameter_file) {
            Ok(name) => Some(name),
            Err(status) => return refused(status),
        }
    };
    match safe::config_create(file) {
        Ok(config) => {
            ConfigCreated { status: Status::ok(), config: Box::into_raw(Box::new(Config(config))) }
        }
        Err(error) => refused(Status::refused(
            error,
            format!(
                "config_create: the parameter file is refused ({error}); the log has the cause"
            ),
        )),
    }
}

/// The unread keys of `config` under `prefix`, joined by a newline.
pub(crate) fn config_unread_keys(config: &Config, prefix: &[u8]) -> Text {
    match utf8("config_unread_keys", "the prefix", prefix) {
        Ok(prefix) => Text::found(safe::config_unread_keys(&config.0, prefix)),
        Err(status) => Text::refused(status),
    }
}

/// `Ok` when every key of `config` was read or ignored.
pub(crate) fn config_check_unread(config: &Config) -> Status {
    safe::config_check_unread(&config.0)
        .map_or_else(|reason| Status::refused(Error::InvalidArgument, reason), |()| Status::ok())
}

/// Where `key`, which `config` does not set, is set instead.
pub(crate) fn config_key_hint(config: &Config, key: &[u8]) -> Text {
    match utf8("config_key_hint", "the key", key) {
        Ok(key) => Text::found(safe::config_key_hint(&config.0, key)),
        Err(status) => Text::refused(status),
    }
}

/// Mark `key` as set on purpose, for `reason`.
pub(crate) fn config_ignore(config: &Config, key: &[u8], reason: &[u8]) -> bool {
    let (Ok(key), Ok(reason)) = (std::str::from_utf8(key), std::str::from_utf8(reason)) else {
        return false;
    };
    safe::config_ignore(&config.0, key, reason).is_ok()
}

/// The file name that the text parameter `key` holds, resolved against its file.
pub(crate) fn config_resolve_key(config: &Config, key: &[u8]) -> Text {
    let key = match utf8("config_resolve_key", "the key", key) {
        Ok(key) => key,
        Err(status) => return Text::refused(status),
    };
    match safe::config_resolve_key(&config.0, key) {
        Ok(name) => Text::found(name),
        Err(error) => Text::refused(Status::refused(
            error,
            format!("parameter '{key}' is not a non-empty text value that resolves to a file name"),
        )),
    }
}

/// The scalar parameter `name`, unconverted.
pub(crate) fn config_value(config: &Config, name: &[u8]) -> ConfigValue {
    let name = match utf8("config_value", "the name", name) {
        Ok(name) => name,
        Err(status) => return ConfigValue::refused(status),
    };
    match safe::config_value(&config.0, name) {
        ParamRead::Found(value) => ConfigValue::of(value),
        ParamRead::Absent => ConfigValue::refused(absent(name)),
        ParamRead::Malformed => ConfigValue::refused(malformed(name)),
    }
}

/// The number of elements of the list `name`.
pub(crate) fn config_list_len(config: &Config, name: &[u8]) -> ConfigLen {
    let refused = |status| ConfigLen { status, len: 0 };
    let name = match utf8("config_list_len", "the name", name) {
        Ok(name) => name,
        Err(status) => return refused(status),
    };
    match safe::config_list_len(&config.0, name) {
        ParamRead::Found(len) => ConfigLen { status: Status::ok(), len },
        ParamRead::Absent => refused(absent(name)),
        ParamRead::Malformed => refused(malformed(name)),
    }
}

/// Element `index` of the list `name`, or its `field` when the element is a table.
pub(crate) fn config_list_value(
    config: &Config,
    name: &[u8],
    index: usize,
    field: &[u8],
) -> ConfigValue {
    let (name, field) = match (
        utf8("config_list_value", "the name", name),
        utf8("config_list_value", "the field", field),
    ) {
        (Ok(name), Ok(field)) => (name, field),
        (Err(status), _) | (_, Err(status)) => return ConfigValue::refused(status),
    };
    match safe::config_list_value(&config.0, name, index, field) {
        ParamRead::Found(value) => ConfigValue::of(value),
        ParamRead::Absent => ConfigValue::refused(absent(name)),
        ParamRead::Malformed => ConfigValue::refused(malformed(name)),
    }
}

/// Whether `value` meets `constraint`; the bounds are read only for `Range`.
pub(crate) fn param_validate_number(
    value: f64,
    constraint: NumberKind,
    minimum: f64,
    maximum: f64,
) -> bool {
    let check = match constraint {
        NumberKind::Finite => NumberConstraint::Finite,
        NumberKind::Positive => NumberConstraint::Positive,
        NumberKind::NonNegative => NumberConstraint::NonNegative,
        NumberKind::Negative => NumberConstraint::Negative,
        NumberKind::NonPositive => NumberConstraint::NonPositive,
        NumberKind::Range => NumberConstraint::Range { minimum, maximum },
        _ => return false,
    };
    check.accepts(value)
}

/// Whether `value` is at least one byte of UTF-8 text.
pub(crate) fn param_validate_nonempty(value: &[u8]) -> bool {
    std::str::from_utf8(value).is_ok_and(nonempty)
}

/// Whether `topic` is a canonical public topic name.
pub(crate) fn topic_validate_public_name(topic: &[u8]) -> bool {
    std::str::from_utf8(topic).is_ok_and(hypha_core::port::is_valid_topic_name)
}

#[cfg(test)]
mod tests {
    use super::{
        Config, ConfigKind, Error, NumberKind, config_check_unread, config_create, config_ignore,
        config_key_hint, config_list_len, config_list_value, config_resolve_key,
        config_unread_keys, config_value, param_validate_nonempty, param_validate_number,
        topic_validate_public_name,
    };
    use hypha_testkit::unique_name;

    const OK: i32 = 0;
    const INVALID: i32 = Error::InvalidArgument as i32;
    const ABSENT: i32 = Error::NotAvailable as i32;

    const PARAMETERS: &str = "port = 7\nratio = 0.5\nflag = true\ngreeting = 'hello world'\n\
                              names = [\"imu\", \"gps\"]\n[[sensors]]\ntopic = \"/imu\"\n";

    /// The configuration of a file with `parameters`, made through the bridge call.
    fn load(parameters: &str) -> Config {
        let path = std::env::temp_dir().join(unique_name("bridge_config.toml"));
        std::fs::write(&path, parameters).expect("write the fixture");
        let created = config_create(path.to_str().expect("a UTF-8 path").as_bytes());
        std::fs::remove_file(&path).expect("remove the fixture");
        assert_eq!(created.status.code, OK, "{}", created.status.reason);
        assert!(!created.config.is_null());
        // SAFETY: `config_create` made this pointer with `Box::into_raw` and nothing else holds it.
        *unsafe { Box::from_raw(created.config) }
    }

    #[test]
    fn each_read_returns_its_value_with_its_kind() {
        let config = load(PARAMETERS);
        let port = config_value(&config, b"port");
        assert_eq!((port.status.code, port.kind, port.int_value), (OK, ConfigKind::Int, 7));
        let ratio = config_value(&config, b"ratio");
        assert_eq!(
            (ratio.status.code, ratio.kind, ratio.float_value),
            (OK, ConfigKind::Float, 0.5)
        );
        let flag = config_value(&config, b"flag");
        assert_eq!((flag.status.code, flag.kind, flag.bool_value), (OK, ConfigKind::Bool, true));
        let greeting = config_value(&config, b"greeting");
        assert_eq!((greeting.status.code, greeting.kind), (OK, ConfigKind::Text));
        assert_eq!(greeting.text, "hello world");
        let names = config_list_len(&config, b"names");
        assert_eq!((names.status.code, names.len), (OK, 2));
        let second = config_list_value(&config, b"names", 1, b"");
        assert_eq!(
            (second.status.code, second.kind, second.text.as_str()),
            (OK, ConfigKind::Text, "gps")
        );
        let topic = config_list_value(&config, b"sensors", 0, b"topic");
        assert_eq!(
            (topic.status.code, topic.kind, topic.text.as_str()),
            (OK, ConfigKind::Text, "/imu")
        );
    }

    #[test]
    fn a_read_that_finds_no_value_is_refused_with_its_reason() {
        let config = load(PARAMETERS);
        let reads = [
            (config_value(&config, b"never_set"), ABSENT, "is not set", "an absent scalar"),
            (config_value(&config, b"names"), INVALID, "not a value", "a list read as a scalar"),
            (config_value(&config, &[0xff]), INVALID, "not UTF-8", "a name that is not UTF-8"),
            (config_list_value(&config, b"names", 2, b""), ABSENT, "is not set", "an absent index"),
            (config_list_value(&config, b"sensors", 0, b""), INVALID, "not a value", "a table"),
            (config_list_value(&config, b"names", 0, &[0xff]), INVALID, "not UTF-8", "a field"),
        ];
        for (read, code, reason, case) in reads {
            assert_eq!(read.status.code, code, "{case}");
            assert!(read.status.reason.contains(reason), "{case}: {}", read.status.reason);
            assert_eq!(read.text, "", "{case}: a refused read holds no value");
        }
        let lengths = [
            (config_list_len(&config, b"port"), INVALID, "a scalar"),
            (config_list_len(&config, b"never_set"), ABSENT, "an absent list"),
            (config_list_len(&config, &[0xff]), INVALID, "a name that is not UTF-8"),
        ];
        for (length, code, case) in lengths {
            assert_eq!((length.status.code, length.len), (code, 0), "{case}");
            assert!(!length.status.reason.is_empty(), "{case}");
        }
    }

    #[test]
    fn a_configuration_reports_unread_keys_until_each_is_read_or_ignored() {
        let config = load("rate = 25\n[ctrl]\nkp = 1.5\nunused = 2.0\n");
        let all = config_unread_keys(&config, b"");
        assert_eq!((all.status.code, all.text.as_str()), (OK, "ctrl.kp\nctrl.unused\nrate"));
        assert_eq!(config_unread_keys(&config, b"ctrl").text, "ctrl.kp\nctrl.unused");
        assert_eq!(config_unread_keys(&config, &[0xff]).status.code, INVALID);
        let unread = config_check_unread(&config);
        assert_eq!(unread.code, INVALID);
        assert_eq!(unread.reason, "unread parameter(s): ctrl.kp, ctrl.unused, rate");
        assert_eq!(config_value(&config, b"rate").status.code, OK);
        assert!(config_ignore(&config, b"ctrl.unused", b"set in code"));
        assert_eq!(config_check_unread(&config).reason, "unread parameter(s): ctrl.kp");
        assert!(config_ignore(&config, b"ctrl", b"set in code"));
        let done = config_check_unread(&config);
        assert_eq!((done.code, done.reason.as_str()), (OK, ""));
    }

    #[test]
    fn an_ignore_without_a_key_or_a_reason_is_refused() {
        let config = load("rate = 25\n");
        assert!(!config_ignore(&config, b"", b"set in code"));
        assert!(!config_ignore(&config, b"rate", b""));
        assert!(!config_ignore(&config, &[0xff], b"set in code"));
        assert!(!config_ignore(&config, b"rate", &[0xff]));
        assert!(config_ignore(&config, b"never_set", b"set in code"));
    }

    #[test]
    fn a_file_name_key_resolves_and_a_key_that_holds_none_is_refused() {
        let config = load("map = 'a.yaml'\nrate = 1\n");
        let resolved = config_resolve_key(&config, b"map");
        assert_eq!(resolved.status.code, OK);
        assert!(resolved.text.ends_with("a.yaml"), "{}", resolved.text);
        for key in [&b"rate"[..], b"never_set", &[0xff]] {
            let refused = config_resolve_key(&config, key);
            assert_eq!((refused.status.code, refused.text.as_str()), (INVALID, ""), "{key:?}");
            assert!(!refused.status.reason.is_empty(), "{key:?}");
        }
        assert_eq!(config_key_hint(&config, b"map").text, "");
        assert_eq!(config_key_hint(&config, &[0xff]).status.code, INVALID);
    }

    #[test]
    fn a_parameter_file_that_is_refused_makes_no_configuration() {
        let created = config_create(b"/nonexistent/hypha_bridge.toml");
        assert_eq!(created.status.code, INVALID);
        assert!(created.config.is_null());
        assert!(!created.status.reason.is_empty());
        let not_utf8 = config_create(&[0xff]);
        assert_eq!((not_utf8.status.code, not_utf8.config.is_null()), (INVALID, true));
        let empty = config_create(b"");
        assert_eq!(empty.status.code, OK, "no file name makes an empty configuration");
        // SAFETY: `config_create` made this pointer with `Box::into_raw` and nothing else holds it.
        drop(unsafe { Box::from_raw(empty.config) });
    }

    #[test]
    fn number_constraints_accept_valid_values_and_refuse_invalid_ones() {
        let (finite, positive, range) =
            (NumberKind::Finite, NumberKind::Positive, NumberKind::Range);
        let non_negative = NumberKind::NonNegative;
        let cases = [
            (-1.0, finite, 0.0, 0.0, true),
            (f64::NAN, finite, 0.0, 0.0, false),
            (0.5, positive, 0.0, 0.0, true),
            (0.0, positive, 0.0, 0.0, false),
            (1.0, range, 0.0, 1.0, true),
            (1.5, range, 0.0, 1.0, false),
            (0.0, non_negative, 0.0, 0.0, true),
            (-0.0, non_negative, 0.0, 0.0, true),
            (f64::MAX, non_negative, 0.0, 0.0, true),
            (-1e-300, non_negative, 0.0, 0.0, false),
            (f64::INFINITY, non_negative, 0.0, 0.0, false),
            (-1.0, NumberKind::Negative, 0.0, 0.0, true),
            (0.0, NumberKind::NonPositive, 0.0, 0.0, true),
            (1.0, NumberKind::NonPositive, 0.0, 0.0, false),
        ];
        for (value, kind, minimum, maximum, accepted) in cases {
            assert_eq!(
                param_validate_number(value, kind, minimum, maximum),
                accepted,
                "{value} against {kind:?}"
            );
        }
        assert!(!param_validate_number(1.0, NumberKind { repr: 99 }, 0.0, 2.0), "an unknown kind");
    }

    #[test]
    fn nonempty_refuses_empty_and_invalid_text() {
        assert!(param_validate_nonempty(b"topic"));
        assert!(!param_validate_nonempty(b""));
        assert!(!param_validate_nonempty(&[0xff, 0xfe]));
    }

    #[test]
    fn only_canonical_public_topic_names_are_valid() {
        for name in ["/a", "/atot/horizont", "/a/b_c/D~9"] {
            assert!(topic_validate_public_name(name.as_bytes()), "{name:?} must be accepted");
        }
        let refused = ["", "/", "node/example", "a", "/hypha", "/a//b", "/a/../b", "/a/*", "/a b"];
        for name in refused {
            assert!(!topic_validate_public_name(name.as_bytes()), "{name:?} must be refused");
        }
        assert!(!topic_validate_public_name(&[b'/', 0xff, 0xfe]), "text that is not UTF-8");
    }
}
