//! Where covers come from.

use bangrs_core::ReleaseId;
use std::sync::Arc;
use std::time::Duration;
use ureq::tls::{TlsConfig, TlsProvider};
use ureq::{Agent, Proxy};

const ARCHIVE: &str = "https://coverartarchive.org";
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REDIRECTS: u32 = 5;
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
    agent: Agent,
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
    pub fn at(base: &str, https_only: bool) -> Self {
        let crypto = Arc::new(rustls_graviola::default_provider());
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(crypto)
            .build();
        let proxy = https_only.then(Proxy::try_from_env).flatten();
        let agent = Agent::config_builder()
            .https_only(https_only)
            .proxy(proxy)
            .timeout_global(Some(TIMEOUT))
            .max_redirects(MAX_REDIRECTS)
            .user_agent(USER_AGENT)
            .tls_config(tls)
            .build()
            .new_agent();
        Self {
            agent,
            base: base.into(),
        }
    }
}

impl CoverSource for ArchiveSource {
    fn front(&self, id: ReleaseId) -> Result<Option<Vec<u8>>, FetchError> {
        let url = format!("{}/release/{id}/front-250", self.base);
        match self.agent.get(&url).call() {
            Err(ureq::Error::StatusCode(404)) => Ok(None),
            Err(e) => Err(e.into()),
            Ok(mut res) => Ok(Some(
                res.body_mut().with_config().limit(MAX_BODY).read_to_vec()?,
            )),
        }
    }
}
