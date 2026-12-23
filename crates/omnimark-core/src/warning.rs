//! What a conversion skipped or changed. The text is English; the app translates by `kind`.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Warning {
    #[error("Large table truncated.")]
    TableTruncated,

    // Spreadsheets
    #[error("Hidden sheet skipped: {name}")]
    HiddenSheet { name: String },
    #[error("Sheet {name} is too large and was skipped.")]
    SheetTooLarge { name: String },
    #[error("Images on sheet {name} could not be read.")]
    SheetImages { name: String },

    // Word
    #[error("Notes could not be read and were skipped ({reason}).")]
    NotesUnreadable { reason: String },
    #[error("Equation could not be converted; kept as plain text.")]
    EquationAsText,
    #[error("Linked image not embedded: {target}")]
    LinkedImage { target: String },
    #[error("Image could not be read: {part} ({reason})")]
    ImageUnreadable { part: String, reason: String },
    #[error("Image not found in document: {part}")]
    ImageNotFound { part: String },
    #[error("Image could not be saved: {part} ({reason})")]
    ImageNotSaved { part: String, reason: String },
    #[error("Styles could not be fully read; headings may be missing.")]
    StylesIncomplete,
    #[error("Numbering could not be fully read; list markers may be wrong.")]
    NumberingIncomplete,
    #[error("Relationships could not be read; links and images are lost ({reason}).")]
    LinksLost { reason: String },

    // PowerPoint
    #[error("Slide {number} could not be found and was skipped.")]
    SlideMissing { number: usize },
    #[error("A chart could not be read.")]
    ChartUnreadable,
    #[error("An image reference could not be resolved.")]
    ImageReference,
    #[error("An externally linked image was skipped.")]
    ExternalImage,
    #[error("An embedded image could not be found.")]
    ImageMissing,

    // HTML
    #[error("HTML is too deeply nested; converted as plain text.")]
    HtmlTooDeep,
    #[error("HTML could not be fully converted; plain text was used.")]
    HtmlAsText,

    // PDF and OCR
    #[error("Page {page} has no text layer (scanned?); enable OCR to read it.")]
    PageWithoutText { page: usize },
    #[error("A scanned page could not be rendered for OCR.")]
    ScanNotRendered,
    #[error("Some images could not be read for OCR and were skipped.")]
    OcrImagesSkipped,
    #[error("Image OCR failed: {reason}")]
    OcrFailed { reason: String },
    #[error("OCR stopped after {limit} images in this document.")]
    OcrLimit { limit: usize },
    #[error("OCR was skipped: {reason}.")]
    OcrSkipped { reason: String },

    // Audio
    #[error("Some of the audio could not be read; the transcript may be incomplete.")]
    AudioIncomplete,
    #[error("No speech was detected.")]
    NoSpeech,
    #[error("The graphics card could not be used; the processor transcribed the recording.")]
    GpuFailed,

    // Archives. `names` holds only the first files.
    #[error(
        "{count} files in the archive are of an unsupported format and were skipped: {}.",
        listed(*count, names)
    )]
    ZipUnsupported { count: usize, names: Vec<String> },
    #[error("{count} nested archives were not opened and were skipped: {}.", listed(*count, names))]
    ZipNested { count: usize, names: Vec<String> },
    #[error("{count} files with an unsafe path were skipped: {}.", listed(*count, names))]
    ZipUnsafe { count: usize, names: Vec<String> },
    #[error("{count} password-protected files were skipped: {}.", listed(*count, names))]
    ZipEncrypted { count: usize, names: Vec<String> },
    #[error("{count} files are too large to convert and were skipped: {}.", listed(*count, names))]
    ZipTooLarge { count: usize, names: Vec<String> },
    #[error("{count} files could not be converted and were skipped: {}.", listed(*count, names))]
    ZipFailed { count: usize, names: Vec<String> },
    #[error("The archive is larger than the 1 GB limit; the remaining files were skipped.")]
    ZipLimit,
    /// A warning about one file of an archive.
    #[error("{file}: {warning}")]
    InFile { file: String, warning: Box<Warning> },
}

fn listed(count: usize, names: &[String]) -> String {
    let shown = names.join(", ");
    match count.saturating_sub(names.len()) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

impl Warning {
    pub fn in_file(self, file: &str) -> Self {
        Self::InFile {
            file: file.to_string(),
            warning: Box::new(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_gets_the_kind_and_the_values() {
        let warning = Warning::PageWithoutText { page: 3 }.in_file("a/b.pdf");
        assert_eq!(
            warning.to_string(),
            "a/b.pdf: Page 3 has no text layer (scanned?); enable OCR to read it."
        );
        assert_eq!(
            serde_json::to_value(&warning).unwrap(),
            serde_json::json!({
                "kind": "inFile",
                "file": "a/b.pdf",
                "warning": { "kind": "pageWithoutText", "page": 3 }
            })
        );
    }
}
