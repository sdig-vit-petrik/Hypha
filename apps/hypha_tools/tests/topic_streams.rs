//! `hypha topic echo`, `hz` and `bw` read every stream of a topic name (#209): each stream is
//! labelled with its type and MD5 start, each is measured on its own, a stream that joins
//! later is followed, and `--type`/`--md5` choose among them.
#![cfg(test)]

#[allow(dead_code, reason = "a module shared by several test binaries: each uses only some of it")]
mod common;

use hypha_sdk::md5::md5_from_definition;
use hypha_sdk::{BusNode, RawPublisher};
use hypha_testkit::unique_name;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const DATA_TYPE: &str = "overload_test/Reading";
const VERSION_1: &str = "int32 value\n";
const VERSION_2: &str = "int32 value\nstring label\nfloat64 weight\n";
const LIMIT: Duration = Duration::from_secs(20);

fn md5_of(definition: &str) -> String {
    md5_from_definition(DATA_TYPE, definition).expect("MD5")
}

fn label_of(definition: &str) -> String {
    format!("{DATA_TYPE} ({})", &md5_of(definition)[..8])
}

/// A `hypha topic` verb whose standard output arrives line by line.
struct Verb {
    child: common::Killed,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
    errors: mpsc::Receiver<String>,
}

fn spawn(args: &[&str]) -> Verb {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hypha"))
        .arg("topic")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("hypha topic");
    let (sender, lines) = mpsc::channel();
    let (error_sender, errors) = mpsc::channel();
    for (stream, sender) in [
        (Box::new(child.stdout.take().expect("stdout")) as Box<dyn std::io::Read + Send>, sender),
        (
            Box::new(child.stderr.take().expect("stderr")) as Box<dyn std::io::Read + Send>,
            error_sender,
        ),
    ] {
        std::thread::spawn(move || {
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
    }
    Verb { child: common::Killed(child), lines, seen: Vec::new(), errors }
}

impl Verb {
    /// Takes the lines that arrived since the last call, into `seen`.
    fn collect(&mut self) {
        while let Ok(line) = self.lines.try_recv() {
            self.seen.push(line);
        }
    }

    /// What the verb said on standard error, for the message of a failed assertion.
    fn errors(&self) -> String {
        self.errors.try_iter().collect::<Vec<_>>().join("\n")
    }

    fn exited(&mut self) -> bool {
        self.child.try_wait().expect("status").is_some()
    }
}

/// One publisher for each version, and the message each sends: version 1 an int32, version 2
/// an int32, a string and a float64.
struct Versions {
    first: RawPublisher,
    second: Option<RawPublisher>,
    topic: String,
}

impl Versions {
    fn publish_first(bus: &BusNode, topic: &str) -> Self {
        let first = bus.publish_raw(topic, DATA_TYPE, &md5_of(VERSION_1), VERSION_1).expect("v1");
        Self { first, second: None, topic: topic.to_owned() }
    }

    fn join_second(&mut self, bus: &BusNode) {
        let md5 = md5_of(VERSION_2);
        self.second = Some(bus.publish_raw(&self.topic, DATA_TYPE, &md5, VERSION_2).expect("v2"));
    }

    /// One message of each version that exists.
    fn send(&mut self) {
        assert!(self.first.publish(&[7, 0, 0, 0]));
        if let Some(second) = self.second.as_mut() {
            let mut bytes = vec![9, 0, 0, 0, 2, 0, 0, 0, b'a', b'b'];
            bytes.extend_from_slice(&1.5_f64.to_le_bytes());
            assert!(second.publish(&bytes));
        }
    }
}

/// Publishes until `done` says so for the lines the verb printed, or the limit passes.
fn until(verb: &mut Verb, versions: &mut Versions, done: impl Fn(&[String]) -> bool) {
    let began = Instant::now();
    loop {
        versions.send();
        std::thread::sleep(Duration::from_millis(40));
        verb.collect();
        if done(&verb.seen) || verb.exited() {
            verb.collect();
            return;
        }
        assert!(began.elapsed() < LIMIT, "the verb did not finish: {:?}", verb.seen);
    }
}

fn setup(label: &str) -> (BusNode, String) {
    let name = unique_name(label);
    (BusNode::new(&name).expect("bus node"), format!("/{name}/reading"))
}

fn has(seen: &[String], text: &str) -> bool {
    seen.iter().any(|line| line.contains(text))
}

#[test]
fn echo_prints_every_stream_of_the_name_each_under_its_label() {
    let (bus, topic) = setup("ts_echo");
    let mut versions = Versions::publish_first(&bus, &topic);
    versions.join_second(&bus);
    let mut echo = spawn(&["echo", &topic, "--count", "6"]);

    until(&mut echo, &mut versions, |_| false);

    let text = echo.seen.join("\n");
    println!("{text}");
    let errors = echo.errors();
    assert!(has(&echo.seen, &format!("# {}", label_of(VERSION_1))), "{text} // {errors}");
    assert!(has(&echo.seen, &format!("# {}", label_of(VERSION_2))), "{text} // {errors}");
    assert!(has(&echo.seen, "weight"), "the second version's fields are decoded: {text}");
    assert!(echo.child.wait().expect("status").success());
}

/// One table has one header: `-p` of a name with several streams prints no row, names the
/// streams and says how to pick one (M2 of the fourth review of #268).
#[test]
fn echo_p_of_several_streams_names_them_and_asks_for_one() {
    let (bus, topic) = setup("ts_plot");
    let mut versions = Versions::publish_first(&bus, &topic);
    versions.join_second(&bus);
    let mut echo = spawn(&["echo", "-p", &topic]);

    until(&mut echo, &mut versions, |_| false);

    let errors = echo.errors();
    assert!(!echo.child.wait().expect("status").success(), "{errors}");
    assert!(echo.seen.is_empty(), "no row, no header: {:?}", echo.seen);
    assert!(errors.contains("pick one with --type or --md5"), "{errors}");
    assert!(
        errors.contains(&label_of(VERSION_1)) && errors.contains(&label_of(VERSION_2)),
        "{errors}"
    );
}

/// A flag that matches nothing says which streams the name has, one with no definition by its
/// hash (L1).
#[test]
fn a_selector_that_matches_nothing_names_the_streams_the_name_has() {
    let (bus, topic) = setup("ts_nothing");
    let mut versions = Versions::publish_first(&bus, &topic);
    versions.join_second(&bus);
    let _bare =
        bus.publish_raw(&topic, DATA_TYPE, "00112233445566778899aabbccddeeff", "").expect("bare");
    let mut echo = spawn(&["echo", &topic, "--type", "std_msgs/Other"]);
    // What it says is said once, when its first listing is made: as late as a loaded machine is.
    let mut errors = String::new();
    hypha_testkit::wait_until(Duration::from_secs(30), || {
        errors.push_str(&echo.errors());
        errors.contains("waiting")
    });
    assert!(!echo.exited(), "it waits");
    assert!(errors.contains("has no stream with --type std_msgs/Other"), "{errors}");
    assert!(
        errors.contains(&label_of(VERSION_1)) && errors.contains(&label_of(VERSION_2)),
        "{errors}"
    );
    let bare = hypha_sdk::schema_hash_from_md5("00112233445566778899aabbccddeeff").expect("md5");
    assert!(
        errors.contains(&format!("? ({bare:016x})")),
        "the stream without a definition: {errors}"
    );
}

#[test]
fn a_selector_follows_one_stream_and_prints_it_as_a_topic_of_one() {
    let (bus, topic) = setup("ts_select");
    let mut versions = Versions::publish_first(&bus, &topic);
    versions.join_second(&bus);
    let prefix = md5_of(VERSION_2)[..6].to_owned();
    let mut echo = spawn(&["echo", "-p", &topic, "--md5", &prefix, "--count", "3"]);

    until(&mut echo, &mut versions, |_| false);

    assert_eq!(echo.seen.iter().filter(|line| line.starts_with("%time")).count(), 1);
    assert!(!has(&echo.seen, "#"), "a lone stream prints no label: {:?}", echo.seen);
    assert!(has(&echo.seen, "%time,value,label,weight"), "{:?}", echo.seen);
}

#[test]
fn echo_started_before_any_publisher_waits_and_follows_streams_as_they_join() {
    let (bus, topic) = setup("ts_late");
    let mut echo = spawn(&["echo", &topic]);
    // It says so once it has looked for the topic and found no publisher.
    let mut errors = String::new();
    let said = hypha_testkit::wait_until(Duration::from_secs(30), || {
        errors.push_str(&echo.errors());
        errors.contains("waiting for")
    });
    assert!(said, "it says it waits for the topic: {errors}");
    assert!(!echo.exited(), "it waits for the topic");

    let mut versions = Versions::publish_first(&bus, &topic);
    until(&mut echo, &mut versions, |seen| has(seen, "value: 7"));
    assert!(!has(&echo.seen, "# "), "one stream: no label: {:?}", echo.seen);

    // The migration: the second version joins a name that is already being echoed. The
    // listing that finds it takes as long as the domain makes it, so the test waits for both.
    versions.join_second(&bus);
    let both = [format!("# {}", label_of(VERSION_1)), format!("# {}", label_of(VERSION_2))];
    until(&mut echo, &mut versions, |seen| both.iter().all(|label| has(seen, label)));
    let text = echo.seen.join("\n");
    println!("{text}");
    for label in &both {
        assert!(has(&echo.seen, label), "{text} // {}", echo.errors());
    }
}

#[test]
fn hz_and_bw_report_each_stream_on_its_own() {
    for verb in ["hz", "bw"] {
        let (bus, topic) = setup(&format!("ts_{verb}"));
        let mut versions = Versions::publish_first(&bus, &topic);
        versions.join_second(&bus);
        let mut measure = spawn(&[verb, &topic]);
        let titles = [
            format!("{topic} [{}]:", label_of(VERSION_1)),
            format!("{topic} [{}]:", label_of(VERSION_2)),
        ];

        until(&mut measure, &mut versions, |seen| titles.iter().all(|title| has(seen, title)));

        let text = measure.seen.join("\n");
        println!("{text}");
        for title in &titles {
            assert!(has(&measure.seen, title), "{verb}: {text}");
        }
        let figure = if verb == "hz" { "average rate" } else { "average:" };
        assert!(has(&measure.seen, figure), "{verb}: {text}");
    }
}

fn topic_pub(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_hypha"))
        .arg("topic")
        .arg("pub")
        .args(args)
        .output()
        .expect("pub")
}

/// `pub` takes the type and definition from the topic's stream (#413): no `--type`, no
/// message path. The message is TOML; the echo decodes what it sent.
#[test]
fn pub_sends_a_toml_message_of_the_type_of_the_topics_stream() {
    let (bus, topic) = setup("ts_pub");
    let _versions = Versions::publish_first(&bus, &topic);
    let mut echo = spawn(&["echo", &topic, "--count", "1"]);
    // One send is enough: a one-shot is latched and held, so an echo still starting gets it.
    let sent = topic_pub(&[&topic, "value = 42", "--wait", "5"]);
    assert!(sent.status.success(), "{}", String::from_utf8_lossy(&sent.stderr));
    let received = hypha_testkit::wait_until(LIMIT, || {
        echo.collect();
        has(&echo.seen, "value: 42") || echo.exited()
    });
    assert!(received, "the echo saw nothing: {:?} // {}", echo.seen, echo.errors());
    echo.collect();
    assert!(has(&echo.seen, "value: 42"), "{:?} // {}", echo.seen, echo.errors());

    let template = topic_pub(&[&topic]);
    assert!(template.status.success());
    assert_eq!(String::from_utf8_lossy(&template.stdout), "value = 0\n");
    let wrong = topic_pub(&[&topic, "nope = 1"]);
    assert_eq!(wrong.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("has no field 'nope'"));
}

/// A message that grows (a string) lives in a segment of the publisher: a one-shot that exited
/// at once lost it to a subscriber that had not mapped it yet ("Lost chunk"). It is held
/// instead (#413).
#[test]
fn pub_delivers_a_growable_message_to_a_subscriber_already_there() {
    let (_bus, topic) = setup("ts_pub_grow");
    let paths = concat!(env!("CARGO_MANIFEST_DIR"), "/../../crates/hypha_msgs/msg");
    let mut echo = spawn(&["echo", &topic, "--count", "1"]);
    let sent =
        topic_pub(&[&topic, "--type", "std_msgs/String", "--msg-path", paths, "data = 'hi'"]);
    assert!(sent.status.success(), "{}", String::from_utf8_lossy(&sent.stderr));
    let received = hypha_testkit::wait_until(LIMIT, || {
        echo.collect();
        has(&echo.seen, "data: ") || echo.exited()
    });
    assert!(received, "the echo saw nothing: {:?} // {}", echo.seen, echo.errors());
}

/// Two streams of the topic name two definitions: `pub` refuses and names both.
#[test]
fn pub_refuses_a_topic_whose_streams_disagree() {
    let (bus, topic) = setup("ts_pub_two");
    let mut versions = Versions::publish_first(&bus, &topic);
    versions.join_second(&bus);
    let refused = topic_pub(&[&topic, "value = 1"]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{stderr}");
    for version in [VERSION_1, VERSION_2] {
        assert!(stderr.contains(&md5_of(version)), "{stderr}");
    }
}
