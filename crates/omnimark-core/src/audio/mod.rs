//! Speech in audio files: the transcriber interface and the helper-process protocol. The engine
//! itself lives in the separate `omnimark-audio` program, so its memory goes away with it.

#[cfg(feature = "audio")]
pub mod models;
pub mod process;
pub mod protocol;

use std::path::Path;
use std::sync::Arc;

pub use process::{locate_helper, HelperTranscriber, HELPER_ENV};
pub use protocol::{AudioErrorKind, Segment};

use crate::cancel::CancelToken;

/// What a transcriber heard in one file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transcript {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_ms: u64,
    pub segments: Vec<Segment>,
    /// Some audio could not be read, at the end or in the middle; `segments` cover the rest.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AudioError {
    #[error("{message}")]
    Engine {
        kind: AudioErrorKind,
        message: String,
    },
    #[error("cancelled")]
    Cancelled,
}

impl AudioError {
    pub fn new(kind: AudioErrorKind, message: impl Into<String>) -> Self {
        Self::Engine {
            kind,
            message: message.into(),
        }
    }
}

/// What the audio converter needs from the caller.
#[derive(Clone)]
pub struct AudioOptions {
    pub transcriber: Arc<dyn Transcriber>,
    /// Written instead of a transcript when nobody speaks, in the user's language.
    pub no_speech_text: String,
}

pub trait Transcriber: Send + Sync {
    /// `progress` receives values in `0.0..=1.0`.
    fn transcribe(
        &self,
        path: &Path,
        cancel: &CancelToken,
        progress: &(dyn Fn(f32) + Sync),
    ) -> Result<Transcript, AudioError>;
}
