//! Link metadata for the C ABI shared library: a soname without a directory, so an
//! installed copy is found through the loader's search path.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let revision_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../abi.revision");
    println!("cargo:rerun-if-changed={}", revision_path.display());
    let revision_text = std::fs::read_to_string(&revision_path)?;
    let revision = revision_text.trim().parse::<u32>()?;
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    std::fs::write(
        out_dir.join("abi_revision.rs"),
        format!("const ABI_REVISION: u32 = {revision};\n"),
    )?;
    #[cfg(feature = "cxx-trial")]
    export_cxx_glue()?;
    #[cfg(target_os = "linux")]
    println!("cargo:rustc-cdylib-link-arg=-Wl,-soname,libhypha_ffi.so.{revision}");
    #[cfg(target_os = "macos")]
    println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/libhypha_ffi.{revision}.dylib");
    Ok(())
}

/// The C++ half of the trial bridge (#936) belongs to the C++ consumer: the library's linker
/// exports no C++ symbol. `cxx_build::bridge` writes the generated header and source and
/// exports them to `<target>/cxxbridge/`; this adds the source of the `rust::` runtime there,
/// as `rust/cxx_runtime.cc`, for `CMake` to compile with them.
#[cfg(feature = "cxx-trial")]
fn export_cxx_glue() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=src/cxx_trial.rs");
    // The returned compiler job is dropped: nothing compiles the generated source here.
    drop(cxx_build::bridge("src/cxx_trial.rs"));
    let header = std::path::PathBuf::from(std::env::var("DEP_CXXBRIDGE1_HEADER")?);
    let runtime =
        header.parent().and_then(std::path::Path::parent).map(|root| root.join("src/cxx.cc"));
    let runtime = runtime.ok_or("the cxx crate published no header path")?;
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let exported = out_dir
        .ancestors()
        .skip(1)
        .map(|dir| dir.join("cxxbridge"))
        .find(|dir| dir.is_dir())
        .ok_or("cxx-build exported nothing")?;
    std::fs::create_dir_all(exported.join("rust"))?;
    std::fs::write(
        exported.join("rust/cxx_runtime.cc"),
        format!("#include \"{}\"\n", runtime.display()),
    )?;
    Ok(())
}
