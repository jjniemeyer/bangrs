pub mod cover;
pub mod error;
pub mod scanner;

pub use error::ScanError;
pub use scanner::{FakeScanner, FilesystemScanner, Found, Scanner, Stamp, Walk, format_of};
