//! Whisper: one loaded model and its settings. Whisper invents text for noise and guesses a
//! language for it. So clear noise is not transcribed, and text that is typical of noise is dropped.
//! When in doubt the text is kept, and clean speech is not slowed down.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

use omnimark_core::audio::{AudioError, AudioErrorKind, Segment};
use whisper_rs::{
    get_lang_str, FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters,
    WhisperState,
};

use crate::chunk::{self, quietest};
use crate::level::is_steady;
use crate::resample::RATE;

/// Whisper refuses very short input; shorter pieces are padded with silence.
const MIN_SAMPLES: usize = RATE as usize * 11 / 10;
/// What Whisper looks at in one go.
const WINDOW: usize = RATE as usize * 30;
/// Kept around speech, for a word that crosses the edge of a window.
const MARGIN: usize = RATE as usize * 2;
/// From this probability of "no speech" on, nobody speaks. Measured with the Standard model: speech
/// in loud noise 0.94 and less, noise 0.98 and more. The Advanced model always says 0.
const NO_SPEECH: f32 = 0.95;
/// The language is kept for the whole file only if the model is this sure of it. Clear speech
/// gives 0.97 and more, noise mostly 0.7 and less.
const SURE_SPEECH: f32 = 0.5;
const SURE_LANGUAGE: f32 = 0.8;
/// The same for a window as steady as noise, where the model is sometimes sure of a wrong one.
const SURE_LANGUAGE_IN_NOISE: f32 = 0.9;
/// Text for noise fills the whole 30 s that Whisper looks at. A sentence after a long pause has the
/// pause in its segment, but ends when it is over.
const SPARSE_MS: usize = 29_000;
/// A segment of so many tokens with hardly a different one is the model caught in a loop.
const LOOP_TOKENS: usize = 64;
/// Progress of a piece for each window that is only looked at, in percent.
const LOOK_PERCENT: usize = 5;

pub struct Engine {
    state: WhisperState,
    threads: i32,
    no_speech_token: usize,
    end_token: i32,
    language: Language,
}

/// The language of the first text, until the model is sure of one. On `auto` it could change with
/// every piece.
#[derive(Default)]
struct Language {
    code: Option<&'static str>,
    sure: bool,
}

impl Language {
    fn looked(&mut self, look: &Look, steady: bool) {
        let enough = if steady {
            SURE_LANGUAGE_IN_NOISE
        } else {
            SURE_LANGUAGE
        };
        if !self.sure && look.no_speech < SURE_SPEECH && look.language_share >= enough {
            self.code = get_lang_str(look.language);
            self.sure = self.code.is_some();
        }
    }

    fn decoded(&mut self, code: Option<&'static str>) {
        self.code = self.code.or(code);
    }
}

/// What the model says about one window.
#[derive(Debug, Clone, Copy)]
struct Look {
    no_speech: f32,
    language: i32,
    language_share: f32,
}

/// What to do with a window.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Sound {
    /// Not decoded.
    Noise,
    /// Decoded, but a few words for a long time are not believed.
    Unclear,
    Speech,
}

impl Look {
    /// The Advanced model never says "no speech", but it is not sure of the language of noise.
    fn sound(&self, steady: bool) -> Sound {
        if self.no_speech >= NO_SPEECH {
            Sound::Noise
        } else if steady && self.language_share < SURE_LANGUAGE {
            Sound::Unclear
        } else {
            Sound::Speech
        }
    }
}

impl Engine {
    /// `gpu`: the graphics device to use, by its position; `None` for the processor.
    pub fn load(model: &Path, gpu: Option<i32>) -> Result<Self, AudioError> {
        whisper_rs::install_logging_hooks();
        let mut params = WhisperContextParameters::default();
        params.use_gpu(gpu.is_some());
        params.gpu_device(gpu.unwrap_or_default());
        // Faster on a graphics card, slower on the processor.
        params.flash_attn(gpu.is_some());
        let context = WhisperContext::new_with_params(model, params)
            .map_err(|e| AudioError::new(AudioErrorKind::Model, e.to_string()))?;
        let state = context
            .create_state()
            .map_err(|e| AudioError::new(AudioErrorKind::Memory, e.to_string()))?;
        Ok(Self {
            state,
            threads: num_cpus::get_physical().clamp(1, 8) as i32,
            no_speech_token: context.token_nosp() as usize,
            end_token: context.token_eot(),
            language: Language::default(),
        })
    }

    /// Text of one piece; times are relative to its start. `progress` gets `0..=100`.
    pub fn transcribe(
        &mut self,
        samples: &[f32],
        progress: impl Fn(i32) + Clone + 'static,
    ) -> Result<Vec<Segment>, AudioError> {
        // Which windows may have speech. Once the language is known, only what sounds like noise is
        // looked at, so clean speech is not slowed down.
        let mut windows = Vec::new();
        let mut looked = 0;
        for window in samples.chunks(WINDOW) {
            let mut sound = Sound::Speech;
            if !self.language.sure || is_steady(window) {
                sound = self.look(window)?;
                looked += LOOK_PERCENT;
                progress(looked as i32);
            }
            windows.push(sound);
        }
        let mut segments = Vec::new();
        for run in runs_to_decode(&windows) {
            let range = with_margin(&run, samples.len());
            let (start, length, total) = (range.start, range.len(), samples.len());
            let progress = progress.clone();
            let report = move |percent: i32| {
                let done = start + length * percent.clamp(0, 100) as usize / 100;
                progress((looked + done * (100 - looked) / total) as i32);
            };
            let offset = start as u64 * 1000 / u64::from(RATE);
            for mut segment in self.decode(&samples[range], report)? {
                segment.start_ms += offset;
                segment.end_ms += offset;
                let window = segment.start_ms as usize * RATE as usize / 1000 / WINDOW;
                if windows[window.min(windows.len() - 1)] == Sound::Unclear && is_sparse(&segment) {
                    continue;
                }
                let detected = self.state.full_lang_id_from_state();
                self.language.decoded(get_lang_str(detected));
                segments.push(segment);
            }
        }
        Ok(segments)
    }

