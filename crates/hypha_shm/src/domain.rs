//! The domain of the process: its name, its directory, and the checks of its first use.
//!
//! `HYPHA_DOMAIN` names the domain, read once. Unset, the process is in the domain
//! without a name. The domain `d` lives in `<root>/hypha-d/`, the one without a name in
//! `<root>/hypha/`, where `<root>` is `/dev/shm` on Linux and `/tmp` on macOS. `HYPHA_BOUNDED_MEMORY=1` refuses growable publishers.

use std::ffi::OsString;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use hypha_core::port::PortError;

pub use hypha_core::port::qos::MAX_BORROWED_SAMPLES;

/// The environment variable that names the domain.
pub const DOMAIN_VARIABLE: &str = "HYPHA_DOMAIN";

/// The environment variable that marks a bounded deployment.
pub const BOUNDED_MEMORY_VARIABLE: &str = "HYPHA_BOUNDED_MEMORY";

/// The longest domain name.
pub const MAX_DOMAIN_LENGTH: usize = 32;

/// The directory that holds every domain: the memory file system of Linux. macOS has none,
/// so a domain there is files of `/tmp`, which every user and sandbox of the host shares.
#[cfg(target_os = "linux")]
pub const SHARED_MEMORY_ROOT: &str = "/dev/shm";

/// The directory that holds every domain.
#[cfg(target_os = "macos")]
pub const SHARED_MEMORY_ROOT: &str = "/tmp";

/// The name of the directory of the domain without a name, and the start of every other.
pub(crate) const DIRECTORY_STEM: &str = "hypha";

/// True for a domain name: `[a-z][a-z0-9_]*`, at most [`MAX_DOMAIN_LENGTH`] long.
#[must_use]
pub fn is_domain_name(name: &str) -> bool {
    hypha_core::port::is_identifier(name, MAX_DOMAIN_LENGTH)
}

/// The directory of `domain` under `root`.
pub(crate) fn directory_of(root: &Path, domain: &str) -> PathBuf {
    if domain.is_empty() {
        root.join(DIRECTORY_STEM)
    } else {
        root.join(format!("{DIRECTORY_STEM}-{domain}"))
    }
}

/// The domain a directory name names: `Some("")` for the domain without a name.
#[must_use]
pub(crate) fn domain_of_directory(name: &str) -> Option<&str> {
    if name == DIRECTORY_STEM {
        return Some("");
    }
    let domain = name.strip_prefix(DIRECTORY_STEM)?.strip_prefix('-')?;
    is_domain_name(domain).then_some(domain)
}

struct Domain {
    name: String,
    directory: PathBuf,
    bounded_memory: bool,
}

static DOMAIN: OnceLock<Result<Domain, (PortError, String)>> = OnceLock::new();

fn parse_domain(variable: Option<OsString>) -> Result<String, String> {
    let Some(raw) = variable else {
        return Ok(String::new());
    };
    let Some(domain) = raw.to_str() else {
        return Err(format!(
            "{DOMAIN_VARIABLE}='{}' is not UTF-8 text, so it is not a domain name",
            raw.display()
        ));
    };
    if !is_domain_name(domain) {
        return Err(format!(
            "{DOMAIN_VARIABLE}='{domain}' is not a domain name: use [a-z][a-z0-9_], at most \
             {MAX_DOMAIN_LENGTH} characters"
        ));
    }
    Ok(domain.to_owned())
}

fn parse_bounded_memory(variable: Option<OsString>) -> Result<bool, String> {
    let Some(raw) = variable else {
        return Ok(false);
    };
    match raw.to_str() {
        Some("1") => Ok(true),
        Some("0") => Ok(false),
        _ => Err(format!(
            "{BOUNDED_MEMORY_VARIABLE}='{}' is not a setting: use 1 (bounded deployment) or 0",
            raw.display()
        )),
    }
}

