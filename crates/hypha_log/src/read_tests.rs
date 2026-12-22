use super::{MAX_READ, entries, prefixed};
use crate::level::Level;
use crate::render::render_line;

#[test]
fn a_rendered_line_is_read_back() {
    let levels = [Level::Trace, Level::Debug, Level::Info, Level::Warn, Level::Error, Level::Fatal];
    for level in levels {
        for text in ["", "speed is stale", "[x] [INFO] [y] z", "a\nb\r\n\nc", "caf\u{e9}"] {
            let bytes = render_line(level, "hypha/node_1", text.as_bytes()).bytes;
            let read = entries(&bytes, 7, 40);
            let [entry] = read.as_slice() else { panic!("{level:?} {text:?}: {read:?}") };
            assert_eq!((entry.level, entry.module.as_str()), (level, "hypha/node_1"));
            assert_eq!((entry.text.as_str(), entry.place), (text, (7, 40)));
            assert!(entry.time.starts_with("20") && entry.time.ends_with('Z'), "{entry:?}");
        }
    }
}

#[test]
fn only_the_prefix_of_a_line_begins_an_entry() {
    let time = "[2026-10-06T12:00:05.123Z]";
    for (line, level) in [
        (format!("{time} [WARN] [m] text"), Some(Level::Warn)),
        (format!("{time} [sim 412.250000] [INFO] [m] text"), Some(Level::Info)),
        (format!("{time} [OFF] [m] text"), None),
        (format!("{time} [warn] [m] text"), None),
        (format!("{time} [WARN] [a b] text"), None),
        (format!("{time} [WARN] text"), None),
        (format!(" {time} [WARN] [m] text"), None),
        ("[2026-10-06 12:00:05.123Z] [WARN] [m] text".to_owned(), None),
        ("[now] [WARN] [m] text".to_owned(), None),
        ("period_nanos=1000000".to_owned(), None),
        (String::new(), None),
    ] {
        assert_eq!(prefixed(line.as_bytes()).map(|found| found.1), level, "{line}");
    }
}

#[test]
fn a_part_of_a_file_gives_its_whole_entries() {
    let line = |text: &str| format!("[2026-10-06T12:00:05.123Z] [INFO] [m] {text}\n");
    let (first, second) = (line("one\ntwo"), line("three"));
    let part = format!("the rest of an entry\nand more\n{first}{second}");
    let unfinished = format!("{part}{}", line("four").trim_end());
    for bytes in [part.as_bytes(), unfinished.as_bytes(), &[part.as_bytes(), b"[20"].concat()] {
        let read = entries(bytes, 1, MAX_READ);
        let found: Vec<_> = read.iter().map(|e| (e.text.as_str(), e.place.1)).collect();
        let begins = MAX_READ + 30;
        let after = begins + first.len() as u64;
        assert_eq!(found, [("one\ntwo", begins), ("three", after)]);
    }
    assert!(entries(b"no prefix\n", 1, 0).is_empty());
}
