//! The C ABI of the log sink, in a library built without the log engine (prototype of
//! the two-library layout, #531). Thin wrapper over `hypha_log::set_sink`.

use std::os::raw::c_char;

use hypha_log::Level;
use hypha_node::status::HyphaStatus;

use crate::boundary::try_guard;

/// A log sink: called once for each line at or above the threshold, on the thread that
/// logs. `level` is a `HyphaLogLevel` value. `target` and `text` are UTF-8, not
/// NUL-terminated, and live only for the call. The sink must not call back into the
/// library, must not block, and must be callable from any thread.
///
/// cbindgen:ignore
pub type HyphaLogSink = unsafe extern "C" fn(
    level: u32,
    target: *const c_char,
    target_len: usize,
    text: *const c_char,
    text_len: usize,
);

/// Give every later log line of the library at `threshold` (a `HyphaLogLevel` value) or
/// above to `sink`. One process has one sink, set once and never removed; until then a
/// line at `warn` or above goes to standard error. `InvalidArgument`: a null `sink` or an
/// invalid `threshold`. `InvalidState`: a sink is already set.
///
/// # Safety
/// `sink` is a function that follows the contract of [`HyphaLogSink`] for the rest of
/// the process.
///
/// cbindgen:ignore
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_log_set_sink(
    sink: Option<HyphaLogSink>,
    threshold: u32,
) -> HyphaStatus {
    try_guard(|| {
        let sink = sink.ok_or(HyphaStatus::InvalidArgument)?;
        let threshold = Level::from_raw(threshold).ok_or(HyphaStatus::InvalidArgument)?;
        let forward = move |level: Level, target: &str, text: &str| {
            // SAFETY: the caller of `hypha_log_set_sink` promised that `sink` is callable
            // from any thread for the rest of the process; both slices live for the call.
            unsafe {
                sink(
                    level as u32,
                    target.as_ptr().cast::<c_char>(),
                    target.len(),
                    text.as_ptr().cast::<c_char>(),
                    text.len(),
                );
            }
        };
        hypha_log::set_sink(Box::new(forward), threshold).map_err(|_| HyphaStatus::InvalidState)
    })
}
