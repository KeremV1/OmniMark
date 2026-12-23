//! Speech models as the settings dialog sees them, and the transcriber for a batch.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use omnimark_core::audio::models::{choose_model, AudioModel};
use omnimark_core::audio::{locate_helper, AudioOptions, HelperTranscriber, HELPER_ENV};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioModelInfo {
    pub model: AudioModel,
    pub size_bytes: u64,
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStatus {
    pub models: Vec<AudioModelInfo>,
    /// The model that transcribes; `None` when none is installed.
    pub active: Option<AudioModel>,
}

impl AudioStatus {
    pub fn new(models_root: &Path, preferred: Option<AudioModel>) -> Self {
        let info = |model: AudioModel| AudioModelInfo {
            model,
            size_bytes: model.file().size,
            installed: model.is_installed(models_root),
        };
        Self {
            models: AudioModel::ALL.map(info).into(),
            active: choose_model(models_root, preferred),
        }
    }
}

/// The speech engine for one batch; `None` without a model, so audio files ask for one.
pub fn batch_options(
    models_root: &Path,
    preferred: Option<AudioModel>,
    no_speech_text: String,
) -> Option<AudioOptions> {
    let model = choose_model(models_root, preferred)?.path(models_root);
    let folder = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    let helper: PathBuf = locate_helper(std::env::var_os(HELPER_ENV), &folder);
    Some(AudioOptions {
        transcriber: Arc::new(HelperTranscriber::new(helper, model)),
        no_speech_text,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A file with the size of `model`, which is all that counts as installed.
    pub(crate) fn install(models_root: &Path, model: AudioModel) {
        let path = model.path(models_root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = std::fs::File::create(path).unwrap();
        file.set_len(model.file().size).unwrap();
    }

    #[test]
    fn status_lists_every_model_and_the_active_one() {
        let dir = tempfile::tempdir().unwrap();
        let status =
            |preferred| serde_json::to_value(AudioStatus::new(dir.path(), preferred)).unwrap();
        let expected = |installed: bool, active: Option<&str>| {
            serde_json::json!({
                "models": [
                    {"model": "standard", "sizeBytes": 190_085_487, "installed": installed},
                    {"model": "advanced", "sizeBytes": 574_041_195, "installed": false},
                ],
                "active": active,
            })
        };
        assert_eq!(status(None), expected(false, None));
        install(dir.path(), AudioModel::Standard);
        let advanced = Some(AudioModel::Advanced);
        assert_eq!(status(advanced), expected(true, Some("standard")));
    }

    #[test]
    fn a_batch_gets_a_transcriber_only_with_an_installed_model() {
        let dir = tempfile::tempdir().unwrap();
        let text = "Konuşma algılanmadı.";
        assert!(batch_options(dir.path(), None, text.into()).is_none());
        install(dir.path(), AudioModel::Standard);
        let options = batch_options(dir.path(), None, text.into()).unwrap();
        assert_eq!(options.no_speech_text, text);
    }
}
