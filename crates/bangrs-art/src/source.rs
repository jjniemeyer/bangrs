//! Where covers come from.

use bangrs_core::ReleaseId;

const ARCHIVE: &str = "https://coverartarchive.org";
/// The largest picture accepted, in bytes.
pub const MAX_BODY: u64 = 5 * 1024 * 1024;
pub const USER_AGENT: &str = concat!("bangrs-", env!("CARGO_PKG_VERSION"));

/// The download failed, and may work another time.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct FetchError(pub String);

impl From<ureq::Error> for FetchError {
    fn from(e: ureq::Error) -> Self {
        Self(e.to_string())
    }
}

pub trait CoverSource {
    /// The release's front cover as an encoded picture. `Ok(None)` means
    /// it has none.
    fn front(&self, id: ReleaseId) -> Result<Option<Vec<u8>>, FetchError>;
}

/// The Cover Art Archive.
pub struct ArchiveSource {
    base: String,
}

impl Default for ArchiveSource {
    fn default() -> Self {
        Self::at(ARCHIVE, true)
    }
}

impl ArchiveSource {
    /// For tests: another address, and whether to insist on HTTPS. Without
    /// HTTPS the address is a local server, so no proxy is used either.
    pub fn at(base: &str, _https_only: bool) -> Self {
        Self { base: base.into() }
    }
}

impl CoverSource for ArchiveSource {
    fn front(&self, _: ReleaseId) -> Result<Option<Vec<u8>>, FetchError> {
        Err(FetchError(format!("{} isn't asked yet", self.base)))
    }
}
