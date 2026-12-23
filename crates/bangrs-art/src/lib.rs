//! Downloads missing covers from the Cover Art Archive and keeps them on
//! disk.

pub mod disk;
pub mod source;
pub mod worker;

pub use disk::{DiskCache, Found, NONE_FOR};
pub use source::{ArchiveSource, CoverSource, FetchError, MAX_BODY, USER_AGENT};
pub use worker::{CoverWorker, GAP};
