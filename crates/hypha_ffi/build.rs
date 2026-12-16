//! Link metadata for the shared library (a soname without a directory, so an installed copy is
//! found through the loader's search path), and the C++ half of the `cxx` bridge.

use std::path::{Path, PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let revision_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../abi.revision");
    println!("cargo:rerun-if-changed={}", revision_path.display());
    let revision_text = std::fs::read_to_string(&revision_path)?;
    let revision = revision_text.trim().parse::<u32>()?;
    let out_dir = PathBuf::from(std::env::var("OUT_DIR")?);
    std::fs::write(
        out_dir.join("abi_revision.rs"),
        format!("const ABI_REVISION: u32 = {revision};\n"),
    )?;
    export_bridge(&out_dir)?;
    #[cfg(target_os = "linux")]
    println!("cargo:rustc-cdylib-link-arg=-Wl,-soname,libhypha_ffi.so.{revision}");
    #[cfg(target_os = "macos")]
    println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/libhypha_ffi.{revision}.dylib");
    Ok(())
}

/// The C++ half of the bridge (`src/bridge.rs`) belongs to the C++ consumer: the library's
/// linker exports no C++ symbol. `cxx_build::bridge` generates the header and the source. This
/// copies them to `<profile directory>/hypha_bridge/<feature set>/`, with the source of the
/// `rust::` runtime and `bridge_id.h`, the id of the build, for `CMake` to compile and install.
///
/// The directory belongs to one feature set. The directory that `cxx-build` exports
/// (`<target>/cxxbridge/`) is shared: it holds the files of the build script that ran last, so
/// a build without `replay` would leave its header there for the default build.
fn export_bridge(out_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=src/bridge.rs");
    // The returned compiler job is dropped: nothing compiles the generated source here.
    drop(cxx_build::bridge("src/bridge.rs"));
    let generated = out_dir.join("cxxbridge");
    let header = std::fs::read(generated.join("include/hypha_ffi/src/bridge.rs.h"))?;
    let source = std::fs::read(generated.join("sources/hypha_ffi/src/bridge.rs.cc"))?;

    // The id of the build: the SDK holds it from its header and the library from here, so a
    // library that does not come from the build of the SDK is refused (`hypha/backend/abi.h`).
    let id = fnv1a(fnv1a(FNV_OFFSET, &header), &source);
    let digits = format!("{id:016x}");
    let groups: Vec<_> =
        digits.as_bytes().chunks(4).map(|chunk| String::from_utf8_lossy(chunk)).collect();
    std::fs::write(
        out_dir.join("bridge_id.rs"),
        format!("const BRIDGE_ID: u64 = 0x{};\n", groups.join("_")),
    )?;

    let cxx_header = std::env::var("DEP_CXXBRIDGE1_HEADER")?;
    let runtime = Path::new(&cxx_header)
        .parent()
        .and_then(Path::parent)
        .map(|root| root.join("src/cxx.cc"))
        .ok_or("the cxx crate published no header path")?;
    // `OUT_DIR` is `<profile directory>/build/<package>-<hash>/out`.
    let export = out_dir
        .ancestors()
        .nth(3)
        .ok_or("OUT_DIR is not inside a profile directory of cargo")?
        .join("hypha_bridge")
        .join(feature_set());
    write_file(&export.join("include/hypha/bridge.rs.h"), &header)?;
    write_file(
        &export.join("include/hypha/bridge_id.h"),
        format!("#pragma once\n\n#define HYPHA_BRIDGE_ID {id:#018x}ULL\n").as_bytes(),
    )?;
    write_file(&export.join("src/bridge.rs.cc"), &source)?;
    write_file(
        &export.join("src/cxx_runtime.cc"),
        format!("#include \"{}\"\n", runtime.display()).as_bytes(),
    )?;
    Ok(())
}

/// The name of this build's feature set: its features in order, joined by `-`, or `none`. The
/// root `CMakeLists.txt` spells the same name (`HYPHA_FFI_FEATURE_SET`).
fn feature_set() -> String {
    let mut features: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| Some(name.to_str()?.strip_prefix("CARGO_FEATURE_")?.to_lowercase()))
        .filter(|feature| feature != "default")
        .collect();
    features.sort_unstable();
    if features.is_empty() { "none".to_owned() } else { features.join("-") }
}

/// Write `bytes` to `path`, with its directories. A file that already holds them keeps its
/// time, so the C++ build compiles the glue again only when the bridge changed.
fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if std::fs::read(path).is_ok_and(|held| held == bytes) {
        return Ok(());
    }
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    std::fs::write(path, bytes)
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// FNV-1a, 64 bit, continued from `state` over `bytes`.
fn fnv1a(state: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(state, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME))
}
