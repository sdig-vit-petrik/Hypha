use super::*;
use crate::parameters::tests::Process;

/// The line of an entry at `level`, of the module `module`.
pub(crate) fn line(level: &str, module: &str, text: &str) -> String {
    format!("[2026-10-06T12:00:05.123Z] [{level}] [{module}] {text}\n")
}

/// The files of `process`, whose parameter file holds `text`.
pub(crate) fn files(process: &Process, text: &str) -> Result<LogFiles, NoLogs> {
    files_of(&process.0, process.write("node.toml", text).read().as_ref())
}

const SINK: &str = "[log.sink.main]\npath = 'node.log'\n";

#[test]
fn the_log_file_comes_from_the_parameters_the_node_loads() {
    let process = Process::new("log", "node.toml\0", b"HYPHA_TEST_SOVD_LOG=left\0");
    let work = process.0.join("work");
    let path = |text: &str| files(&process, text).map(|files| files.path().to_owned());
    assert_eq!(path(SINK), Ok(work.join("node.log")));
    let named = "[log.sink.main]\npath = '${HYPHA_TEST_SOVD_LOG}.log'\n";
    assert_eq!(path(named), Ok(work.join("left.log")));
    for text in ["", "[log]\nlevel = 'info'\n", "[log.sink.main]\npath = 'a'\nenabled = false\n"] {
        assert_eq!(path(text), Err(NoLogs::NoFile), "{text}");
    }
    let refused = path("[log]\nlevel = 'loud'\n").unwrap_err().to_string();
    assert!(refused.contains("unknown level"), "{refused}");
    let away = path("[log.sink.main]\npath = 'none/node.log'\n");
    assert_eq!(away, Err(NoLogs::AnotherDirectory(work.join("none"))));
    let unknown = path("rate = \n").unwrap_err();
    assert!(matches!(unknown, NoLogs::NoParameters(NoParameters::Load(_))), "{unknown}");
}

/// A container shares the parameter file with the host, but has a log directory of its own.
#[test]
fn a_directory_that_the_node_sees_otherwise_is_not_read() {
    let process = Process::new("log_root", "node.toml\0", b"");
    let text = "[log.sink.main]\npath = 'log/node.log'\n";
    std::fs::create_dir(process.0.join("work/log")).unwrap();
    assert!(files(&process, text).is_ok());

    let work = process.0.join("work");
    let (root, inside) = (process.0.join("root"), process.0.join("other"));
    let inside_work = inside.join(work.strip_prefix("/").unwrap());
    std::fs::create_dir_all(inside_work.join("log")).unwrap();
    std::fs::hard_link(work.join("node.toml"), inside_work.join("node.toml")).unwrap();
    std::fs::remove_file(&root).unwrap();
    std::os::unix::fs::symlink(&inside, &root).unwrap();
    let parameters = process.read();
    assert!(parameters.is_ok(), "{parameters:?}");
    let refused = files_of(&process.0, parameters.as_ref());
    assert_eq!(refused, Err(NoLogs::AnotherDirectory(work.join("log"))));
}

#[test]
fn the_log_of_a_dead_node_stays_known() {
    let process = Process::new("log_dead", "node.toml\0", b"");
    let files = files(&process, SINK).unwrap();
    let mut known = KnownLogs::default();
    let mut followed = |online: bool, logs: Result<LogFiles, NoLogs>| {
        let mut app = App { online, logs, ..App::remembered("gnss".into()) };
        known.follow(&mut app);
        app.logs
    };
    let dead = || Err(NoLogs::NotRunning);
    assert_eq!(followed(false, dead()), dead(), "never seen");
    assert_eq!(followed(true, Ok(files.clone())), Ok(files.clone()));
    assert_eq!(followed(false, dead()), Ok(files.clone()));
    assert_eq!(followed(false, dead()), Ok(files), "and at the next tick");
    // It runs again and logs to the console alone: the old file is not its log.
    assert_eq!(followed(true, Err(NoLogs::NoFile)), Err(NoLogs::NoFile));
    assert_eq!(followed(false, dead()), dead());
}

#[test]
fn a_list_holds_the_newest_entries_that_are_asked_for() {
    let process = Process::new("log_list", "node.toml\0", b"");
    let files = files(&process, SINK).unwrap();
    let ask = |severity: Option<&str>, context: &str| {
        list("gnss", &files, &Query::new(severity, context.to_owned()).unwrap())
    };
    let missing = ask(None, "").unwrap_err();
    assert!(matches!(missing, RequestError::NoResource(_)), "{missing:?}");

    let lines = [
        line("TRACE", "gnss/port", "t"),
        line("DEBUG", "gnss/port", "d"),
        line("INFO", "hypha", "i"),
        line("WARN", "gnss/port", "two\nlines"),
        line("ERROR", "hypha", "e"),
        line("FATAL", "hypha", "f"),
    ];
    std::fs::write(files.path(), lines.concat()).unwrap();
    let severities = |severity, context: &str| {
        let answer = ask(severity, context).unwrap().to_string();
        let found = answer.split(r#""severity":""#).skip(1);
        found.map(|rest| rest.split('"').next().unwrap().to_owned()).collect::<Vec<_>>()
    };
    let all = ["debug", "debug", "info", "warning", "error", "fatal"];
    assert_eq!(severities(None, ""), all);
    assert_eq!(severities(Some("debug"), "gnss"), all, "the name of the node");
    assert_eq!(severities(None, "/port"), ["debug", "debug", "warning"], "a module");
    for (severity, count) in [("info", 4), ("warning", 3), ("error", 2), ("fatal", 1)] {
        assert_eq!(severities(Some(severity), ""), all[all.len() - count..], "{severity}");
    }
    let warning = ask(Some("warning"), "port").unwrap().to_string();
    assert!(warning.contains(r#""message":"two\nlines""#), "{warning}");
    assert!(warning.contains(r#""context":{"node":"gnss","function":"gnss/port"}"#), "{warning}");
    assert!(warning.contains(r#""timestamp":"2026-10-06T12:00:05.123Z""#), "{warning}");

    std::fs::write(files.path(), line("INFO", "m", "x").repeat(MAX_ENTRIES + 1)).unwrap();
    assert_eq!(severities(None, "").len(), MAX_ENTRIES);
    let refused = Query::new(Some("loud"), String::new()).unwrap_err();
    assert_eq!(refused.answer().0, 400);
}
