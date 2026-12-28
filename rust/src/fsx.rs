//! Portable stand-ins for the Unix file-system calls the ports make.
//!
//! On Unix every item is the standard library's Unix extension (or a thin
//! wrapper over it), so behaviour there is unchanged. On Windows the helpers
//! follow CPython on that platform: [`lstat`] and [`stat`] take the device
//! (volume serial number), inode (file index) and link count from
//! `GetFileInformationByHandle`, as `os.stat` does, and `mode()` is CPython's
//! emulation from the read-only attribute. What Windows cannot provide at all
//! (owner uids, permission bits, `renameat2`) is refused at the call site.

use std::path::Path;

#[cfg(unix)]
pub use std::os::unix::fs::MetadataExt;

/// `os.stat_result`: file metadata including device, inode and link count.
#[cfg(unix)]
pub type Meta = std::fs::Metadata;

#[cfg(windows)]
pub use win::{Meta, MetadataExt};

/// `os.lstat(path)`.
pub fn lstat(path: &Path) -> std::io::Result<Meta> {
    #[cfg(unix)]
    {
        std::fs::symlink_metadata(path)
    }
    #[cfg(windows)]
    {
        win::stat(path, false)
    }
}

/// `os.stat(path)`.
pub fn stat(path: &Path) -> std::io::Result<Meta> {
    #[cfg(unix)]
    {
        std::fs::metadata(path)
    }
    #[cfg(windows)]
    {
        win::stat(path, true)
    }
}

/// `os.mkdir(path, 0o700)`: one new directory, created private to the owner on Unix.
pub fn mkdir_private(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(windows)]
    {
        std::fs::create_dir(path)
    }
}

/// `os.chmod(path, mode)`. On Windows, as in CPython, only the owner-write bit
/// matters: it clears or sets the read-only attribute.
pub fn chmod(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(windows)]
    {
        let mut perms = std::fs::metadata(path)?.permissions();
        perms.set_readonly(mode & 0o200 == 0);
        std::fs::set_permissions(path, perms)
    }
}

/// `os.symlink(target, link)`; a file link on Windows, as CPython creates
/// without `target_is_directory`.
pub fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link)
    }
}

#[cfg(windows)]
mod win {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_READONLY: u32 = 0x0000_0001;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    /// `BY_HANDLE_FILE_INFORMATION`.
    #[repr(C)]
    #[derive(Default)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(file: *mut std::ffi::c_void, info: *mut ByHandleFileInformation) -> i32;
    }

    /// `std::fs::Metadata` plus the identity fields `os.stat` reports on Windows.
    pub struct Meta {
        md: std::fs::Metadata,
        dev: u64,
        ino: u64,
        nlink: u64,
    }

    impl std::ops::Deref for Meta {
        type Target = std::fs::Metadata;

        fn deref(&self) -> &std::fs::Metadata {
            &self.md
        }
    }

    /// Open `path` for attribute queries only (as `os.stat` does) and read
    /// metadata and identity from the same handle.
    pub fn stat(path: &Path, follow: bool) -> std::io::Result<Meta> {
        let flags = if follow {
            FILE_FLAG_BACKUP_SEMANTICS
        } else {
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
        };
        let file = std::fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(flags)
            .open(path)?;
        let md = file.metadata()?;
        let mut info = ByHandleFileInformation::default();
        // SAFETY: `file` keeps the handle open for the call and `info` is a valid out pointer.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Meta {
            md,
            dev: u64::from(info.volume_serial_number),
            ino: (u64::from(info.file_index_high) << 32) | u64::from(info.file_index_low),
            nlink: u64::from(info.number_of_links),
        })
    }

    /// `(seconds, nanoseconds)` since the epoch, floored like `st_mtime`/`st_mtime_ns`.
    fn split(t: std::io::Result<SystemTime>) -> (i64, i64) {
        match t.map(|t| t.duration_since(UNIX_EPOCH)) {
            Ok(Ok(d)) => (d.as_secs() as i64, i64::from(d.subsec_nanos())),
            Ok(Err(before)) => {
                let d = before.duration();
                match d.subsec_nanos() {
                    0 => (-(d.as_secs() as i64), 0),
                    n => (-(d.as_secs() as i64) - 1, 1_000_000_000 - i64::from(n)),
                }
            }
            Err(_) => (0, 0),
        }
    }

    /// The subset of `std::os::unix::fs::MetadataExt` the ports use.
    pub trait MetadataExt {
        fn dev(&self) -> u64;
        fn ino(&self) -> u64;
        fn nlink(&self) -> u64;
        fn mode(&self) -> u32;
        fn size(&self) -> u64;
        fn atime(&self) -> i64;
        fn atime_nsec(&self) -> i64;
        fn mtime(&self) -> i64;
        fn mtime_nsec(&self) -> i64;
        /// CPython's `st_ctime` on Windows: the creation time.
        fn ctime(&self) -> i64;
        fn ctime_nsec(&self) -> i64;
    }

    impl MetadataExt for Meta {
        fn dev(&self) -> u64 {
            self.dev
        }
        fn ino(&self) -> u64 {
            self.ino
        }
        fn nlink(&self) -> u64 {
            self.nlink
        }
        fn mode(&self) -> u32 {
            let mut mode = if self.md.is_dir() { 0o040_111 } else { 0o100_000 };
            mode |= if self.md.file_attributes() & FILE_ATTRIBUTE_READONLY != 0 {
                0o444
            } else {
                0o666
            };
            if self.md.file_type().is_symlink() {
                mode = (mode & 0o7777) | 0o120_000;
            }
            mode
        }
        fn size(&self) -> u64 {
            self.md.len()
        }
        fn atime(&self) -> i64 {
            split(self.md.accessed()).0
        }
        fn atime_nsec(&self) -> i64 {
            split(self.md.accessed()).1
        }
        fn mtime(&self) -> i64 {
            split(self.md.modified()).0
        }
        fn mtime_nsec(&self) -> i64 {
            split(self.md.modified()).1
        }
        fn ctime(&self) -> i64 {
            split(self.md.created()).0
        }
        fn ctime_nsec(&self) -> i64 {
            split(self.md.created()).1
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn mkdir_private_is_owner_only() {
        let base = crate::core::pyval::test_dir("fsx-mkdir-private");
        let dir = base.join("d");
        mkdir_private(&dir).unwrap();
        assert_eq!(lstat(&dir).unwrap().mode() & 0o7777, 0o700);
        assert_eq!(
            mkdir_private(&dir).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
