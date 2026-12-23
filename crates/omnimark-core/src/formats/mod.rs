//! Built-in converters.

pub mod audio;
pub mod csv;
pub mod docx;
pub mod html;
pub mod image;
pub mod omml;
pub mod pdf;
pub mod pptx;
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
    use std::path::Path;

    #[test]
    fn default_registry_accepts_documents_images_and_audio() {
        let registry = default_registry(&RegistryConfig::default());
        for ext in [
            "pdf", "docx", "xlsx", "xlsm", "xls", "ods", "pptx", "html", "htm", "csv", "txt", "md",
            "markdown", "json", "jsonl", "zip", "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif",
            "tiff", "mp3", "m4a", "wav", "flac", "ogg",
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
        assert!(!registry.accepts_any(Path::new("voice.opus"), &opus));
        assert!(!registry.accepts_any(Path::new("voice.ogg"), &opus));
        // Audio inside an archive is skipped.
        assert!(!base_registry(&RegistryConfig::default()).accepts_any(Path::new("a.mp3"), b""));
    }
}
