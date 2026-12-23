//! Which topics a subscription pattern matches, and which patterns the matcher can follow.

use hypha_core::port::{is_valid_topic_pattern, topic_matches_pattern};

#[test]
fn a_star_stands_for_one_segment_and_a_last_double_star_for_the_rest() {
    let cases: [(&str, &[&str], &[&str]); 8] = [
        // (pattern, topics it matches, topics it does not)
        ("/a/b", &["/a/b", "a/b"], &["/a/c", "/a", "/a/b/c"]),
        ("a/b", &["/a/b"], &[]),
        ("", &[], &["/a"]),
        ("**", &["/", "/a", "/a/b/c"], &[]),
        ("/a/*", &["/a/b"], &["/a", "/a/b/c", "/b/b"]),
        ("/*/b", &["/a/b"], &["/a/c"]),
        ("/a/**", &["/a", "/a/b", "/a/b/c/d"], &["/b/c", "/"]),
        ("/a/*/**", &["/a/b", "/a/b/c"], &["/a"]),
    ];
    for (pattern, matched, others) in cases {
        for topic in matched {
            assert!(topic_matches_pattern(pattern, topic), "{pattern:?} matches {topic:?}");
        }
        for topic in others {
            assert!(!topic_matches_pattern(pattern, topic), "{pattern:?} is not {topic:?}");
        }
    }
}

#[test]
fn a_star_is_a_whole_segment_and_a_double_star_the_last_one() {
    for pattern in ["/a", "/a/b", "/a/*", "/*/b", "/*", "/a/*/c", "/a/**", "/a/*/**", "**", "a/*"] {
        assert!(is_valid_topic_pattern(pattern), "{pattern:?} must be accepted");
    }
    let refused = [
        "", "/", "/a/b*", "/a/*b", "/a/x*y", "*b", "/a/b**", "/a/***", "/a/**x", "/**/b",
        "/a/**/b", "/**/*",
    ];
    for pattern in refused {
        assert!(!is_valid_topic_pattern(pattern), "{pattern:?} must be refused");
    }
}
