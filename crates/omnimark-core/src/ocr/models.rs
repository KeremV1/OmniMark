//! ocrs model files in `<models root>/ocrs/`: pinned URLs and checksums. Downloading is shared
//! with the other models (`crate::download`).

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::cancel::CancelToken;
use crate::download::{fetch, has_size, DownloadError, DownloadProgress, ModelFile};

/// Sub-folder of the models root that holds the ocrs files.
pub const OCRS_DIR: &str = "ocrs";
pub const DETECTION_MODEL: &str = "text-detection.onnx";
pub const RECOGNITION_MODEL: &str = "text-recognition.onnx";

/// Downloaded and hashed on 2026-10-19 (ocrs 0.13.1, models dated 2026-09-13).
pub const OCRS_MODELS: [ModelFile; 2] = [
    ModelFile {
        name: DETECTION_MODEL,
        url: "https://ocrs-models.s3-accelerate.amazonaws.com/text-detection.onnx",
        sha256: "a917b23dbd9524b465df7e922641b3ff2981623df4ded5a0234004ef2fee7cfe",
        size: 2_499_479,
    },
    ModelFile {
        name: RECOGNITION_MODEL,
        url: "https://ocrs-models.s3-accelerate.amazonaws.com/text-recognition.onnx",
        sha256: "86c145c2edb96c8caed5b1ebb8f44d706408922211451c309c625157dd6061c5",
        size: 9_713_177,
    },
];

pub fn ocrs_dir(models_root: &Path) -> PathBuf {
    models_root.join(OCRS_DIR)
}

/// True when every ocrs model file is present with its expected size (no hashing).
pub fn ocrs_models_present(models_root: &Path) -> bool {
    let dir = ocrs_dir(models_root);
    OCRS_MODELS
        .iter()
        .all(|file| has_size(&dir.join(file.name), file.size))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStatus {
    pub name: String,
    pub size: u64,
    pub present: bool,
}

pub fn ocrs_status(models_root: &Path) -> Vec<ModelStatus> {
    let dir = ocrs_dir(models_root);
    OCRS_MODELS
        .iter()
        .map(|file| ModelStatus {
            name: file.name.to_string(),
            size: file.size,
            present: has_size(&dir.join(file.name), file.size),
        })
        .collect()
}

pub fn ocrs_download_size() -> u64 {
    OCRS_MODELS.iter().map(|file| file.size).sum()
}

pub fn fetch_ocrs(
    models_root: &Path,
    cancel: &CancelToken,
    progress: &dyn Fn(DownloadProgress),
) -> Result<(), DownloadError> {
    fetch(&ocrs_dir(models_root), &OCRS_MODELS, cancel, progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_models_are_https_with_full_checksums() {
        assert_eq!(ocrs_download_size(), 12_212_656);
        for file in &OCRS_MODELS {
            assert!(file
                .url
                .starts_with("https://ocrs-models.s3-accelerate.amazonaws.com/"));
            assert!(file.url.ends_with(file.name));
            assert_eq!(file.sha256.len(), 64);
        }
    }

    #[test]
    fn presence_is_a_size_check_over_both_ocrs_files() {
        let root = tempfile::tempdir().unwrap();
        assert!(!ocrs_models_present(root.path()));
        std::fs::create_dir_all(ocrs_dir(root.path())).unwrap();
        for file in &OCRS_MODELS {
            std::fs::File::create(ocrs_dir(root.path()).join(file.name))
                .unwrap()
                .set_len(file.size)
                .unwrap();
        }
        assert!(ocrs_models_present(root.path()));
        assert!(ocrs_status(root.path()).iter().all(|s| s.present));
    }
}
