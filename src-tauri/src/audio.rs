//! Speech models as the settings dialog sees them, and the transcriber for a batch.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use omnimark_core::audio::models::{choose_model, AudioModel};
use omnimark_core::audio::{
    gpu_state, locate_gpu_helper, locate_helper, AudioOptions, GpuState, HelperTranscriber,
    GPU_HELPER_ENV, HELPER_ENV,
};
use serde::Serialize;

use crate::settings::{AudioSettings, GPU_IS_EXPERIMENTAL};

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

/// The graphics card as the settings dialog shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioGpu {
    /// `None` when the driver does not answer. The option stays, so that it can be turned off.
    pub name: Option<String>,
    pub enabled: bool,
    /// Not tried out on this system yet.
    pub experimental: bool,
}

impl AudioGpu {
    /// `None` without a card: then there is nothing to choose.
    pub fn new(state: GpuState, settings: &AudioSettings) -> Option<Self> {
        let name = match state {
            GpuState::NoCard => return None,
            GpuState::Card(name) => Some(name),
            GpuState::Broken => None,
        };
        Some(Self {
            name,
            enabled: settings.gpu_enabled(),
            experimental: GPU_IS_EXPERIMENTAL,
        })
    }
}

/// The folder of the running program, where the helpers are.
fn program_folder() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default()
}

fn gpu_helper() -> Option<PathBuf> {
    locate_gpu_helper(std::env::var_os(GPU_HELPER_ENV), &program_folder())
}

/// Starts the helper, which wakes up the graphics card: only for the settings dialog, not at the
/// start of the app.
pub fn find_gpu() -> GpuState {
    gpu_helper().map_or(GpuState::NoCard, |helper| gpu_state(&helper))
}

/// The speech engine for one batch; `None` without a model, so audio files ask for one.
pub fn batch_options(
    models_root: &Path,
    settings: &AudioSettings,
    no_speech_text: String,
) -> Option<AudioOptions> {
    let model = choose_model(models_root, settings.model)?.path(models_root);
    let helper = locate_helper(std::env::var_os(HELPER_ENV), &program_folder());
    let gpu = settings.gpu_enabled().then(gpu_helper).flatten();
    Some(AudioOptions {
        transcriber: Arc::new(HelperTranscriber::new(helper, model).with_gpu(gpu)),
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
    fn the_graphics_card_can_be_turned_off_unless_there_is_none() {
        let settings = AudioSettings {
            gpu: Some(true),
            ..AudioSettings::default()
        };
        let shown = |state| AudioGpu::new(state, &settings).map(|gpu| (gpu.name, gpu.enabled));
        assert_eq!(shown(GpuState::NoCard), None);
        assert_eq!(shown(GpuState::Broken), Some((None, true)));
        let card = GpuState::Card("Card".into());
        assert_eq!(shown(card), Some((Some("Card".into()), true)));
    }

    #[test]
    fn a_batch_gets_a_transcriber_only_with_an_installed_model() {
        let dir = tempfile::tempdir().unwrap();
        let text = "Konuşma algılanmadı.";
        let settings = AudioSettings::default();
        assert!(batch_options(dir.path(), &settings, text.into()).is_none());
        install(dir.path(), AudioModel::Standard);
        let options = batch_options(dir.path(), &settings, text.into()).unwrap();
        assert_eq!(options.no_speech_text, text);
    }
}