/// Create the domain directory if needed, and refuse one this process may not share: one
/// owned by another user or group, open to a group or others, or not a directory.
pub(crate) fn prepare_directory(directory: &Path) -> Result<(), String> {
    match std::fs::DirBuilder::new().mode(0o700).create(directory) {
        Ok(()) => {}
        Err(cause) if cause.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(cause) => {
            return Err(format!(
                "hypha: cannot create the domain directory {}: {cause}",
                directory.display()
            ));
        }
    }
    let metadata = std::fs::symlink_metadata(directory)
        .map_err(|cause| format!("hypha: cannot read {}: {cause}", directory.display()))?;
    if !metadata.is_dir() {
        return Err(format!("hypha: {} is not a directory; remove it", directory.display()));
    }
    let (uid, gid) = hypha_sys::shm::effective_ids();
    // A BSD file system gives a new directory the group of its parent (`/tmp`: wheel), so on
    // macOS the owner alone says whose directory it is; mode 0700 keeps every group out.
    let group_differs = cfg!(not(target_os = "macos")) && metadata.gid() != gid;
    if metadata.uid() != uid || group_differs {
        return Err(format!(
            "hypha: the domain directory {} belongs to uid {} gid {}, not to this process's uid {uid} \
             gid {gid}: every process of a domain runs as the same numeric user and group (a container \
             too, which shares {SHARED_MEMORY_ROOT})",
            directory.display(),
            metadata.uid(),
            metadata.gid()
        ));
    }
    // A mode set at creation (0700) is cut by the umask only to a narrower one, so a group or
    // other bit is another's `chmod`, or a directory made by another program.
    if metadata.mode() & 0o077 != 0 {
        return Err(format!(
            "hypha: the domain directory {} has mode {:o}: it must allow its owner alone (0700); \
             run `chmod 700 {}`",
            directory.display(),
            metadata.mode() & 0o7777,
            directory.display()
        ));
    }
    for sub in ["nodes", "streams", "waitsets", "schemas"] {
        let path = directory.join(sub);
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => {}
            Err(cause) if cause.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(cause) => return Err(format!("hypha: cannot create {}: {cause}", path.display())),
        }
    }
    Ok(())
}

fn domain_state() -> Result<&'static Domain, PortError> {
    let state = DOMAIN.get_or_init(|| {
        let name = parse_domain(std::env::var_os(DOMAIN_VARIABLE))
            .map_err(|message| (PortError::InvalidDomain, format!("hypha: {message}")))?;
        let bounded_memory = parse_bounded_memory(std::env::var_os(BOUNDED_MEMORY_VARIABLE))
            .map_err(|message| (PortError::InvalidArgument, format!("hypha: {message}")))?;
        let directory = directory_of(Path::new(SHARED_MEMORY_ROOT), &name);
        prepare_directory(&directory).map_err(|message| (PortError::InvalidState, message))?;
        Ok(Domain { name, directory, bounded_memory })
    });
    state.as_ref().map_err(|(error, message)| {
        log::error!(target: "hypha/transport", "{message}");
        *error
    })
}

/// The domain of this process; `""` for the domain without a name.
///
/// # Errors
/// [`PortError::InvalidDomain`] for a `HYPHA_DOMAIN` that names none,
/// [`PortError::InvalidState`] for a domain directory this process may not use.
pub fn domain() -> Result<&'static str, PortError> {
    domain_state().map(|domain| domain.name.as_str())
}

/// The directory of the domain of this process.
///
/// # Errors
/// As [`domain`].
pub fn directory() -> Result<&'static Path, PortError> {
    domain_state().map(|domain| domain.directory.as_path())
}

/// True in a bounded deployment (`HYPHA_BOUNDED_MEMORY=1`).
///
/// # Errors
/// As [`domain`], and [`PortError::InvalidArgument`] for a setting other than 0 or 1.
pub fn bounded_memory() -> Result<bool, PortError> {
    domain_state().map(|domain| domain.bounded_memory)
}

