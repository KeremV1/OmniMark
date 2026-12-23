//! Whisper: one loaded model and its settings. Whisper invents text for noise and guesses a
//! language for it, so the places without speech are found first and never transcribed.

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;

use omnimark_core::audio::{AudioError, AudioErrorKind, Segment};
use whisper_rs::{
    get_lang_str, FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters,
    WhisperState,
};

use crate::chunk::{self, quietest};
use crate::resample::RATE;

/// Whisper refuses very short input; shorter pieces are padded with silence.
const MIN_SAMPLES: usize = RATE as usize * 11 / 10;
/// What Whisper looks at in one go.
const WINDOW: usize = RATE as usize * 30;
/// Kept around speech, for a word that crosses the edge of a window.
const MARGIN: usize = RATE as usize * 2;
/// Above this probability of "no speech" a window may be only noise. Measured with the tiny and
/// small models: noise 0.91 and more, one spoken second in the middle of a window 0.66 and less.
const NO_SPEECH: f32 = 0.9;
/// The language is kept for the whole file only if the model is this sure of it. Clear speech
/// gives 0.97 and more, noise 0.7 and less.
const SURE_SPEECH: f32 = 0.5;
const SURE_LANGUAGE: f32 = 0.8;

pub struct Engine {
    state: WhisperState,
    threads: i32,
    no_speech_token: usize,
    /// Detected in the first clear speech and kept for the rest of the file.
    language: Option<&'static str>,
}

/// What the model says about one window.
#[derive(Debug, Clone, Copy)]
struct Look {
    no_speech: f32,
    language: i32,
    language_share: f32,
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
            no_speech_token: context.token_nosp() as usize,
            language: None,
        })
    }

    /// Text of one piece; times are relative to its start. `progress` gets `0..=100`.
    pub fn transcribe(
        &mut self,
        samples: &[f32],
        progress: impl Fn(i32) + Clone + 'static,
    ) -> Result<Vec<Segment>, AudioError> {
        let mut segments = Vec::new();
        let looks = samples
            .chunks(WINDOW)
            .map(|window| self.look(window))
            .collect::<Result<Vec<_>, _>>()?;
        for windows in speech_runs(&looks) {
            if self.language.is_none() {
                self.language = sure_language(&looks[windows.clone()]).and_then(get_lang_str);
            }
            let range = with_margin(&windows, samples.len());
            let (start, length, total) = (range.start, range.len(), samples.len());
            let progress = progress.clone();
            let report = move |percent: i32| {
                let done = start + length * percent.clamp(0, 100) as usize / 100;
                progress((done * 100 / total) as i32);
            };
            let offset = start as u64 * 1000 / u64::from(RATE);
            for segment in self.decode(&samples[range], report)? {
                segments.push(Segment {
                    start_ms: offset + segment.start_ms,
                    end_ms: offset + segment.end_ms,
                    text: segment.text,
                });
            }
        }
        Ok(segments)
    }

    /// Looks at one window. `None`: no speech in it.
    fn look(&mut self, window: &[f32]) -> Result<Option<Look>, AudioError> {
        let first = self.look_at(window)?;
        if first.no_speech <= NO_SPEECH {
            return Ok(Some(first));
        }
        // Speech that begins late in a window is easy to miss; the second half alone brings it
        // forward.
        let second = self.look_at(&window[window.len() / 2..])?;
        Ok((second.no_speech <= NO_SPEECH).then_some(second))
    }

    fn look_at(&mut self, samples: &[f32]) -> Result<Look, AudioError> {
        let filled = with_background(samples);
        let threads = self.threads as usize;
        self.state
            .pcm_to_mel(&filled, threads)
            .map_err(engine_error)?;
        let (language, shares) = self.state.lang_detect(0, threads).map_err(engine_error)?;
        // `lang_detect` decodes only the start token. That is where the model answers whether
        // anyone speaks; `no_speech_probability` of a segment is read too late and is always 0.
        let logits = self.state.get_logits().map_err(engine_error)?;
        Ok(Look {
            no_speech: probability(logits, self.no_speech_token),
            language,
            language_share: shares.get(language as usize).copied().unwrap_or(0.0),
        })
    }

    fn decode(
        &mut self,
        samples: &[f32],
        progress: impl FnMut(i32) + 'static,
    ) -> Result<Vec<Segment>, AudioError> {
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
            .full(params, &padded(samples))
            .map_err(engine_error)?;

        let length_ms = samples.len() as u64 * 1000 / u64::from(RATE);
        let mut segments = Vec::new();
        for segment in self.state.as_iter() {
            let text = segment.to_str_lossy().map_err(engine_error)?;
            let text = text.trim();
            if !is_spoken(text) {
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
        Ok(segments)
    }
}

fn engine_error(e: whisper_rs::WhisperError) -> AudioError {
    AudioError::new(AudioErrorKind::Helper, e.to_string())
}

fn padded(samples: &[f32]) -> Cow<'_, [f32]> {
    if samples.len() >= MIN_SAMPLES {
        return samples.into();
    }
    let mut padded = samples.to_vec();
    padded.resize(MIN_SAMPLES, 0.0);
    padded.into()
}