    fn look(&mut self, window: &[f32]) -> Result<Sound, AudioError> {
        // Speech that begins late in a window is easy to miss; the second half alone brings it
        // forward.
        for part in [window, &window[window.len() / 2..]] {
            let look = self.look_at(part)?;
            self.language.looked(&look, is_steady(window));
            let sound = look.sound(is_steady(window));
            if sound != Sound::Noise {
                return Ok(sound);
            }
        }
        Ok(Sound::Noise)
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
        params.set_language(Some(self.language.code.unwrap_or("auto")));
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
            let tokens: Vec<i32> = (0..segment.n_tokens())
                .filter_map(|i| segment.get_token(i))
                .map(|token| token.token_id())
                .filter(|id| *id < self.end_token)
                .collect();
            if is_loop(&tokens) || !is_spoken(text) {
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

/// Neighbouring windows that may have speech, taken together.
fn runs_to_decode(windows: &[Sound]) -> Vec<Range<usize>> {
    let mut runs: Vec<Range<usize>> = Vec::new();
    for (i, sound) in windows.iter().enumerate() {
        if *sound == Sound::Noise {
            continue;
        }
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

/// True for a few words that are said to take very long, such as "Thank you." for 30 s of noise.
fn is_sparse(segment: &Segment) -> bool {
    let length_ms = segment.end_ms.saturating_sub(segment.start_ms) as usize;
    length_ms >= SPARSE_MS && segment.text.chars().count() * 1000 < 2 * length_ms
}

/// True for text that only repeats itself, which Whisper makes of music and noise.
fn is_loop(tokens: &[i32]) -> bool {
    let different: HashSet<_> = tokens.iter().collect();
    tokens.len() >= LOOP_TOKENS && different.len() * 10 < tokens.len()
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

    #[test]
    fn only_neighbouring_speech_is_joined() {
        use Sound::{Noise, Speech, Unclear};
        assert_eq!(runs_to_decode(&[]), []);
        assert_eq!(runs_to_decode(&[Noise, Noise]), []);
        assert_eq!(
            runs_to_decode(&[Speech, Unclear, Noise, Speech]),
            [0..2, 3..4]
        );
        let length = 4 * WINDOW - 5;
        assert_eq!(with_margin(&(0..4), length), 0..length);
        assert_eq!(
            with_margin(&(1..2), length),
            WINDOW - MARGIN..2 * WINDOW + MARGIN
        );
    }

    #[test]
    fn the_language_stays_until_the_model_is_sure_of_another() {
        let id = |code| whisper_rs::get_lang_id(code).unwrap();
        let look = |no_speech, code, language_share| Look {
            no_speech,
            language: id(code),
            language_share,
        };
        let mut language = Language::default();
        for unclear in [
            look(0.7, "nn", 0.4),
            look(0.8, "nn", 0.95),
            look(0.1, "nn", 0.7),
        ] {
            language.looked(&unclear, false);
        }
        assert_eq!(language.code, None);
        language.decoded(Some("ru"));
        language.decoded(Some("tr"));
        assert_eq!((language.code, language.sure), (Some("ru"), false));
        // Measured for noisy Russian speech.
        language.looked(&look(0.0, "en", 0.82), true);
        assert_eq!((language.code, language.sure), (Some("ru"), false));
        language.looked(&look(0.01, "tr", 0.93), true);
        language.looked(&look(0.01, "en", 0.99), false);
        assert_eq!((language.code, language.sure), (Some("tr"), true));
    }

    #[test]
    fn a_window_is_left_out_only_if_there_is_clearly_no_speech() {
        let sound = |no_speech, language_share, steady| {
            let language = 0;
            Look {
                no_speech,
                language,
                language_share,
            }
            .sound(steady)
        };
        // The highest values measured for speech in loud noise, and the lowest for noise alone.
        assert_eq!(sound(0.930, 0.9, true), Sound::Speech);
        assert_eq!(sound(0.937, 0.7, true), Sound::Unclear);
        assert_eq!(sound(0.977, 0.7, true), Sound::Noise);
        // A single word between pauses often has no clear language.
        assert_eq!(sound(0.2, 0.3, false), Sound::Speech);
    }

    #[test]
    fn a_few_words_for_a_long_time_are_sparse() {
        let sparse = |end_ms, text: &str| {
            is_sparse(&Segment {
                start_ms: 0,
                end_ms,
                text: text.into(),
            })
        };
        assert!(sparse(29_980, "Thank you.") && sparse(29_980, "\u{a1}Suscr\u{ed}bete al canal!"));
        assert!(!sparse(2_000, "Thank you."));
        // The pause before a sentence belongs to its segment.
        assert!(!sparse(24_500, "Please do not forget to close the door."));
        assert!(!sparse(26_900, "My mother is leaving the hospital today."));
        assert!(!sparse(30_000, &"slowly spoken words ".repeat(5)));
    }

    #[test]
    fn only_a_long_repetition_is_a_loop() {
        let repeated = |n: i32| (0..n).map(|i| i % 3).collect::<Vec<_>>();
        assert!(is_loop(&repeated(200)));
        assert!(!is_loop(&repeated(20)) && !is_loop(&[]));
        assert!(!is_loop(&(0..200).collect::<Vec<_>>()));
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
