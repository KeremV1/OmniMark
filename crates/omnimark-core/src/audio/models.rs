//! The two speech models in `<models root>/whisper/`. Nothing is downloaded unless the user asks.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cancel::CancelToken;
use crate::download::{fetch, has_size, DownloadError, DownloadProgress, ModelFile};

/// Sub-folder of the models root that holds the Whisper files.
pub const WHISPER_DIR: &str = "whisper";

/// Revision `5359861c` of `ggerganov/whisper.cpp` on Hugging Face (MIT), hashed on 2026-12-22.
const STANDARD: ModelFile = ModelFile {
    name: "ggml-small-q5_1.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small-q5_1.bin",
    sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
    size: 190_085_487,
};
const ADVANCED: ModelFile = ModelFile {
    name: "ggml-large-v3-turbo-q5_0.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo-q5_0.bin",
    sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
    size: 574_041_195,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioModel {
    Standard,
    /// Also what an unknown value in a settings file becomes.
    #[serde(other)]
    Advanced,
}

impl AudioModel {
    pub const ALL: [Self; 2] = [Self::Standard, Self::Advanced];

    pub fn file(self) -> &'static ModelFile {
        match self {
            Self::Standard => &STANDARD,
            Self::Advanced => &ADVANCED,
        }
    }

    pub fn path(self, models_root: &Path) -> PathBuf {
        models_root.join(WHISPER_DIR).join(self.file().name)
    }

    /// Present with the expected size (no hashing).
    pub fn is_installed(self, models_root: &Path) -> bool {
        has_size(&self.path(models_root), self.file().size)
    }

    pub fn fetch(
        self,
        models_root: &Path,
        cancel: &CancelToken,
        progress: &dyn Fn(DownloadProgress),
    ) -> Result<(), DownloadError> {
        let files = std::slice::from_ref(self.file());
        fetch(&models_root.join(WHISPER_DIR), files, cancel, progress)
    }

    pub fn delete(self, models_root: &Path) -> std::io::Result<()> {
        match std::fs::remove_file(self.path(models_root)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

/// The model to use: `preferred` when installed, else Advanced, else Standard.
pub fn choose_model(models_root: &Path, preferred: Option<AudioModel>) -> Option<AudioModel> {
    preferred
        .into_iter()
        .chain([AudioModel::Advanced, AudioModel::Standard])
        .find(|model| model.is_installed(models_root))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(root: &Path, model: AudioModel) {
        std::fs::create_dir_all(root.join(WHISPER_DIR)).unwrap();
        std::fs::File::create(model.path(root))
            .unwrap()
            .set_len(model.file().size)
            .unwrap();
    }

    #[test]
    fn models_are_pinned_to_one_revision() {
        for model in AudioModel::ALL {
            let file = model.file();
            assert!(file.url.starts_with(
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/"
            ));
            assert!(file.url.ends_with(file.name));
            assert_eq!(file.sha256.len(), 64);
        }
    }

    #[test]
    fn the_preferred_model_wins_only_when_it_is_installed() {
        use AudioModel::{Advanced, Standard};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(choose_model(root, Some(Standard)), None);
        install(root, Standard);
        assert_eq!(choose_model(root, Some(Advanced)), Some(Standard));
        install(root, Advanced);
        assert_eq!(choose_model(root, None), Some(Advanced));
        assert_eq!(choose_model(root, Some(Standard)), Some(Standard));
        std::fs::write(Advanced.path(root), "cut short").unwrap();
        assert_eq!(choose_model(root, None), Some(Standard));
        Standard.delete(root).unwrap();
        Standard.delete(root).unwrap();
        assert_eq!(choose_model(root, None), None);
    }

    #[test]
    fn names_are_stable_and_unknown_ones_are_tolerated() {
        assert_eq!(
            serde_json::to_value(AudioModel::Standard).unwrap(),
            "standard"
        );
        assert_eq!(
            serde_json::to_value(AudioModel::Advanced).unwrap(),
            "advanced"
        );
        let unknown: AudioModel = serde_json::from_str("\"huge\"").unwrap();
        assert_eq!(unknown, AudioModel::Advanced);
    }
}
