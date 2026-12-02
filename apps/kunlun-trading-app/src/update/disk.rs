//! Free disk space where an update is downloaded: `GetDiskFreeSpaceExW` on Windows, `statvfs` on
//! Unix. Both give the space available to the calling user (quotas and reserved blocks taken off).

use std::io;
use std::path::Path;

/// Bytes the current user can still write on the volume of `path` (an existing file or directory).
#[cfg(windows)]
pub fn available_space(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut available: u64 = 0;
    // SAFETY: `wide` is a NUL-terminated UTF-16 path that lives across the call, `available` is a
    // valid place for the result, and the two totals the call may leave out are null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(available)
    }
}

/// Bytes the current user can still write on the volume of `path` (an existing file or directory).
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
pub fn available_space(path: &Path) -> io::Result<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is a NUL-terminated path and `stat` a valid place for the result.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // The field types differ between systems (u32 on macOS, u64 on Linux).
    Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

/// Bytes the current user can still write on the volume of `path`; unknown on this system.
#[cfg(not(any(windows, unix)))]
pub fn available_space(_path: &Path) -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "free disk space is not known on this system",
    ))
}

/// Space an update of `total_bytes` asks for before its download starts: room for the staged copy
/// and for the backup of the files it replaces.
pub fn needed_space(total_bytes: u64) -> u64 {
    total_bytes.saturating_mul(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_free_space_of_a_directory_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let free = available_space(dir.path()).unwrap();
        assert!(free > 0);
        assert!(available_space(&dir.path().join("missing").join("deeper")).is_err());
        assert_eq!(needed_space(10), 20);
        assert_eq!(needed_space(u64::MAX), u64::MAX);
    }
}
