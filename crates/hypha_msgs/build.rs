//! Build script for `hypha_msgs`: generates Rust modules for every `.msg` and `.srv` in `msg/`.

use std::env;
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use hypha_msgdef::parse::{parse_message, parse_service};
use hypha_msgdef::resolve::{SpecSet, message_identity, service_identity};
use hypha_msgdef::spec::{ServiceSpec, TypeName};
use hypha_msggen::naming::camel_to_snake;

struct LoadedMessages {
    specs: SpecSet,
    services: Vec<ServiceSpec>,
    msg_sources: Vec<(String, String)>,
    packages: Vec<String>,
}

fn load_messages(msg_root: &Path) -> Result<LoadedMessages, Box<dyn Error>> {
    let mut specs = SpecSet::new();
    let mut services: Vec<ServiceSpec> = Vec::new();
    let mut msg_sources: Vec<(String, String)> = Vec::new();
    let mut packages = Vec::new();

    for entry in fs::read_dir(msg_root)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let pkg_name = entry.file_name().to_string_lossy().to_string();
        packages.push(pkg_name.clone());

        for msg_entry in fs::read_dir(&path)? {
            let msg_path = msg_entry?.path();
            let extension = msg_path.extension().and_then(|ext| ext.to_str());
            let Some(stem) = msg_path.file_stem() else {
                continue;
            };
            let name = stem.to_string_lossy().to_string();
            let type_name = TypeName::new(&pkg_name, &name);
            match extension {
                Some("msg") => {
                    let content = fs::read_to_string(&msg_path)?;
                    let full_name = type_name.full();
                    let spec = parse_message(type_name, &content)
                        .map_err(|e| format!("parsing {}: {e:?}", msg_path.display()))?;
                    msg_sources.push((full_name, content));
                    specs.insert(spec);
                }
                Some("srv") => {
                    let content = fs::read_to_string(&msg_path)?;
                    let service = parse_service(type_name, &content)
                        .map_err(|e| format!("parsing {}: {e:?}", msg_path.display()))?;
                    specs.insert(service.request.clone());
                    specs.insert(service.response.clone());
                    services.push(service);
                }
                _ => {}
            }
        }
    }
    packages.sort();
    Ok(LoadedMessages { specs, services, msg_sources, packages })
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=msg");

    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let LoadedMessages { specs, services, mut msg_sources, packages } =
        load_messages(&manifest_dir.join("msg"))?;

    let mut lib_generated = String::new();

    for pkg in &packages {
        let pkg_out_dir = out_dir.join(pkg);
        fs::create_dir_all(&pkg_out_dir)?;

        let _ = writeln!(lib_generated, "/// Standard `{pkg}` messages.\npub mod {pkg} {{");

        // The halves of a service are emitted with it, not as messages.
        let is_half = |name: &TypeName| {
            services.iter().any(|service| {
                service.request.type_name == *name || service.response.type_name == *name
            })
        };
        let mut pkg_specs: Vec<_> = specs
            .values()
            .filter(|s| s.type_name.package == *pkg && !is_half(&s.type_name))
            .collect();
        pkg_specs.sort_by(|a, b| a.type_name.name.cmp(&b.type_name.name));

        for spec in pkg_specs {
            let md5 = message_identity(&specs, &spec.type_name)?;
            let rust_source = hypha_msggen::emit_rust::emit_message(spec, &md5);

            let snake_name = camel_to_snake(&spec.type_name.name);
            let out_file = pkg_out_dir.join(format!("{snake_name}.rs"));
            fs::write(&out_file, rust_source)?;

            let _ = writeln!(lib_generated, "    #[path = \"{}\"]", out_file.display());
            let _ = writeln!(lib_generated, "    pub mod {snake_name};");
            let _ = writeln!(lib_generated, "    pub use {snake_name}::{};", spec.type_name.name);
        }

        let mut pkg_services: Vec<_> =
            services.iter().filter(|service| service.type_name.package == *pkg).collect();
        pkg_services.sort_by(|a, b| a.type_name.name.cmp(&b.type_name.name));
        for service in pkg_services {
            let identity = service_identity(&specs, service)?;
            let output = hypha_msggen::emit_rust::emit_service(service, &identity);
            let name = &service.type_name.name;
            let snake_name = camel_to_snake(name);
            let halves = [
                (format!("{snake_name}_request"), output.request),
                (format!("{snake_name}_response"), output.response),
                (snake_name.clone(), output.service),
            ];
            for (module, source) in halves {
                let out_file = pkg_out_dir.join(format!("{module}.rs"));
                fs::write(&out_file, source)?;
                let _ = writeln!(lib_generated, "    #[path = \"{}\"]", out_file.display());
                let _ = writeln!(lib_generated, "    pub mod {module};");
            }
            let _ = writeln!(
                lib_generated,
                "    pub use {snake_name}::{{{name}, {name}Request, {name}Response}};"
            );
        }

        lib_generated.push_str("}\n\n");
    }

    emit_msg_sources(&mut lib_generated, &mut msg_sources);

    let lib_gen_path = out_dir.join("lib_generated.rs");
    fs::write(&lib_gen_path, lib_generated)?;
    Ok(())
}

fn emit_msg_sources(out: &mut String, msg_sources: &mut [(String, String)]) {
    msg_sources.sort_by(|a, b| a.0.cmp(&b.0));
    out.push_str("const MSG_SOURCES: &[(&str, &str)] = &[\n");
    for (name, content) in msg_sources.iter() {
        let _ = writeln!(out, "    ({name:?}, {content:?}),");
    }
    out.push_str(
        "];\n\n\
         /// Raw `.msg` text of a built-in standard message (`std_msgs/Header`, ...).\n\
         #[must_use]\n\
         pub fn msg_source(type_name: &str) -> Option<&'static str> {\n\
             MSG_SOURCES\n\
                 .binary_search_by_key(&type_name, |&(name, _)| name)\n\
                 .ok()\n\
                 .and_then(|idx| MSG_SOURCES.get(idx))\n\
                 .map(|&(_, text)| text)\n\
         }\n",
    );
}
