//! Speech in audio files: the transcriber interface and the helper-process protocol. The engine
//! itself lives in the separate `omnimark-audio` program, so its memory goes away with it.

#[cfg(feature = "audio")]
pub mod models;
pub mod process;
pub mod protocol;

use std::path::Path;
use std::sync::Arc;

pub use process::{
    gpu_state, locate_gpu_helper, locate_helper, GpuState, HelperTranscriber, GPU_HELPER_ENV,
    HELPER_ENV,
};
pub use protocol::{AudioErrorKind, Segment};

use crate::cancel::CancelToken;

/// Whether this processor can run the speech engine: the x64 build uses these instructions (ggml's
/// defaults with `GGML_NATIVE=OFF`). Checked again by the engine itself.
pub fn cpu_supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("f16c")
            && std::arch::is_x86_feature_detected!("bmi2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        true
    }
}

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
    /// There is a graphics card, but it failed on this file and the processor took over.
    pub gpu_failed: bool,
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
