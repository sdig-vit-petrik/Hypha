//! What a descriptor names, a non-blocking send to a socket, a non-blocking reopen of a
//! file, and the free space of a file system.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;

/// The kind of file a descriptor names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// A socket.
    Socket,
    /// A pipe.
    Fifo,
    /// A terminal or other character device.
    CharacterDevice,
    /// Any other kind: a regular file, a directory, a block device.
    Other,
}

/// The file a descriptor names: equal identities name the same file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileIdentity {
    device: libc::dev_t,
    inode: libc::ino_t,
}

/// What `fstat` reports of a descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStatus {
    /// The file it names.
    pub identity: FileIdentity,
    /// The kind of that file.
    pub kind: FileKind,
}

/// The status of the file `fd` names.
///
/// # Errors
/// The error of `fstat`.
pub fn file_status(fd: BorrowedFd<'_>) -> io::Result<FileStatus> {
    // Zeroed: a field the kernel leaves unwritten, such as a spare one, reads as zero.
    let mut status = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: `fd` is a live descriptor; `status` is writable for one `stat`.
    if unsafe { libc::fstat(fd.as_raw_fd(), status.as_mut_ptr()) } != 0 {
        // COVERAGE: a `BorrowedFd` is open by contract, so `fstat` fails only on a kernel
        // fault such as ENOMEM; the caller then gets that OS error.
        return Err(io::Error::last_os_error());
    }
    // SAFETY: every field is an integer, zeroed above or written by `fstat`.
    let status = unsafe { status.assume_init() };
    let kind = match status.st_mode & libc::S_IFMT {
        libc::S_IFSOCK => FileKind::Socket,
        libc::S_IFIFO => FileKind::Fifo,
        libc::S_IFCHR => FileKind::CharacterDevice,
        _ => FileKind::Other,
    };
    Ok(FileStatus { identity: FileIdentity { device: status.st_dev, inode: status.st_ino }, kind })
}

/// Send `bytes` on the socket `fd` without waiting, and on Linux without `SIGPIPE`.
/// Returns the count of bytes sent. macOS ignores `MSG_DONTWAIT` on a Unix-domain
/// socket: there a full socket blocks.
///
/// # Errors
/// The error of `send`; `WouldBlock` when the socket's buffer is full.
pub fn send_without_waiting(fd: BorrowedFd<'_>, bytes: &[u8]) -> io::Result<usize> {
    #[cfg(target_os = "linux")]
    let flags = libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL;
    #[cfg(not(target_os = "linux"))]
    let flags = libc::MSG_DONTWAIT;
    // SAFETY: `fd` is a live descriptor; `bytes` is readable for its full length.
    let sent = unsafe { libc::send(fd.as_raw_fd(), bytes.as_ptr().cast(), bytes.len(), flags) };
    usize::try_from(sent).map_err(|_| io::Error::last_os_error())
}

/// Open `path` for appending, with `O_NONBLOCK`, closed on exec: a file description of
/// its own, whose flags no other descriptor shares.
///
/// # Errors
/// The error of `open`.
#[cfg(target_os = "linux")]
pub fn open_append_without_waiting(path: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new().append(true).custom_flags(libc::O_NONBLOCK).open(path)
}

/// The space of the file system that holds a path, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilesystemSpace {
    /// The bytes an unprivileged process may still use.
    pub free: u64,
    /// The size of the file system.
    pub total: u64,
}

/// The space of the file system that holds `path`.
///
/// # Errors
/// `InvalidInput` for a path with a NUL byte, else the error of `statvfs`.
pub fn filesystem_space(path: &Path) -> io::Result<FilesystemSpace> {
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `path` is a NUL-terminated string; `stat` is writable for one `statvfs`.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: every field is an integer, zeroed above or written by `statvfs`.
    let stat = unsafe { stat.assume_init() };
    #[expect(
        clippy::useless_conversion,
        reason = "the block counts are 32 bits wide on macOS and 64 bits on Linux"
    )]
    let (available, blocks, fragment) =
        (u64::from(stat.f_bavail), u64::from(stat.f_blocks), u64::from(stat.f_frsize));
    Ok(FilesystemSpace {
        free: available.saturating_mul(fragment),
        total: blocks.saturating_mul(fragment),
    })
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsFd as _;
    use std::path::Path;

    use super::{FileKind, file_status, filesystem_space};

    #[test]
    fn file_status_tells_a_socket_from_a_regular_file() {
        let (left, _right) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        assert_eq!(file_status(left.as_fd()).expect("fstat").kind, FileKind::Socket);
        let file = std::fs::File::open(std::env::current_exe().expect("exe")).expect("open");
        let status = file_status(file.as_fd()).expect("fstat");
        assert_eq!(status.kind, FileKind::Other);
        assert_eq!(status.identity, file_status(file.as_fd()).expect("fstat").identity);
        assert_ne!(status.identity, file_status(left.as_fd()).expect("fstat").identity);
    }

    #[test]
    fn file_status_names_a_character_device_and_a_pipe() {
        let null = std::fs::File::open("/dev/null").expect("open /dev/null");
        assert_eq!(file_status(null.as_fd()).expect("fstat").kind, FileKind::CharacterDevice);
        let (read, write) = std::io::pipe().expect("pipe");
        assert_eq!(file_status(read.as_fd()).expect("fstat").kind, FileKind::Fifo);
        assert_eq!(file_status(write.as_fd()).expect("fstat").kind, FileKind::Fifo);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_full_socket_refuses_instead_of_waiting() {
        let (left, _right) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let chunk = [0_u8; 4096];
        let refused =
            (0..100_000).find_map(|_| super::send_without_waiting(left.as_fd(), &chunk).err());
        assert_eq!(refused.map(|cause| cause.kind()), Some(std::io::ErrorKind::WouldBlock));
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri cannot call statvfs")]
    fn filesystem_space_reads_the_root_and_refuses_a_missing_path() {
        let space = filesystem_space(Path::new("/")).expect("statvfs /");
        assert!(space.total >= space.free && space.total > 0);
        assert!(filesystem_space(Path::new("/no/such/path")).is_err());
    }
}
