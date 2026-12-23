//! Messages between OmniMark and `omnimark-audio`: one JSON object per line. The request goes to
//! the helper's stdin (which then stays open while the helper should run), replies come from
//! its stdout.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// With this argument the helper only prints the name of the graphics card it would use, and fails
/// without one.
pub const GPU_ARG: &str = "--gpu";

/// Raised on any incompatible change; both sides refuse a different version.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub protocol: u32,
    pub audio: PathBuf,
    pub model: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioErrorKind {
    /// Container or codec without a decoder (for example Speex).
    UnsupportedFormat,
    Corrupt,
    /// The file could not be opened or read.
    Io,
    /// The model file is missing, damaged or not a Whisper model.
    Model,
    Memory,
    /// The processor lacks instructions the engine was built for.
    Cpu,
    /// The helper for graphics cards found none it can use.
    Gpu,
    /// The helper is missing, crashed or answered nonsense.
    Helper,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum Reply {
    Info {
        protocol: u32,
        title: Option<String>,
        artist: Option<String>,
        album: Option<String>,
    },
    Progress {
        fraction: f32,
    },
    Segment(Segment),
    Done {
        duration_ms: u64,
        /// Some audio could not be read, at the end or in the middle.
        truncated: bool,
    },
    Error {
        kind: AudioErrorKind,
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_are_flat_tagged_objects() {
        let reply = Reply::Segment(Segment {
            start_ms: 0,
            end_ms: 1500,
            text: "çok \"iyi\"\n".into(),
        });
        let line = serde_json::to_string(&reply).unwrap();
        assert_eq!(
            line,
            r#"{"type":"segment","startMs":0,"endMs":1500,"text":"çok \"iyi\"\n"}"#
        );
        assert_eq!(serde_json::from_str::<Reply>(&line).unwrap(), reply);
        let error = r#"{"type":"error","kind":"unsupportedFormat","message":"speex"}"#;
        assert_eq!(
            serde_json::from_str::<Reply>(error).unwrap(),
            Reply::Error {
                kind: AudioErrorKind::UnsupportedFormat,
                message: "speex".into()
            }
        );
    }
}
