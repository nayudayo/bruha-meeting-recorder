pub mod clock;
pub mod encoder;
pub mod library;
pub mod liveness;
pub mod manifest;
pub mod messages;
pub mod mix;
pub mod naming;
pub mod sidecar;
pub mod state;
pub mod upload;
pub mod usage;

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("i/o error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("opus error: {0}")]
    Opus(#[from] opus::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid encoder options: {0}")]
    InvalidOptions(String),
}

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Error::Io {
            path: path.into(),
            source,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
