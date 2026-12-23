//! File type detection (extension + magic bytes) and text decoding.

use std::path::Path;

use serde::Serialize;

use crate::error::ConvertError;
use crate::info::FileInfo;

/// Sound and video that OmniMark cannot read, for files whose content does not say what they are.
const OTHER_AUDIO: [&str; 10] = [
    "aac", "ac3", "aif", "aiff", "amr", "ape", "caf", "mka", "spx", "wma",
];
const VIDEO: [&str; 13] = [
    "3gp", "avi", "flv", "m2ts", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg", "ogv", "webm", "wmv",
];
/// Bytes inspected by the "is this text?" heuristic.
const TEXT_SNIFF_LEN: usize = 8 * 1024;
/// The first pages of an Ogg file name its streams.
const OGG_SNIFF_LEN: usize = 4 * 1024;

pub fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty())
}

pub fn mime_for_extension(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xlsm" => "application/vnd.ms-excel.sheet.macroEnabled.12",
        "xls" => "application/vnd.ms-excel",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "zip" => "application/zip",
        "html" | "htm" => "text/html",
        "csv" => "text/csv",
        "txt" | "text" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "json" => "application/json",
        "jsonl" => "application/jsonl",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "heic" => "image/heic",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" | "m4b" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        _ => return None,
    })
}

/// Guess from content only: magic bytes (incl. OOXML containers via `infer`), then a text heuristic.
pub fn sniff(bytes: &[u8]) -> Option<FileInfo> {
    if is_ogg_video(bytes) {
        return Some(FileInfo {
            extension: Some("ogv".into()),
            mime: Some("video/ogg".into()),
        });
    }
    if has_ogg_stream(bytes, b"Speex   ") {
        return Some(FileInfo {
            extension: Some("spx".into()),
            mime: Some("audio/speex".into()),
        });
    }
    if let Some(kind) = infer::get(bytes) {
        return Some(FileInfo {
            extension: Some(kind.extension().to_string()),
            mime: Some(kind.mime_type().to_string()),
        });
    }
    looks_like_text(bytes).then(|| FileInfo {
        extension: Some("txt".into()),
        mime: Some("text/plain".into()),
    })
}

/// `infer` takes every Ogg file for audio.
fn is_ogg_video(bytes: &[u8]) -> bool {
    has_ogg_stream(bytes, b"\x80theora")
}

fn has_ogg_stream(bytes: &[u8], mark: &[u8]) -> bool {
    bytes.starts_with(b"OggS")
        && bytes[..bytes.len().min(OGG_SNIFF_LEN)]
            .windows(mark.len())
            .any(|w| w == mark)
}

/// Content that an audio extension must not claim: a document, image or video with the wrong name,
/// and audio without a decoder here. Plain text proves nothing, and the MP4 family uses the same
/// marks for audio and video.
fn is_not_audio(mime: &str) -> bool {
    match mime {
        "audio/speex" | "audio/amr" | "audio/midi" | "audio/x-aiff" | "audio/x-ape"
        | "audio/x-dsf" => true,
        "text/plain" | "video/mp4" | "video/x-m4v" | "video/quicktime" => false,
        _ => !mime.starts_with("audio/"),
    }
}

/// Why a file that no converter takes is refused. Audio and video get a reason the user can act on.
pub fn refusal(path: &Path, head: &[u8]) -> ConvertError {
    let extension = extension_of(path);
    let named = |list: &[&str]| extension.as_deref().is_some_and(|e| list.contains(&e));
    let content = sniff(head).and_then(|content| content.mime);
    let is_media = match content.as_deref() {
        Some(mime) => mime.starts_with("audio/") || mime.starts_with("video/"),
        None => named(&OTHER_AUDIO) || named(&VIDEO),
    };
    let sounds = content.is_some_and(|mime| mime.starts_with("audio/"));
    // Some containers hold both (WMA and WMV, MKA and MKV), so the name decides first.
    if !is_media {
        ConvertError::Unsupported
    } else if named(&OTHER_AUDIO) || (sounds && !named(&VIDEO)) {
        ConvertError::UnsupportedAudio
    } else {
        ConvertError::UnsupportedVideo
    }
}

fn looks_like_text(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return true;
    }
    let head = &bytes[..bytes.len().min(TEXT_SNIFF_LEN)];
    !head.is_empty() && !head.contains(&0)
}

