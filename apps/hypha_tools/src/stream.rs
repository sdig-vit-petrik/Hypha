//! A stream as the tools label it (topic name overloading, #209): by type and the start of
//! its MD5, and the flags that choose among the streams of a name.

use std::collections::BTreeMap;

use clap::Args;
use hypha_sdk::{BusNode, FollowError, ResolvedSchema, StreamFollower, StreamKey, StreamSelector};

/// The flags that choose among the streams of a topic name: all of them, or those of one
/// message type and/or one MD5. The same on `hypha topic echo`, `hz` and `bw`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Args)]
pub struct StreamFlags {
    /// Follow only the streams of this message type.
    #[arg(long = "type", value_name = "type")]
    pub data_type: Option<String>,
    /// Follow only the streams whose MD5 starts with these hex digits.
    #[arg(long, value_name = "prefix")]
    pub md5: Option<String>,
}

impl From<&StreamFlags> for StreamSelector {
    fn from(flags: &StreamFlags) -> Self {
        Self { data_type: flags.data_type.clone(), md5_prefix: flags.md5.clone() }
    }
}

/// The first eight hex digits of an MD5: enough to tell two versions of one type apart.
#[must_use]
pub fn short_md5(md5: &str) -> &str {
    md5.get(..8).unwrap_or(md5)
}

/// A message type as a line names it: `type (md5 start)`.
#[must_use]
pub fn type_label(data_type: &str, md5: &str) -> String {
    if md5.is_empty() {
        return data_type.to_owned();
    }
    format!("{data_type} ({})", short_md5(md5))
}

/// `type (md5 start)` in `width` columns: the type is cut first, from its start, so that the
/// MD5 start, which is what tells two versions of one type apart, stays whole.
#[must_use]
pub fn fit_type_label(data_type: &str, md5: &str, width: usize) -> String {
    let full = type_label(data_type, md5);
    if full.chars().count() <= width || md5.is_empty() {
        return full;
    }
    let tail = format!(" ({})", short_md5(md5));
    let room = width.saturating_sub(tail.chars().count()).saturating_sub(1);
    let kept: String =
        data_type.chars().rev().take(room).collect::<Vec<_>>().into_iter().rev().collect();
    if room == 0 { tail.trim_start().to_owned() } else { format!("…{kept}{tail}") }
}

/// A stream as a line names it: its type and MD5 start, or `? (schema hash)` when its
/// schema is not known.
#[must_use]
pub fn stream_label(schema: Option<&ResolvedSchema>, schema_hash: u64) -> String {
    schema.map_or_else(
        || format!("? ({schema_hash:016x})"),
        |schema| type_label(&schema.data_type, &schema.md5),
    )
}

/// The other versions of `topic` beside the stream of MD5 `md5` that a publisher sends,
/// in schema hash order, from `live`, the publishers a listing showed on each stream: each
/// as `type (md5 start)` when `schema_of` knows its type and MD5, else `? (schema hash)`. An
/// MD5 that names no stream makes every published stream of the topic another.
#[must_use]
pub fn other_versions<'a>(
    live: &BTreeMap<StreamKey, usize>,
    topic: &str,
    md5: &str,
    schema_of: impl Fn(&StreamKey) -> Option<(&'a str, &'a str)>,
) -> Vec<String> {
    let own = hypha_sdk::schema_hash_from_md5(md5);
    live.iter()
        .filter(|(stream, publishers)| {
            stream.topic == topic && Some(stream.schema_hash) != own && **publishers > 0
        })
        .map(|(stream, _)| match schema_of(stream) {
            Some((data_type, md5)) => type_label(data_type, md5),
            None => format!("? ({:016x})", stream.schema_hash),
        })
        .collect()
}

/// A stream under its topic name: the name alone, so that a topic of one stream reads as it
/// always did, and `name [label]` when the name has `shared` it with other streams.
#[must_use]
pub fn stream_title(topic: &str, label: &str, shared: bool) -> String {
    if shared { format!("{topic} [{label}]") } else { topic.to_owned() }
}

