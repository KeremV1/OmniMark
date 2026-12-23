//! User settings, stored as a JSON file in the app config directory.

use std::path::{Path, PathBuf};

use omnimark_core::audio::models::AudioModel;
use omnimark_core::ocr::EngineConfig;
use omnimark_core::zip_output::ZipOutput;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Language {
    Tr,
    En,
    Ru,
    De,
    Es,
    Fr,
    #[serde(rename = "pt-BR")]
    PtBr,
    /// Follow the system language; also what an unknown value in the file becomes.
    #[serde(other)]
    Auto,
}

/// OCR (text recognition) settings; off by default. The engine and language are automatic;
/// old files may still hold `engine`, `language` and `tesseractPath`, which are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OcrSettings {
    pub enabled: bool,
}

/// Speech settings. Only the commands for the speech models change them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioSettings {
    /// The model the user chose; another installed one is used when its file is missing.
    #[serde(deserialize_with = "value_or_none")]
    pub model: Option<AudioModel>,
    /// Whether the graphics card may transcribe; `None` until the user changes it.
    #[serde(deserialize_with = "value_or_none")]
    pub gpu: Option<bool>,
}

/// Graphics cards are tried out only on Windows so far; elsewhere the user turns them on.
pub const GPU_IS_EXPERIMENTAL: bool = !cfg!(windows);

impl AudioSettings {
    pub fn gpu_enabled(&self) -> bool {
        self.gpu.unwrap_or(!GPU_IS_EXPERIMENTAL)
    }
}

/// A value of the wrong type counts as "not chosen", so it does not reset the other settings.
fn value_or_none<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    input: D,
) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(input)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// Missing fields take their defaults, so an older or partial file keeps the fields it has
/// (an empty output folder is replaced in `sanitized`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub output_dir: PathBuf,
    pub extract_images: bool,
    pub workers: usize,
    pub language: Language,
    pub ocr: OcrSettings,
    pub audio: AudioSettings,
    /// The first-run card was answered; missing in old files, so they see it once.
    pub onboarded: bool,
    /// What a converted `.zip` becomes: a folder tree (default), one combined file or a zip.
    pub zip_output: ZipOutput,
    /// Look for a new version in the background at startup; on by default, also for old files.
    pub check_updates: bool,
}

/// Folder name created under the base folder for converted files.
const OUTPUT_FOLDER: &str = "OmniMark";

/// Default output folder: `<Documents>/OmniMark`; without a Documents folder (Linux without
/// XDG user dirs) `<home>/OmniMark`, then `<app data>/OmniMark`.
pub fn default_output_dir(
    documents: Option<PathBuf>,
    home: Option<PathBuf>,
    app_data: Option<PathBuf>,
) -> Option<PathBuf> {
    documents
        .or(home)
        .or(app_data)
        .map(|base| base.join(OUTPUT_FOLDER))
}

/// Cores minus one, between 1 and 4.
fn default_workers() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get().saturating_sub(1))
        .unwrap_or(1)
        .clamp(1, 4)
}

impl Default for Settings {
    fn default() -> Self {
        Self::defaults(Path::new(""))
    }
}

impl Settings {
    pub fn defaults(output_dir: &Path) -> Self {
        Self {
            output_dir: output_dir.to_path_buf(),
            extract_images: true,
            workers: default_workers(),
            language: Language::Auto,
            ocr: OcrSettings::default(),
            audio: AudioSettings::default(),
            onboarded: false,
            zip_output: ZipOutput::default(),
            check_updates: true,
        }
    }

    /// Reads the file. A missing file gives the defaults, a value that cannot be used gives the
    /// default of that setting. A file that is not JSON is kept as `<name>.bad`, because the next
    /// save would overwrite it.
    pub fn load(path: &Path, default_output_dir: &Path) -> Self {
        let defaults = Self::defaults(default_output_dir);
        let Ok(bytes) = std::fs::read(path) else {
            return defaults;
        };
        // Some editors put a byte order mark in front.
        let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        match serde_json::from_slice(json) {
            Ok(serde_json::Value::Object(stored)) => {
                Self::merged(stored).sanitized(default_output_dir)
            }
            _ => {
                let mut bad = path.as_os_str().to_owned();
                bad.push(".bad");
                if let Err(error) = std::fs::rename(path, &bad) {
                    eprintln!("could not keep the damaged settings file: {error}");
                }
                defaults
            }
        }
    }

    /// The defaults with every stored value that fits its setting. The output folder starts empty
    /// (`sanitized` fills it in): a default one that is not valid Unicode has no JSON form.
    fn merged(stored: serde_json::Map<String, serde_json::Value>) -> Self {
        let mut settings = Self::default();
        for (name, value) in stored {
            let Ok(serde_json::Value::Object(mut all)) = serde_json::to_value(&settings) else {
                break;
            };
            all.insert(name, value);
            if let Ok(next) = serde_json::from_value(serde_json::Value::Object(all)) {
                settings = next;
            }
        }
        settings
    }

