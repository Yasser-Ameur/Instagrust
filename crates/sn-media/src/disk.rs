//! Free space on the storage filesystem, for the 503 of `POST /uploads` below
//! `media.min_free_disk_percent` (DESIGN 4.9.1, THREAT-MODEL T13).

use std::path::Path;

/// Bytes available to the server and the size of the filesystem holding `path`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Space {
    pub(crate) free: u64,
    pub(crate) total: u64,
}

impl Space {
    /// True when less than `percent` of the filesystem is free. An empty filesystem size is
    /// treated as full, so a reading that makes no sense fails closed.
    pub(crate) fn below(self, percent: u8) -> bool {
        if self.total == 0 {
            return true;
        }
        u128::from(self.free) * 100 < u128::from(self.total) * u128::from(percent)
    }
}

/// Where the free space reading comes from: the filesystem, or a fixed value the unit tests set.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Probe {
    System,
    #[cfg(test)]
    Fixed(Space),
}

impl Probe {
    /// Ok(None) where the platform offers no safe reading (Windows, a development target only:
    /// std has no call for it and the workspace forbids unsafe code); an error reading it on
    /// Linux is returned, and the caller refuses the upload.
    pub(crate) fn read(self, path: &Path) -> std::io::Result<Option<Space>> {
        match self {
            Probe::System => system(path),
            #[cfg(test)]
            Probe::Fixed(space) => Ok(Some(space)),
        }
    }
}

#[cfg(target_os = "linux")]
fn system(path: &Path) -> std::io::Result<Option<Space>> {
    let stat = rustix::fs::statvfs(path).map_err(std::io::Error::from)?;
    // f_bavail is what an unprivileged writer may still use; the reserved blocks are not ours.
    let unit = stat.f_frsize.max(1);
    Ok(Some(Space {
        free: stat.f_bavail.saturating_mul(unit),
        total: stat.f_blocks.saturating_mul(unit),
    }))
}

#[cfg(not(target_os = "linux"))]
fn system(_path: &Path) -> std::io::Result<Option<Space>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::Space;

    #[test]
    fn below_compares_percent_without_overflow() {
        let space = |free, total| Space { free, total };
        assert!(space(4, 100).below(5));
        assert!(!space(5, 100).below(5));
        assert!(space(0, 0).below(0));
        assert!(!space(u64::MAX, u64::MAX).below(100));
        assert!(space(u64::MAX - 1, u64::MAX).below(100));
    }
}
