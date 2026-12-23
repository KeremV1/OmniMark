use serde::{Deserialize, Serialize};

/// Machine-readable error category, shared with the UI and golden tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorKind {
    Unsupported,
    UnsupportedAudio,
    UnsupportedOpus,
    Corrupt,
    Encrypted,
    TooLarge,
    Cancelled,
    Io,
    MissingComponent,
    ModelRequired,
    ModelUnusable,
    OutOfMemory,
    UnsupportedCpu,
    EngineFailed,
}

#[derive(Debug, thiserror::Error)]
pub enum ConvertError {
    #[error("unsupported format")]
    Unsupported,
    #[error("this audio format is not supported; convert the file to MP3 or M4A first")]
    UnsupportedAudio,
    #[error("Opus audio (WhatsApp and Telegram voice messages) is not supported; convert the file to MP3 or M4A first")]
    UnsupportedOpus,
    #[error("corrupt or unreadable file: {0}")]
    Corrupt(String),
    #[error("file is password protected")]
    Encrypted,
    #[error("file is too large ({size} bytes, limit {limit})")]
    TooLarge { size: u64, limit: u64 },
    #[error("cancelled")]
    Cancelled,
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("missing component: {0}")]
    MissingComponent(String),
    #[error("a speech model must be downloaded first")]
    ModelRequired,
    #[error("the speech model could not be loaded: {0}")]
    ModelUnusable(String),
    #[error("not enough memory for the speech model")]
    OutOfMemory,
    #[error("this processor cannot run the speech engine")]
    UnsupportedCpu,
    #[error("the speech engine failed: {0}")]
    EngineFailed(String),
}

impl ConvertError {
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Unsupported => ErrorKind::Unsupported,
            Self::UnsupportedAudio => ErrorKind::UnsupportedAudio,
            Self::UnsupportedOpus => ErrorKind::UnsupportedOpus,
            Self::Corrupt(_) => ErrorKind::Corrupt,
            Self::Encrypted => ErrorKind::Encrypted,
            Self::TooLarge { .. } => ErrorKind::TooLarge,
            Self::Cancelled => ErrorKind::Cancelled,
            Self::Io(_) => ErrorKind::Io,
            Self::MissingComponent(_) => ErrorKind::MissingComponent,
            Self::ModelRequired => ErrorKind::ModelRequired,
            Self::ModelUnusable(_) => ErrorKind::ModelUnusable,
            Self::OutOfMemory => ErrorKind::OutOfMemory,
            Self::UnsupportedCpu => ErrorKind::UnsupportedCpu,
            Self::EngineFailed(_) => ErrorKind::EngineFailed,
        }
    }

    /// Wraps any parser error as `Corrupt`.
    pub fn corrupt(err: impl std::fmt::Display) -> Self {
        Self::Corrupt(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, ConvertError>;