    /// Forces values into their valid ranges; an empty or relative output folder
    /// is replaced by `default_output_dir`.
    pub fn sanitized(mut self, default_output_dir: &Path) -> Self {
        self.workers = self.workers.clamp(1, 8);
        if !self.output_dir.is_absolute() {
            self.output_dir = default_output_dir.to_path_buf();
        }
        self
    }

    pub fn engine_config(&self, models_root: &Path) -> EngineConfig {
        EngineConfig {
            models_root: Some(models_root.to_path_buf()),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        omnimark_core::output::write_atomic(path, &json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_corrupt_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let default_out = dir.path().join("Documents/OmniMark");
        let s = Settings::load(&dir.path().join("settings.json"), &default_out);
        assert_eq!(s, Settings::defaults(&default_out));
        std::fs::write(dir.path().join("bad.json"), "{not json").unwrap();
        assert_eq!(
            Settings::load(&dir.path().join("bad.json"), &default_out),
            Settings::defaults(&default_out)
        );
    }

    #[test]
    fn save_then_load_round_trips_and_workers_are_clamped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg/settings.json");
        let mut s = Settings::defaults(dir.path());
        s.workers = 99;
        s.language = Language::En;
        let saved = s.sanitized(dir.path());
        saved.save(&path).unwrap();
        assert_eq!(Settings::load(&path, dir.path()), saved);
        assert_eq!(saved.workers, 8);
    }

    #[test]
    fn empty_or_relative_output_dir_falls_back_to_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let default_out = dir.path().join("OmniMark");
        for bad in ["", "relative/out", "."] {
            let mut s = Settings::defaults(dir.path());
            s.output_dir = PathBuf::from(bad);
            assert_eq!(s.clone().sanitized(&default_out).output_dir, default_out);
            // Same rule when a stored file holds the bad value.
            let path = dir.path().join("settings.json");
            std::fs::write(&path, serde_json::to_string(&s).unwrap()).unwrap();
            assert_eq!(Settings::load(&path, &default_out).output_dir, default_out);
        }
        let ok = Settings::defaults(dir.path()).sanitized(&default_out);
        assert_eq!(ok.output_dir, dir.path());
    }

