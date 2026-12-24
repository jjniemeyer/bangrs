//! Covers kept between runs.

use bangrs_core::{Cover, ReleaseId};
use bangrs_scan::cover::decode_cover;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};
use std::{fs, io};

/// How long "this release has no cover" is believed.
pub const NONE_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[derive(Debug, PartialEq)]
pub enum Found {
    Cover(Cover),
    /// The archive said there is none, less than `NONE_FOR` ago.
    NoCover,
    Unknown,
}

/// A folder of covers. Without a folder it holds nothing.
pub struct DiskCache {
    dir: Option<PathBuf>,
}

impl DiskCache {
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self { dir }
    }

    pub fn look(&self, id: ReleaseId, now: SystemTime) -> Found {
        let image = self.path(id, "img");
        let data = image.as_ref().and_then(|p| fs::read(p).ok());
        match data.map(|d| decode_cover(&d)) {
            Some(Some(cover)) => Found::Cover(cover),
            Some(None) => {
                let _ = image.map(fs::remove_file);
                Found::Unknown
            }
            None => match self.none_age(id, now) {
                Some(age) if age < NONE_FOR => Found::NoCover,
                _ => Found::Unknown,
            },
        }
    }

    pub fn save(&self, id: ReleaseId, data: &[u8]) {
        self.write(id, "img", data);
    }

    pub fn save_none(&self, id: ReleaseId) {
        self.write(id, "none", &[]);
    }

    fn path(&self, id: ReleaseId, ext: &str) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(format!("{id}.{ext}")))
    }

    /// A file dated in the future counts as new.
    fn none_age(&self, id: ReleaseId, now: SystemTime) -> Option<Duration> {
        let written = fs::metadata(self.path(id, "none")?).ok()?.modified();
        Some(now.duration_since(written.ok()?).unwrap_or_default())
    }

    /// Write beside the target, then rename, so a crash can't leave half
    /// a picture.
    fn write(&self, id: ReleaseId, ext: &str, data: &[u8]) {
        let paths = self.path(id, ext).zip(self.path(id, "tmp"));
        let written = paths.map(|(to, tmp)| -> io::Result<()> {
            to.parent().map_or(Ok(()), fs::create_dir_all)?;
            fs::write(&tmp, data)?;
            fs::rename(&tmp, &to)
        });
        if let Some(Err(e)) = written {
            tracing::warn!("couldn't save the cover of {id}: {e}");
        }
    }
}