fn is_textual_mime(mime: &str) -> bool {
    mime.starts_with("text/") || mime == "application/json" || mime == "application/jsonl"
}

/// Ordered guesses for a file: a merged guess when extension and content agree,
/// otherwise the extension-based guess followed by the content-based one.
pub fn guesses(path: &Path, bytes: &[u8]) -> Vec<FileInfo> {
    let extension = extension_of(path);
    let base = FileInfo {
        mime: extension
            .as_deref()
            .and_then(mime_for_extension)
            .map(str::to_string),
        extension,
    };
    let Some(content) = sniff(bytes) else {
        return vec![base];
    };
    let named_audio = base
        .mime
        .as_deref()
        .is_some_and(|m| m.starts_with("audio/"));
    if base.extension.is_none()
        || (named_audio && content.mime.as_deref().is_some_and(is_not_audio))
    {
        return vec![content];
    }
    let content_is_text = content.mime.as_deref() == Some("text/plain");
    let compatible = base.extension == content.extension
        || (content_is_text && base.mime.as_deref().is_some_and(is_textual_mime));
    if compatible {
        vec![FileInfo {
            extension: base.extension,
            mime: base.mime.or(content.mime),
        }]
    } else {
        vec![base, content]
    }
}

/// Decodes text: BOM first, then strict UTF-8 over the whole input, then a chardetng guess.
pub fn decode_text(bytes: &[u8]) -> String {
    if let Some((encoding, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling(&bytes[bom_len..])
            .0
            .into_owned();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Allow);
    encoding.decode_without_bom_handling(bytes).0.into_owned()
}

/// Coarse kind used by the UI to label queue entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FileKind {
    Pdf,
    Word,
    Excel,
    PowerPoint,
    Html,
    Csv,
    Text,
    Json,
    Image,
    Zip,
    Audio,
    Unknown,
}

pub fn classify(path: &Path, head: &[u8]) -> FileKind {
    guesses(path, head)
        .iter()
        .map(kind_of)
        .find(|k| *k != FileKind::Unknown)
        .unwrap_or(FileKind::Unknown)
}

