use serde::Serialize;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct DiskInfo {
    pub total: u64,
    /// Space available to the user. Does not include "purgeable" space macOS may free later.
    pub free: u64,
}

impl DiskInfo {
    pub fn free_percent(&self) -> f64 {
        if self.total == 0 { 0.0 } else { self.free as f64 * 100.0 / self.total as f64 }
    }
}

/// Size and free space of the volume holding `path`.
pub fn disk_info(path: &Path) -> Option<DiskInfo> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let bsize = s.f_bsize as u64;
    Some(DiskInfo { total: s.f_blocks as u64 * bsize, free: s.f_bavail as u64 * bsize })
}
