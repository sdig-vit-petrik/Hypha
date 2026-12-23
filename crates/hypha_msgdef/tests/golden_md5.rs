//! Every message in the repository keeps its golden MD5 (`fixtures/golden_md5.txt`), and
//! every service its own (`fixtures/golden_srv_md5.txt`).
#![cfg(test)]

use std::fs;
use std::path::{Path, PathBuf};

use hypha_msgdef::parse::{parse_message, parse_service};
use hypha_msgdef::resolve::{SpecSet, message_identity, service_identity};
use hypha_msgdef::spec::TypeName;

fn collect_files(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).expect("message directory is readable");
    for entry in entries {
        let path = entry.expect("directory entry is readable").path();
        if path.is_dir() {
            collect_files(&path, extension, out);
        } else if path.extension().is_some_and(|ext| ext == extension) {
            out.push(path);
        }
    }
}

/// The name and the text of every `<package>/<Type>.<extension>` of `hypha_msgs`.
fn definitions(extension: &str) -> Vec<(TypeName, String)> {
    let mut files = Vec::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../hypha_msgs/msg");
    collect_files(&root, extension, &mut files);
    let named = |file: &PathBuf| {
        let package = file.parent()?.file_name()?.to_str()?;
        let type_name = TypeName::new(package, file.file_stem()?.to_str()?);
        Some((type_name, fs::read_to_string(file).ok()?))
    };
    files.iter().map(|file| named(file).expect("a readable `package/Type` file")).collect()
}

fn message_specs() -> SpecSet {
    let mut specs = SpecSet::new();
    for (type_name, text) in definitions("msg") {
        specs.insert(parse_message(type_name, &text).expect("message parses"));
    }
    specs
}

fn assert_golden(mut actual: Vec<String>, fixture: &str) {
    actual.sort();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(fixture);
    let golden = fs::read_to_string(path).expect("golden fixture is readable");
    assert_eq!(actual, golden.lines().collect::<Vec<_>>());
}

#[test]
fn every_repository_message_keeps_its_md5() {
    let specs = message_specs();
    let identity = |name: &TypeName| message_identity(&specs, name).expect("identity resolves");
    let line = |name: &TypeName| format!("{} {}", name.full(), identity(name));
    assert_golden(specs.values().map(|spec| line(&spec.type_name)).collect(), "golden_md5.txt");
}

/// The services are the standard ones of ROS 1: each golden value is the MD5 that ROS 1's
/// `genmsg` computes for the same `.srv` (the ones of `crates/hypha_msgs/upstream` unchanged),
/// not only the one this generator printed. A change of a `.srv` or of the rules moves it.
#[test]
fn every_repository_service_keeps_its_md5() {
    let mut specs = message_specs();
    let mut lines = Vec::new();
    for (type_name, text) in definitions("srv") {
        let service = parse_service(type_name, &text).expect("service parses");
        specs.insert(service.request.clone());
        specs.insert(service.response.clone());
        let identity = service_identity(&specs, &service).expect("identity resolves");
        lines.push(format!("{} {}", service.type_name.full(), identity.service));
    }
    assert_golden(lines, "golden_srv_md5.txt");
}