/// Fills a short window with its own background. Whisper would add zeros, and noise that stops all
/// at once looks like speech to it. The quietest place is repeated forwards and backwards, so there
/// are no jumps.
fn with_background(samples: &[f32]) -> Cow<'_, [f32]> {
    if samples.len() >= WINDOW {
        return samples.into();
    }
    let middle = quietest(samples);
    let around = chunk::WINDOW / 2;
    let quiet = &samples[middle.saturating_sub(around)..(middle + around).min(samples.len())];
    let background = quiet.iter().rev().chain(quiet).copied().cycle();
    let mut filled = samples.to_vec();
    filled.extend(background.take(WINDOW - samples.len()));
    filled.into()
}

/// Softmax of one entry.
fn probability(logits: &[f32], token: usize) -> f32 {
    let max = logits.iter().copied().fold(f32::MIN, f32::max);
    let sum: f32 = logits.iter().map(|l| (l - max).exp()).sum();
    logits.get(token).map_or(0.0, |l| (l - max).exp() / sum)
}

/// Neighbouring windows with speech, taken together.
fn speech_runs(looks: &[Option<Look>]) -> Vec<Range<usize>> {
    let mut runs: Vec<Range<usize>> = Vec::new();
    for (i, _) in looks.iter().enumerate().filter(|(_, l)| l.is_some()) {
        match runs.last_mut() {
            Some(run) if run.end == i => run.end = i + 1,
            _ => runs.push(i..i + 1),
        }
    }
    runs
}

/// The samples of a run of windows and a little around them.
fn with_margin(windows: &Range<usize>, length: usize) -> Range<usize> {
    let start = (windows.start * WINDOW).saturating_sub(MARGIN);
    start..(windows.end * WINDOW + MARGIN).min(length)
}

/// The language of the first window where someone clearly speaks one.
fn sure_language(looks: &[Option<Look>]) -> Option<i32> {
    looks
        .iter()
        .flatten()
        .find(|l| l.no_speech < SURE_SPEECH && l.language_share >= SURE_LANGUAGE)
        .map(|l| l.language)
}

/// False for marks and sound descriptions such as "...", "\u{266a}", "[BLANK_AUDIO]" and "(music)".
fn is_spoken(text: &str) -> bool {
    let described = [('(', ')'), ('[', ']'), ('*', '*')]
        .iter()
        .any(|(open, close)| {
            text.strip_prefix(*open)
                .and_then(|t| t.strip_suffix(*close))
                .is_some_and(|inner| !inner.contains([*open, *close]))
        });
    !described && text.contains(char::is_alphanumeric)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(no_speech: f32, language: i32, language_share: f32) -> Option<Look> {
        Some(Look {
            no_speech,
            language,
            language_share,
        })
    }

    #[test]
    fn only_neighbouring_speech_is_joined() {
        let speech = look(0.1, 0, 0.9);
        assert_eq!(speech_runs(&[]), []);
        assert_eq!(speech_runs(&[None, None]), []);
        assert_eq!(speech_runs(&[speech, speech, None, speech]), [0..2, 3..4]);
        let length = 4 * WINDOW - 5;
        assert_eq!(with_margin(&(0..4), length), 0..length);
        assert_eq!(
            with_margin(&(1..2), length),
            WINDOW - MARGIN..2 * WINDOW + MARGIN
        );
    }

    #[test]
    fn the_language_is_kept_only_when_someone_clearly_speaks() {
        let (noise, unclear) = (look(0.7, 3, 0.4), look(0.8, 3, 0.95));
        assert_eq!(sure_language(&[None, noise, unclear]), None);
        let looks = [None, noise, unclear, look(0.01, 7, 0.99)];
        assert_eq!(sure_language(&looks), Some(7));
    }

    #[test]
    fn a_short_window_is_filled_with_its_own_background() {
        let mut samples = vec![0.5; 3 * RATE as usize];
        // The quiet place rises, so a jump at a seam would show.
        let quiet = RATE as usize..2 * RATE as usize;
        for (i, sample) in samples[quiet].iter_mut().enumerate() {
            *sample = i as f32 * 1e-6;
        }
        let filled = with_background(&samples);
        assert_eq!(filled.len(), WINDOW);
        assert_eq!(filled[..samples.len()], samples);
        let added = &filled[samples.len()..];
        assert!(added.iter().all(|s| *s < 0.02));
        assert!(added.windows(2).all(|w| (w[0] - w[1]).abs() < 2e-6));
        assert_eq!(with_background(&vec![0.1; WINDOW + 7]).len(), WINDOW + 7);
        assert_eq!(with_background(&[0.1]).len(), WINDOW);
    }

    #[test]
    fn probability_is_a_softmax() {
        assert!((probability(&[1.0, 1.0, 1.0, 1.0], 2) - 0.25).abs() < 1e-6);
        assert!(probability(&[0.0, 50.0], 1) > 0.999);
        assert_eq!(probability(&[0.0], 5), 0.0);
    }

    #[test]
    fn marks_and_sound_descriptions_are_not_speech() {
        for text in [
            "",
            "...",
            "\u{266a} \u{266a}",
            "[BLANK_AUDIO]",
            "(sad music)",
            "*sighs*",
        ] {
            assert!(!is_spoken(text), "{text}");
        }
        for text in [
            "9",
            "Evet.",
            "(Laughs) Yes.",
            "(a) or (b)",
            "Çok iyi (sanırım)",
        ] {
            assert!(is_spoken(text), "{text}");
        }
    }
}