fn kind_of(info: &FileInfo) -> FileKind {
    let by_extension = match info.extension.as_deref() {
        Some("pdf") => FileKind::Pdf,
        Some("docx") => FileKind::Word,
        Some("xlsx" | "xlsm" | "xls" | "ods") => FileKind::Excel,
        Some("pptx") => FileKind::PowerPoint,
        Some("html" | "htm") => FileKind::Html,
        Some("csv") => FileKind::Csv,
        Some("json" | "jsonl") => FileKind::Json,
        Some("txt" | "text" | "md" | "markdown") => FileKind::Text,
        Some("zip") => FileKind::Zip,
        _ => FileKind::Unknown,
    };
    if by_extension != FileKind::Unknown {
        return by_extension;
    }
    match info.mime.as_deref() {
        Some(m) if m.starts_with("image/") => FileKind::Image,
        Some(m) if m.starts_with("audio/") || matches!(m, "video/mp4" | "video/ogg") => {
            FileKind::Audio
        }
        Some(m) if m.starts_with("text/") => FileKind::Text,
        _ => FileKind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use std::path::{Path, PathBuf};

    fn fixture(name: &str) -> (PathBuf, Vec<u8>) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/markitdown/files")
            .join(name);
        let bytes = std::fs::read(&path).expect("fixture");
        (path, bytes)
    }

    #[test]
    fn office_files_are_detected_by_extension_and_content() {
        let (path, bytes) = fixture("test.docx");
        let g = guesses(&path, &bytes);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].extension.as_deref(), Some("docx"));
        assert_eq!(
            g[0].mime.as_deref(),
            Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document")
        );
        let (path, bytes) = fixture("test.xls");
        assert_eq!(guesses(&path, &bytes)[0].extension.as_deref(), Some("xls"));
    }

    #[test]
    fn content_wins_when_there_is_no_extension() {
        let (_, bytes) = fixture("test.pdf");
        let g = guesses(Path::new("download"), &bytes);
        assert_eq!(
            g,
            vec![FileInfo {
                extension: Some("pdf".into()),
                mime: Some("application/pdf".into())
            }]
        );
    }

    #[test]
    fn mismatched_extension_yields_both_guesses() {
        let (_, bytes) = fixture("test.pdf");
        let g = guesses(Path::new("report.docx"), &bytes);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].extension.as_deref(), Some("docx"));
        assert_eq!(g[1].extension.as_deref(), Some("pdf"));
    }

    #[test]
    fn text_without_extension_is_plain_text() {
        let g = guesses(Path::new("notes"), b"hello world\n");
        assert_eq!(g[0].mime.as_deref(), Some("text/plain"));
    }

    #[test]
    fn binary_noise_has_no_mime() {
        let (path, bytes) = fixture("random.bin");
        let g = guesses(&path, &bytes);
        assert_eq!(
            g,
            vec![FileInfo {
                extension: Some("bin".into()),
                mime: None
            }]
        );
    }

    #[test]
    fn decode_text_handles_utf8_bom_utf16_and_shift_jis() {
        assert_eq!(decode_text(b"\xEF\xBB\xBFname"), "name");
        assert_eq!(decode_text(b"\xFF\xFEh\x00i\x00"), "hi");
        let (_, sjis) = fixture("test_mskanji.csv");
        assert!(decode_text(&sjis).contains("髙橋淳"));
        let (_, late) = fixture("json_late_non_ascii.json");
        let text = decode_text(&late);
        assert!(text.contains("café, 日本語, 😀"));
        assert!(!text.contains('\u{fffd}'));
    }

    #[test]
    fn a_refusal_says_when_the_file_is_audio_or_video() {
        let kind = |name: &str, head: &[u8]| refusal(Path::new(name), head).kind();
        let asf = b"\x30\x26\xB2\x75\x8E\x66\xCF\x11\xA6\xD9";
        let mut matroska = b"\x1a\x45\xdf\xa3\x42\x82\x88matroska".to_vec();
        matroska.resize(300, 0);
        let mut ogg = b"OggS".to_vec();
        ogg.resize(28, 0);
        let speex = [ogg.as_slice(), b"Speex   1.2"].concat();
        let theora = [ogg.as_slice(), b"\x80theora"].concat();
        let unknown = [0; 16];

        for (name, head) in [
            ("a.amr", b"#!AMR\n\x3c\0\0\0\0\0".as_slice()),
            ("a", b"#!AMR\n\x3c\0\0\0\0\0"),
            ("a.wma", asf),
            ("a.mka", &matroska),
            ("a.ogg", &speex),
            ("a.spx", &speex),
            ("a.caf", &unknown),
            ("a.AC3", &unknown),
        ] {
            assert_eq!(kind(name, head), ErrorKind::UnsupportedAudio, "{name}");
        }
        for (name, head) in [
            ("a.wmv", asf.as_slice()),
            ("a.mkv", &matroska),
            ("a.ogv", &theora),
            ("a.ogg", &theora),
            ("a.mp4", b"\0\0\0\x18ftypmp42\0\0\0\0"),
            ("a", b"\0\0\0\x18ftypmp42\0\0\0\0"),
            ("a.webm", &unknown),
        ] {
            assert_eq!(kind(name, head), ErrorKind::UnsupportedVideo, "{name}");
        }
        assert_eq!(kind("a.xyz", &unknown), ErrorKind::Unsupported);
        // An archive or a program with the name of a video.
        assert_eq!(kind("a.mp4", b"Rar!\x1a\x07\0\0"), ErrorKind::Unsupported);
    }

    #[test]
    fn audio_without_a_decoder_is_refused_before_a_model_is_asked_for() {
        let mut speex = b"OggS".to_vec();
        speex.resize(28, 0);
        speex.extend_from_slice(b"Speex   1.2");
        let accepted = |name: &str, head: &[u8]| {
            crate::formats::default_registry(&Default::default()).accepts_any(Path::new(name), head)
        };
        assert!(!accepted("a.ogg", &speex));
        assert!(!accepted("a.mp3", b"#!AMR\n\x3c\0\0\0\0\0"));
        assert!(accepted("a.mp3", b"\xff\xfb\x90\x64\0\0"));
    }

    #[test]
    fn classify_maps_to_display_kinds() {
        let (path, bytes) = fixture("test.pptx");
        assert_eq!(classify(&path, &bytes), FileKind::PowerPoint);
        assert_eq!(classify(Path::new("a.JPG"), b""), FileKind::Image);
        assert_eq!(classify(Path::new("a.m4a"), b""), FileKind::Audio);
        assert_eq!(classify(Path::new("a.xyz"), &[0u8; 16]), FileKind::Unknown);
    }
}