/// The rounds of a storm test: `default`, or `HYPHA_STRESS_ROUNDS`. It is here because this
/// module reads the environment of the crate.
#[cfg(test)]
pub(crate) fn stress_rounds(default: u64) -> u64 {
    std::env::var("HYPHA_STRESS_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(default)
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failed setup is a test failure")]
mod tests {
    use std::path::Path;

    use super::{
        directory_of, domain_of_directory, parse_bounded_memory, parse_domain, prepare_directory,
    };

    #[test]
    fn a_domain_has_its_own_directory_and_no_name_begins_another() {
        let root = Path::new("/shared");
        assert_eq!(directory_of(root, ""), Path::new("/shared/hypha"));
        assert_eq!(directory_of(root, "t_1"), Path::new("/shared/hypha-t_1"));
        for domain in ["", "t", "t_1", "robot"] {
            let directory = directory_of(root, domain);
            let name = directory.file_name().and_then(|name| name.to_str()).expect("name");
            assert_eq!(domain_of_directory(name), Some(domain));
        }
        for foreign in ["hyphax", "hypha-", "hypha-Bad", "other_x", "hypha_t"] {
            assert_eq!(domain_of_directory(foreign), None, "{foreign}");
        }
    }

    #[test]
    fn the_settings_are_read_strictly() {
        assert_eq!(parse_domain(None), Ok(String::new()));
        assert_eq!(parse_domain(Some("robot_1".into())), Ok("robot_1".to_owned()));
        assert!(parse_domain(Some("Robot".into())).is_err());
        assert_eq!(parse_bounded_memory(None), Ok(false));
        assert_eq!(parse_bounded_memory(Some("1".into())), Ok(true));
        assert_eq!(parse_bounded_memory(Some("0".into())), Ok(false));
        for refused in ["", "true", "2", " 1"] {
            assert!(parse_bounded_memory(Some(refused.into())).is_err(), "{refused}");
        }
    }

    fn scratch(label: &str) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("hypha_shm_domain_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create");
        directory
    }

    /// A domain directory this process cannot create, or may not share, is refused with a
    /// message that names it; a good one gets its four sub-directories.
    #[test]
    fn a_domain_directory_that_cannot_be_used_is_refused_with_its_name() {
        let root = scratch("prepare");
        let good = root.join("good");
        assert_eq!(prepare_directory(&good), Ok(()));
        assert_eq!(prepare_directory(&good), Ok(()), "a second start finds it ready");
        for sub in ["nodes", "streams", "waitsets", "schemas"] {
            assert!(good.join(sub).is_dir(), "{sub}");
        }

        let orphan = root.join("missing").join("domain");
        let refused = prepare_directory(&orphan).expect_err("no parent");
        assert!(
            refused.contains(&format!("cannot create the domain directory {}", orphan.display()))
        );

        let file = root.join("file");
        std::fs::write(&file, b"x").expect("write");
        let refused = prepare_directory(&file).expect_err("a file");
        assert_eq!(refused, format!("hypha: {} is not a directory; remove it", file.display()));

        // A directory of another user: root's `/` for a user, a chowned one for root.
        let (uid, _) = hypha_sys::shm::effective_ids();
        let foreign = if uid == 0 {
            let owned = root.join("foreign");
            std::fs::create_dir_all(&owned).expect("create");
            std::os::unix::fs::chown(&owned, Some(1), Some(1)).expect("chown");
            owned
        } else {
            std::path::PathBuf::from("/")
        };
        let refused = prepare_directory(&foreign).expect_err("another user's directory");
        assert!(refused.contains("belongs to uid"), "{refused}");
        assert!(refused.contains(&foreign.display().to_string()), "{refused}");
        std::fs::remove_dir_all(root).expect("remove");
    }

    /// An existing domain directory with a group or other permission bit is refused with the
    /// message of a foreign owner; mode 0700 passes.
    #[test]
    fn a_domain_directory_open_to_a_group_or_others_is_refused() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = scratch("modes");
        let directory = root.join("domain");
        for (mode, refused) in
            [(0o700, false), (0o750, true), (0o770, true), (0o705, true), (0o701, true)]
        {
            std::fs::create_dir_all(&directory).expect("create");
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(mode))
                .expect("chmod");
            let result = prepare_directory(&directory);
            if refused {
                let message = result.expect_err(&format!("{mode:o}"));
                assert!(message.contains("has mode"), "{mode:o}: {message}");
                assert!(message.contains(&directory.display().to_string()), "{message}");
            } else {
                assert_eq!(result, Ok(()), "{mode:o}");
            }
            std::fs::remove_dir_all(&directory).expect("remove");
        }
        std::fs::remove_dir_all(root).expect("remove");
    }

    /// A sub-directory that cannot be created fails the domain's first use with the path.
    /// The domain directory is as long as a path may be, so `<directory>/nodes` is too long.
    #[test]
    fn a_sub_directory_the_system_refuses_fails_the_domain_with_its_path() {
        // Resolved: a symlink in the path (`/var` on macOS) would lengthen it for the system.
        let root = std::fs::canonicalize(scratch("long")).expect("a resolved root");
        let mut deep = root.clone();
        // The longest path of the system, less room for "/nodes" to be too long.
        let longest: usize = if cfg!(target_os = "macos") { 1018 } else { 4090 };
        while deep.as_os_str().len() + 201 < longest {
            deep.push("d".repeat(200));
        }
        let rest = longest.saturating_sub(deep.as_os_str().len() + 1);
        deep.push("e".repeat(rest));
        std::fs::create_dir_all(&deep).expect("a directory of the longest path");
        std::fs::set_permissions(&deep, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .expect("a private domain directory");
        let refused = prepare_directory(&deep).expect_err("its sub-directories are too long");
        assert!(refused.starts_with("hypha: cannot create "), "{refused}");
        assert!(refused.contains("nodes"), "{refused}");
        std::fs::remove_dir_all(root).expect("remove");
    }
}
