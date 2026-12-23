//! What the engine wrote to a file sink, read back.
#![cfg(test)]

mod support;

use hypha_log::{Level, LogFiles, commit, prepare, register_module, write};
use std::io::ErrorKind;
use std::path::Path;
use support::{TestResult, in_own_process, log_table, parameter_file, temp_dir};

fn files(source: &str, dir: &Path) -> Result<Option<LogFiles>, Box<dyn std::error::Error>> {
    Ok(LogFiles::of(&log_table(source)?, &parameter_file(dir))?)
}

#[test]
fn the_enabled_sink_with_the_lowest_level_is_read() -> TestResult {
    let dir = Path::new("/node");
    let main = "[log]\n[log.sink.main]\npath = 'main.log'\n";
    for (more, name) in [
        ("", Some("/node/main.log")),
        ("[log.sink.all]\npath = 'all.log'\nlevel = 'debug'\n", Some("/node/all.log")),
        (
            "[log.sink.all]\npath = 'all.log'\nlevel = 'debug'\nenabled = false\n",
            Some("/node/main.log"),
        ),
        ("[log.sink.few]\npath = '/var/few.log'\nlevel = 'error'\n", Some("/node/main.log")),
    ] {
        let found = files(&format!("{main}{more}"), dir)?;
        assert_eq!(found.as_ref().map(LogFiles::path), name.map(Path::new), "{more}");
    }
    assert_eq!(files("[log]\nlevel = 'info'\n", dir)?, None, "the console alone");
    assert_eq!(files("[log.sink.a]\npath = 'a'\nlevel = 'off'\n", dir)?, None);
    assert!(files("[log.sink.a]\nlevel = 'info'\n", dir).is_err(), "a sink without a path");
    Ok(())
}

#[test]
#[cfg_attr(miri, ignore = "a scale test: a megabyte file takes Miri up to ten minutes")]
fn entries_are_read_over_a_roll() -> TestResult {
    in_own_process("entries_are_read_over_a_roll", entries_are_read_over_a_roll_body)
}

fn entries_are_read_over_a_roll_body() -> TestResult {
    let dir = temp_dir("read_back")?;
    let source = "[log]\nconsole = false\n[log.sink.a]\npath = 'out.log'\nrotation_mb = 1\n";
    commit(prepare(&log_table(source)?, &parameter_file(&dir))?)?;
    let files = files(source, &dir)?.ok_or("no sink")?;
    assert!(files.newest(9, |_| true)?.is_empty(), "the engine made the file");

    let module = register_module("unit")?;
    write(module, Level::Error, b"the oldest");
    let texts = |most: usize, least: Level| {
        let entries = files.newest(most, |entry| entry.level >= least)?;
        Ok::<_, std::io::Error>(entries.into_iter().map(|e| e.text).collect::<Vec<_>>())
    };
    assert_eq!(texts(9, Level::Error)?, ["the oldest"]);
    for number in 0..5 {
        write(module, Level::Info, format!("line {number}\nmore").as_bytes());
    }
    assert_eq!(texts(2, Level::Info)?, ["line 3\nmore", "line 4\nmore"]);

    // The last of 64 entries of 16 KiB passes the MiB: the file rolls, and none has its name
    // until the next line.
    for _ in 0..64 {
        write(module, Level::Info, &[b'x'; 16 * 1024]);
    }
    assert!(dir.join("out.log.1").exists() && !dir.join("out.log").exists());
    assert_eq!(texts(9, Level::Error)?, [""; 0], "it is more than a MiB back");
    write(module, Level::Warn, b"after the roll");
    let both = texts(200, Level::Info)?;
    assert_eq!(both.last().map(String::as_str), Some("after the roll"));
    assert_eq!(both.len(), 64, "the rolled file too, but for the entry cut by the bound");
    std::fs::remove_file(dir.join("out.log.1"))?;
    assert_eq!(texts(200, Level::Info)?, ["after the roll"]);
    Ok(())
}

#[test]
fn a_place_stays_when_the_file_rolls_and_a_missing_file_is_an_error() -> TestResult {
    let dir = temp_dir("read_place")?;
    let files = files("[log.sink.a]\npath = 'out.log'\nrotation_count = 2\n", &dir)?;
    let files = files.ok_or("no sink")?;
    let newest = || files.newest(9, |_| true);
    assert_eq!(newest().map_err(|error| error.kind()), Err(ErrorKind::NotFound));

    let line = |text: &str| format!("[2026-10-06T12:00:05.123Z] [INFO] [m] {text}\n");
    let (current, rolled) = (dir.join("out.log"), dir.join("out.log.1"));
    std::fs::write(&current, line("one") + &line("two"))?;
    let before = newest()?;
    std::fs::rename(&current, &rolled)?;
    assert_eq!(newest()?, before, "no file has the name of the sink until the next line");
    std::fs::write(&current, line("three"))?;
    let after = newest()?;
    assert_eq!(after.get(..2), Some(before.as_slice()));
    assert_eq!(after.last().map(|entry| entry.text.as_str()), Some("three"));

    // A roll between two opens gives the same file under its next name.
    std::fs::hard_link(&rolled, dir.join("out.log.2"))?;
    assert_eq!(newest()?, after);

    std::fs::remove_file(&current)?;
    std::fs::create_dir(&current)?;
    assert_eq!(newest().map_err(|error| error.kind()), Err(ErrorKind::InvalidInput));
    Ok(())
}