    #[test]
    fn one_damaged_value_does_not_reset_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let json = serde_json::json!({
            "outputDir": dir.path(),
            "workers": "x",
            "ocr": { "enabled": 1 },
            "language": "de",
            "zipOutput": "tar",
            "checkUpdates": false,
            "unknown": [1]
        });
        std::fs::write(&path, format!("\u{feff}{json}")).unwrap();
        let expected = Settings {
            language: Language::De,
            check_updates: false,
            ..Settings::defaults(dir.path())
        };
        assert_eq!(Settings::load(&path, &dir.path().join("other")), expected);
        assert!(path.exists());
    }

    #[test]
    fn a_file_that_is_not_json_is_kept_under_another_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for text in ["{not json", "", "[]"] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(
                Settings::load(&path, dir.path()),
                Settings::defaults(dir.path())
            );
            assert!(!path.exists());
            let kept = std::fs::read_to_string(dir.path().join("settings.json.bad"));
            assert_eq!(kept.unwrap(), text);
        }
    }

    #[test]
    fn partial_file_keeps_its_known_fields() {
        let dir = tempfile::tempdir().unwrap();
        let default_out = dir.path().join("OmniMark");
        let custom = dir.path().join("custom");
        let path = dir.path().join("settings.json");
        let json = serde_json::json!({
            "outputDir": custom,
            "extractImages": false,
            "workers": 3
        });
        std::fs::write(&path, json.to_string()).unwrap();
        let s = Settings::load(&path, &default_out);
        assert_eq!(s.output_dir, custom);
        assert!(!s.extract_images);
        assert_eq!(s.workers, 3);
        assert_eq!(s.language, Language::Auto);
    }

    #[test]
    fn default_output_dir_falls_back_from_documents_to_home_to_app_data() {
        let docs = Some(PathBuf::from("/docs"));
        let home = Some(PathBuf::from("/home/u"));
        let data = Some(PathBuf::from("/data"));
        assert_eq!(
            default_output_dir(docs, home.clone(), data.clone()),
            Some(PathBuf::from("/docs/OmniMark"))
        );
        assert_eq!(
            default_output_dir(None, home, data.clone()),
            Some(PathBuf::from("/home/u/OmniMark"))
        );
        assert_eq!(
            default_output_dir(None, None, data),
            Some(PathBuf::from("/data/OmniMark"))
        );
        assert_eq!(default_output_dir(None, None, None), None);
    }

    #[test]
    fn old_files_get_ocr_defaults_and_ocr_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"outputDir": "/x", "workers": 2}"#).unwrap();
        let s = Settings::load(&path, dir.path());
        assert_eq!(s.ocr, OcrSettings::default());
        assert!(!s.ocr.enabled);
        let mut on = Settings::defaults(dir.path());
        on.ocr = OcrSettings { enabled: true };
        on.save(&path).unwrap();
        assert_eq!(Settings::load(&path, dir.path()).ocr, on.ocr);
        let config = on.engine_config(dir.path());
        assert_eq!(config.models_root.as_deref(), Some(dir.path()));
    }

    #[test]
    fn old_ocr_fields_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"workers": 2, "language": "tr", "ocr": {"enabled": true, "engine": "tesseract", "language": "tr", "tesseractPath": "C:/t/tesseract.exe"}}"#,
        )
        .unwrap();
        let s = Settings::load(&path, dir.path());
        assert!(s.ocr.enabled);
        assert_eq!(s.workers, 2);
        assert_eq!(s.language, Language::Tr);
        s.save(&path).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("tesseract") && !saved.contains("\"engine\""));
    }

    #[test]
    fn new_languages_round_trip_and_unknown_falls_back_to_auto() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for (text, expected) in [
            ("ru", Language::Ru),
            ("de", Language::De),
            ("es", Language::Es),
            ("fr", Language::Fr),
            ("pt-BR", Language::PtBr),
        ] {
            std::fs::write(&path, format!(r#"{{"workers": 3, "language": "{text}"}}"#)).unwrap();
            let s = Settings::load(&path, dir.path());
            assert_eq!(s.language, expected);
            assert_eq!(serde_json::to_value(s.language).unwrap(), text);
        }
        std::fs::write(&path, r#"{"workers": 3, "language": "klingon"}"#).unwrap();
        let s = Settings::load(&path, dir.path());
        assert_eq!(s.language, Language::Auto);
        assert_eq!(s.workers, 3);
    }

    #[test]
    fn onboarded_defaults_to_false_round_trips_and_old_files_are_not_onboarded() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!Settings::defaults(dir.path()).onboarded);
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"outputDir": "/x", "workers": 2}"#).unwrap();
        assert!(!Settings::load(&path, dir.path()).onboarded);
        let mut s = Settings::defaults(dir.path());
        s.onboarded = true;
        s.save(&path).unwrap();
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains(r#""onboarded": true"#));
        assert!(Settings::load(&path, dir.path()).onboarded);
    }

    #[test]
    fn zip_output_defaults_to_folder_for_old_files_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"outputDir": "/x", "workers": 2}"#).unwrap();
        assert_eq!(
            Settings::load(&path, dir.path()).zip_output,
            ZipOutput::Folder
        );
        for mode in [ZipOutput::Single, ZipOutput::Zip, ZipOutput::Folder] {
            let mut s = Settings::defaults(dir.path());
            s.zip_output = mode;
            s.save(&path).unwrap();
            assert_eq!(Settings::load(&path, dir.path()).zip_output, mode);
        }
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains(r#""zipOutput": "folder""#));
        // An unknown value keeps the other fields and falls back to the folder mode.
        std::fs::write(&path, r#"{"workers": 3, "zipOutput": "tarball"}"#).unwrap();
        let s = Settings::load(&path, dir.path());
        assert_eq!(s.zip_output, ZipOutput::Folder);
        assert_eq!(s.workers, 3);
    }

    #[test]
    fn check_updates_defaults_to_true_for_old_files_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Settings::defaults(dir.path()).check_updates);
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"outputDir": "/x", "workers": 2}"#).unwrap();
        assert!(Settings::load(&path, dir.path()).check_updates);
        let mut s = Settings::defaults(dir.path());
        s.check_updates = false;
        s.save(&path).unwrap();
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains(r#""checkUpdates": false"#));
        assert!(!Settings::load(&path, dir.path()).check_updates);
    }

    #[test]
    fn the_speech_model_is_unset_in_old_files_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"outputDir": "/x", "workers": 2}"#).unwrap();
        let old = Settings::load(&path, dir.path());
        assert_eq!((old.audio.model, old.workers), (None, 2));
        for model in [None, Some(AudioModel::Standard), Some(AudioModel::Advanced)] {
            let mut s = Settings::defaults(dir.path());
            s.audio.model = model;
            s.save(&path).unwrap();
            assert_eq!(Settings::load(&path, dir.path()), s);
        }
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains(r#""model": "advanced""#));
    }

    #[test]
    fn the_graphics_card_follows_the_system_until_the_user_decides() {
        let load = |audio: &str| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.json");
            std::fs::write(&path, format!(r#"{{"workers": 3, "audio": {audio}}}"#)).unwrap();
            let settings = Settings::load(&path, dir.path());
            assert_eq!(settings.workers, 3, "{audio}");
            settings.audio.gpu_enabled()
        };
        assert_eq!(load("{}"), cfg!(windows));
        assert_eq!(load(r#"{"gpu": "x"}"#), cfg!(windows));
        assert!(load(r#"{"gpu": true}"#));
        assert!(!load(r#"{"gpu": false}"#));
    }

    #[test]
    fn an_unknown_speech_model_keeps_the_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for model in [r#""huge""#, "7", r#"{"name": "x"}"#] {
            let text = format!(r#"{{"workers": 3, "audio": {{"model": {model}, "x": 1}}}}"#);
            std::fs::write(&path, text).unwrap();
            assert_eq!(Settings::load(&path, dir.path()).workers, 3, "{model}");
        }
    }
}
