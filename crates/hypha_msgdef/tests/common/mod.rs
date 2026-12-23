//! Definition texts that several tests build.

/// The line before each `MSG:` header.
pub(crate) const SEPARATOR: &str =
    "================================================================================";

/// A chain of `depth` types, `p/L0` first, where each holds `fan` fields of the next, as a
/// unit or a fixed array of `length`; the last holds one `int32`.
pub(crate) fn ladder(depth: usize, fan: usize, length: usize) -> String {
    let suffix = if length == 1 { String::new() } else { format!("[{length}]") };
    let bodies: Vec<String> = (0..depth)
        .map(|level| {
            let next = level.saturating_add(1);
            let body = if next == depth {
                String::from("int32 leaf")
            } else {
                let fields: Vec<String> =
                    (0..fan).map(|field| format!("L{next}{suffix} f{field}")).collect();
                fields.join("\n")
            };
            if level == 0 { body } else { format!("{SEPARATOR}\nMSG: p/L{level}\n{body}") }
        })
        .collect();
    bodies.join("\n")
}
