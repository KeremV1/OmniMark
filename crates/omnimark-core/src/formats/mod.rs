//! Built-in converters.

pub mod audio;
pub mod csv;
pub mod docx;
pub mod html;
pub mod image;
pub mod omml;
pub mod pdf;
pub mod pptx;
mod sheet_guard;
pub mod text;
pub mod xlsx;
pub mod zip;

use std::path::PathBuf;
use std::sync::Arc;

use crate::registry::Registry;

pub use pdf::pdfium_library_file_name;

#[derive(Debug, Clone, Default)]
pub struct RegistryConfig {
    /// Full path to the pdfium library file; PDF conversion fails with `MissingComponent` without it.
    pub pdfium_library: Option<PathBuf>,
}

/// Every converter except audio and ZIP: what the entries of an archive are converted with.
fn base_registry(config: &RegistryConfig) -> Registry {
    let mut registry = Registry::new();
    registry.register(pdf::PdfConverter::new(config.pdfium_library.clone()));
    registry.register(docx::DocxConverter);
    registry.register(xlsx::XlsxConverter);
    registry.register(pptx::PptxConverter);
    registry.register(image::ImageConverter);
    registry.register(csv::CsvConverter);
    registry.register(html::HtmlConverter);
    registry.register(text::TextConverter);
    registry
}

pub fn default_registry(config: &RegistryConfig) -> Registry {
    let mut registry = base_registry(config);
    registry.register(audio::AudioConverter);
    // Plain `.zip` comes last: OOXML files and other specific formats win.
    registry.register(zip::ZipConverter::new(Arc::new(base_registry(config))));
    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::{classify, FileKind};
    use std::path::Path;

    #[test]
    fn default_registry_accepts_documents_images_and_audio() {
        let registry = default_registry(&RegistryConfig::default());
        for ext in [
            "pdf", "docx", "xlsx", "xlsm", "xls", "ods", "pptx", "html", "htm", "csv", "txt", "md",
            "markdown", "json", "jsonl", "zip", "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif",
            "tiff", "mp3", "m4a", "m4b", "wav", "flac", "ogg", "oga", "opus",
        ] {
            assert!(
                registry.accepts_any(Path::new(&format!("f.{ext}")), b""),
                "{ext}"
            );
        }
        assert!(registry.accepts_any(Path::new("photo.jpg"), &[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(!registry.accepts_any(Path::new("clip.mp4"), b"\0\0\0\x18ftypmp42\0\0\0\0"));
        let mut opus = b"OggS".to_vec();
        opus.resize(28, 0);
        opus.extend_from_slice(b"OpusHead");
        for name in ["voice.opus", "WhatsApp Ptt.ogg", "voice.mp3", "voice"] {
            assert!(registry.accepts_any(Path::new(name), &opus), "{name}");
            assert_eq!(classify(Path::new(name), &opus), FileKind::Audio, "{name}");
        }
        let mut theora = b"OggS".to_vec();
        theora.resize(28, 0);
        theora.extend_from_slice(b"\x80theora");
        assert!(!registry.accepts_any(Path::new("clip.ogv"), &theora));
        assert!(!registry.accepts_any(Path::new("clip.ogg"), &theora));
        // Audio inside an archive is skipped.
        assert!(!base_registry(&RegistryConfig::default()).accepts_any(Path::new("a.mp3"), b""));
    }

    #[test]
    fn documents_with_an_audio_name_are_not_audio() {
        let registry = default_registry(&RegistryConfig::default());
        let dir = tempfile::tempdir().unwrap();
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/markitdown/files");
        let copy = |from: &str, to: &str| {
            let path = dir.path().join(to);
            std::fs::copy(fixtures.join(from), &path).unwrap();
            path
        };
        assert!(registry.reads_path(&copy("test.mp3", "talk.mp3")));
        assert!(registry.reads_path(&copy("test.mp3", "no-extension")));
        assert!(!registry.reads_path(&copy("test.pdf", "paper.mp3")));
        assert!(!registry.reads_path(&copy("test.pdf", "paper.pdf")));
        assert!(!registry.reads_path(&dir.path().join("missing.mp3")));

        let docx = copy("test.docx", "letter.wav");
        assert!(!registry.reads_path(&docx));
        let mut ctx = crate::ConvertContext {
            options: &crate::ConvertOptions::default(),
            assets: &mut crate::assets::NullAssetSink,
            cancel: &crate::CancelToken::new(),
            progress: &|_| {},
        };
        assert!(registry.convert_file(&docx, &mut ctx).is_ok());

        let avi = dir.path().join("film.mp3");
        std::fs::write(&avi, b"RIFF\0\0\0\0AVI LIST\0\0\0\0").unwrap();
        assert!(!registry.reads_path(&avi));

        // Text says nothing: a damaged recording must fail as audio. Neither does the MP4 family,
        // whose brands many voice recorders use.
        for (name, bytes) in [
            ("broken.wav", b"just text".as_slice()),
            ("memo.m4a", b"\0\0\0\x18ftypmp42\0\0\0\0"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            assert!(registry.reads_path(&path), "{name}");
        }
    }
}
