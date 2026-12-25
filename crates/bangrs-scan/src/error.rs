use camino::Utf8PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error("tag read failed for {path}: {source}")]
    TagRead {
        path: Utf8PathBuf,
        #[source]
        source: lofty::error::LoftyError,
    },
    #[error("walk error: {0}")]
    Walk(#[from] walkdir::Error),
    #[error("unsupported format: {0}")]
    UnsupportedFormat(String),
}

impl ScanError {
    /// The disk failed, not the file: a drive that went away, or a file we
    /// may not open. Reading it later may work, though its size and date
    /// stay the same.
    pub fn is_disk_error(&self) -> bool {
        use std::io::ErrorKind::{InvalidData, UnexpectedEof};
        match self {
            Self::TagRead { source, .. } => match source.kind() {
                // These come from damaged files.
                lofty::error::ErrorKind::Io(e) => !matches!(e.kind(), InvalidData | UnexpectedEof),
                _ => false,
            },
            _ => false,
        }
    }
}
