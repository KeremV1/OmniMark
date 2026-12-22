//! Whisper: one loaded model and its settings.

use std::path::Path;

use omnimark_core::audio::{AudioError, AudioErrorKind, Segment};
use whisper_rs::{
    get_lang_str, FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters,
    WhisperState,
};

use crate::resample::RATE;

/// Whisper refuses very short input; shorter pieces are padded with silence.
const MIN_SAMPLES: usize = RATE as usize * 11 / 10;

pub struct Engine {
    state: WhisperState,
    threads: i32,
    /// Detected in the first piece with speech and kept for the rest of the file.
    language: Option<&'static str>,
}

/// The instructions the x64 build uses (ggml's defaults with `GGML_NATIVE=OFF`).
pub fn cpu_supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("f16c")
            && std::arch::is_x86_feature_detected!("bmi2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        true
    }
}

impl Engine {
    pub fn load(model: &Path) -> Result<Self, AudioError> {
        whisper_rs::install_logging_hooks();
        let mut params = WhisperContextParameters::default();
        params.use_gpu(false);
        let context = WhisperContext::new_with_params(model, params)
            .map_err(|e| AudioError::new(AudioErrorKind::Model, e.to_string()))?;
        let state = context
            .create_state()
            .map_err(|e| AudioError::new(AudioErrorKind::Memory, e.to_string()))?;
        Ok(Self {
            state,
            threads: num_cpus::get_physical().clamp(1, 8) as i32,
            language: None,
        })
    }

    /// Text of one piece; times are relative to its start. `progress` gets `0..=100`.
    pub fn transcribe(
        &mut self,
        mut samples: Vec<f32>,
        progress: impl FnMut(i32) + 'static,
    ) -> Result<Vec<Segment>, AudioError> {
        let length_ms = samples.len() as u64 * 1000 / u64::from(RATE);
        if samples.len() < MIN_SAMPLES {
            samples.resize(MIN_SAMPLES, 0.0);
        }
        let mut params = FullParams::new(SamplingStrategy::BeamSearch {
            beam_size: 5,
            patience: -1.0,
        });
        params.set_n_threads(self.threads);
        params.set_language(Some(self.language.unwrap_or("auto")));
        // Text carried over from earlier audio can trap the model in a loop.
        params.set_no_context(true);
        params.set_n_max_text_ctx(0);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_progress_callback_safe(progress);
        self.state
            .full(params, &samples)
            .map_err(|e| AudioError::new(AudioErrorKind::Helper, e.to_string()))?;

        let mut segments = Vec::new();
        for segment in self.state.as_iter() {
            let text = segment
                .to_str_lossy()
                .map_err(|e| AudioError::new(AudioErrorKind::Helper, e.to_string()))?;
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            // Centiseconds; may be a little past the end of the audio.
            let ms = |t: i64| (t.max(0) as u64 * 10).min(length_ms);
            segments.push(Segment {
                start_ms: ms(segment.start_timestamp()),
                end_ms: ms(segment.end_timestamp()),
                text: text.to_string(),
            });
        }
        if self.language.is_none() && !segments.is_empty() {
            self.language = get_lang_str(self.state.full_lang_id_from_state());
        }
        Ok(segments)
    }
}