/// `stream` under its topic name, with its type and MD5 start when `follower` follows
/// other streams of the name. A schema that cannot be read now is shown as its hash.
#[must_use]
pub fn follower_title(follower: &StreamFollower, bus: &BusNode, stream: &StreamKey) -> String {
    let shared = follower.shares_its_name(stream);
    if !shared {
        return stream.topic.clone();
    }
    let schema = bus.resolve_schema_hash_now(&stream.topic, stream.schema_hash).ok().flatten();
    stream_title(&stream.topic, &stream_label(schema.as_ref(), stream.schema_hash), shared)
}

/// Why a listing could not be followed, in words: a refused stream is named by its topic, type
/// and MD5 start, and says which limit refused it.
#[must_use]
pub fn follow_error_text(bus: &BusNode, error: &FollowError) -> String {
    let FollowError::Refused(refusals) = error else { return error.to_string() };
    let each: Vec<String> = refusals
        .iter()
        .map(|refusal| {
            let stream = &refusal.stream;
            let schema =
                bus.resolve_schema_hash_now(&stream.topic, stream.schema_hash).ok().flatten();
            let label = stream_label(schema.as_ref(), stream.schema_hash);
            format!("{}: {}", stream_title(&stream.topic, &label, true), refusal.cause)
        })
        .collect();
    format!("cannot follow {}", each.join("; "))
}

#[cfg(test)]
mod tests {
    use super::{fit_type_label, other_versions, short_md5, stream_label, type_label};
    use hypha_sdk::{ResolvedSchema, StreamKey};

    const V1: &str = "b3087778e93fcd34cc8d65bc54e850d1";

    #[test]
    fn a_label_has_the_type_and_the_start_of_the_md5() {
        let schema = ResolvedSchema {
            data_type: "a/B".to_owned(),
            md5: V1.to_owned(),
            definition: String::new(),
        };
        assert_eq!(stream_label(Some(&schema), 7), "a/B (b3087778)");
        assert_eq!(stream_label(None, 7), "? (0000000000000007)");
        assert_eq!(short_md5("abc"), "abc");
        assert_eq!(type_label("a/B", ""), "a/B", "a type of no MD5 is its name");
    }

    #[test]
    fn a_label_that_does_not_fit_loses_the_start_of_its_type_and_never_its_md5() {
        let md5 = "b3087778e93fcd34cc8d65bc54e850d1";
        assert_eq!(fit_type_label("nav_msgs/Odometry", md5, 40), "nav_msgs/Odometry (b3087778)");
        assert_eq!(fit_type_label("nav_msgs/Odometry", md5, 20), "…Odometry (b3087778)");
        assert_eq!(fit_type_label("nav_msgs/Odometry", md5, 12), "(b3087778)");
        assert_eq!(fit_type_label("a/B", "", 2), "a/B");
    }

    #[test]
    fn the_other_versions_of_a_topic_are_its_other_published_streams() {
        /// A listing row: topic, schema hash, publishers.
        type Listed<'a> = (&'a str, u64, usize);
        const OTHER: &str = "f79835def461350458ead76f07016dd7";
        let own = hypha_sdk::schema_hash_from_md5(V1).unwrap_or_default();
        let other = hypha_sdk::schema_hash_from_md5(OTHER).unwrap_or_default();
        let own_unknown = format!("? ({own:016x})");
        // (case, listing, MD5 of the input, the versions shown)
        let cases: [(&str, Vec<Listed<'_>>, &str, Vec<&str>); 7] = [
            ("an empty listing", vec![], V1, vec![]),
            ("only its own stream", vec![("/a", own, 1)], V1, vec![]),
            ("a known version", vec![("/a", own, 1), ("/a", other, 2)], V1, vec!["t/R (f79835de)"]),
            ("an unknown version", vec![("/a", 0x0102, 1)], V1, vec!["? (0000000000000102)"]),
            ("a version without a publisher", vec![("/a", other, 0)], V1, vec![]),
            ("another topic", vec![("/b", other, 1)], V1, vec![]),
            ("an MD5 that names no stream", vec![("/a", own, 1)], "", vec![own_unknown.as_str()]),
        ];
        let known = |stream: &StreamKey| (stream.schema_hash == other).then_some(("t/R", OTHER));
        for (case, listing, md5, expected) in cases {
            let live = listing
                .into_iter()
                .map(|(topic, schema_hash, publishers)| {
                    (StreamKey { topic: topic.to_owned(), schema_hash }, publishers)
                })
                .collect();
            assert_eq!(other_versions(&live, "/a", md5, known), expected, "{case}");
        }
    }
}
