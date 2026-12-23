//! Speech in audio files. The transcriber hears the text; this module lays it out as Markdown.

use crate::audio::{AudioError, AudioErrorKind, Segment, Transcript};
use crate::detect::is_ogg_opus;
use crate::error::{ConvertError, Result};
use crate::registry::{ConvertContext, Converter};
use crate::{Document, FileInfo, Input};

pub struct AudioConverter;

const EXTENSIONS: [&str; 5] = ["mp3", "m4a", "wav", "flac", "ogg"];
const MIME_TYPES: [&str; 5] = [
    "audio/mpeg",
    "audio/m4a",
    "audio/x-wav",
    "audio/x-flac",
    "audio/ogg",
];
/// Silence that starts a new paragraph.
const PAUSE_MS: u64 = 1_500;
/// A paragraph this long ends at the next end of a sentence.
const LONG_PARAGRAPH_MS: u64 = 60_000;
/// Recordings from this length on get a time in front of every paragraph.
const TIMES_FROM_MS: u64 = 5 * 60_000;
const HOUR_MS: u64 = 3_600_000;

pub const TRUNCATED_WARNING: &str =
    "Some of the audio could not be read; the transcript may be incomplete.";
pub const NO_SPEECH_WARNING: &str = "No speech was detected.";

impl Converter for AudioConverter {
    fn name(&self) -> &'static str {
        "audio"
    }

    fn reads_path(&self) -> bool {
        true
    }

    fn accepts(&self, info: &FileInfo) -> bool {
        info.has_extension(&EXTENSIONS)
            || info
                .mime
                .as_deref()
                .is_some_and(|m| MIME_TYPES.contains(&m))
    }

    fn convert(&self, input: &Input, ctx: &mut ConvertContext<'_>) -> Result<Document> {
        let audio = ctx
            .options
            .audio
            .as_ref()
            .ok_or(ConvertError::ModelRequired)?;
        let transcript = audio
            .transcriber
            .transcribe(&input.path, ctx.cancel, ctx.progress)
            .map_err(|error| match convert_error(error) {
                ConvertError::UnsupportedAudio if is_ogg_opus(&input.bytes) => {
                    ConvertError::UnsupportedOpus
                }
                error => error,
            })?;
        let stem = input
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(render(&transcript, &stem, &audio.no_speech_text))
    }
}

fn convert_error(error: AudioError) -> ConvertError {
    let AudioError::Engine { kind, message } = error else {
        return ConvertError::Cancelled;
    };
    match kind {
        AudioErrorKind::UnsupportedFormat => ConvertError::UnsupportedAudio,
        AudioErrorKind::Corrupt => ConvertError::Corrupt(message),
        AudioErrorKind::Io => ConvertError::Io(std::io::Error::other(message)),
        AudioErrorKind::Model => ConvertError::ModelUnusable(message),
        AudioErrorKind::Memory => ConvertError::OutOfMemory,
        AudioErrorKind::Cpu => ConvertError::UnsupportedCpu,
        AudioErrorKind::Helper => ConvertError::EngineFailed(message),
    }
}

fn render(transcript: &Transcript, stem: &str, no_speech_text: &str) -> Document {
    let title = one_line(transcript.title.as_deref().unwrap_or(stem));
    let mut blocks = vec![format!("# {}", escape_heading(&title))];
    for (label, value) in [("Artist", &transcript.artist), ("Album", &transcript.album)] {
        if let Some(value) = value {
            blocks.push(format!("{label}: {}", escape(value)));
        }
    }
    let paragraphs = paragraphs(&transcript.segments);
    let silent = paragraphs.is_empty();
    if silent {
        blocks.push(escape_paragraph(no_speech_text));
    }
    for (start_ms, text) in paragraphs {
        blocks.push(if transcript.duration_ms >= TIMES_FROM_MS {
            let time = clock(start_ms, transcript.duration_ms >= HOUR_MS);
            format!("**[{time}]** {}", escape(&text))
        } else {
            escape_paragraph(&text)
        });
    }
    let mut document = Document::new(blocks.join("\n\n"));
    document.title = Some(title);
    if silent {
        document.warn(NO_SPEECH_WARNING);
    }
    if transcript.truncated {
        document.warn(TRUNCATED_WARNING);
    }
    document
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Joins segments; a new paragraph starts after a pause, or at the first end of a sentence once
/// the paragraph is long.
fn paragraphs(segments: &[Segment]) -> Vec<(u64, String)> {
    let mut paragraphs: Vec<(u64, String)> = Vec::new();
    let mut previous_end = 0;
    for segment in segments {
        let text = one_line(&segment.text);
        if text.is_empty() {
            continue;
        }
        let pause = segment.start_ms.saturating_sub(previous_end) >= PAUSE_MS;
        previous_end = segment.end_ms;
        match paragraphs.last_mut() {
            Some((start, paragraph))
                if !pause
                    && !(segment.start_ms.saturating_sub(*start) >= LONG_PARAGRAPH_MS
                        && ends_sentence(paragraph)) =>
            {
                if needs_space(paragraph, &text) {
                    paragraph.push(' ');
                }
                paragraph.push_str(&text);
            }
            _ => paragraphs.push((segment.start_ms, text)),
        }
    }
    paragraphs
}

fn ends_sentence(text: &str) -> bool {
    text.trim_end_matches(['"', '\'', '”', '’', '»', ')', '」'])
        .ends_with(['.', '!', '?', '…', '。', '！', '？', '؟', '۔', '।'])
}

/// Chinese and Japanese are written without spaces between words.
fn needs_space(left: &str, right: &str) -> bool {
    let unspaced = |c: Option<char>| {
        c.is_some_and(|c| matches!(c, '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}'))
    };
    !(unspaced(left.chars().next_back()) && unspaced(right.chars().next()))
}

/// `MM:SS`, or `H:MM:SS` in recordings of an hour or more.
fn clock(ms: u64, hours: bool) -> String {
    let seconds = ms / 1000;
    let (minutes, seconds) = (seconds / 60, seconds % 60);
    if hours {
        format!("{}:{:02}:{seconds:02}", minutes / 60, minutes % 60)
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// Escapes characters that are Markdown anywhere in a line.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, ch) in text.char_indices() {
        if matches!(ch, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '~')
            || (ch == '&' && starts_entity(&text[i + 1..]))
        {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// True for what follows the `&` of `&amp;`, `&#39;` or `&#x27;`.
fn starts_entity(rest: &str) -> bool {
    rest.split_once(';').is_some_and(|(name, _)| {
        let name = name.strip_prefix('#').unwrap_or(name);
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// `escape`, plus number signs after a space at the end, which would close the heading.
fn escape_heading(text: &str) -> String {
    let mut out = escape(text);
    let before = out.trim_end_matches('#');
    if before.len() < out.len() && (before.is_empty() || before.ends_with(' ')) {
        out.insert(out.len() - 1, '\\');
    }
    out
}

/// `escape`, plus what is Markdown only at the start of a line (heading, quote, list).
fn escape_paragraph(text: &str) -> String {
    let mut out = escape(text);
    let digits = out.bytes().take_while(u8::is_ascii_digit).count();
    // A list marker needs a space or the end of the line after it.
    let marks_list = |length: usize| out[length..].is_empty() || out[length..].starts_with(' ');
    if out.starts_with(['#', '>', '=', '|'])
        || out.starts_with("--")
        || (out.starts_with(['+', '-']) && marks_list(1))
    {
        out.insert(0, '\\');
    } else if digits > 0 && out[digits..].starts_with(['.', ')']) && marks_list(digits + 1) {
        out.insert(digits, '\\');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use crate::assets::NullAssetSink;
    use crate::audio::{AudioOptions, Transcriber};
    use crate::cancel::CancelToken;
    use crate::error::ErrorKind;
    use crate::formats::{default_registry, RegistryConfig};
    use crate::ConvertOptions;

    fn segment(start_ms: u64, end_ms: u64, text: &str) -> Segment {
        Segment {
            start_ms,
            end_ms,
            text: text.into(),
        }
    }

    fn transcript(duration_ms: u64, segments: Vec<Segment>) -> Transcript {
        Transcript {
            duration_ms,
            segments,
            ..Transcript::default()
        }
    }

    #[test]
    fn a_short_recording_is_plain_paragraphs() {
        let t = transcript(
            20_000,
            vec![
                segment(0, 2_000, "Hello"),
                segment(2_100, 4_000, " there. "),
                segment(5_500, 9_000, "- After a pause"),
                segment(9_000, 9_500, "  "),
            ],
        );
        let doc = render(&t, "my_note", "-");
        assert_eq!(
            doc.markdown,
            "# my\\_note\n\nHello there.\n\n\\- After a pause"
        );
        assert_eq!(doc.title.as_deref(), Some("my_note"));
        assert!(doc.warnings.is_empty());
    }

    #[test]
    fn times_start_at_five_minutes_and_gain_hours_after_one() {
        let segments = vec![segment(0, 1_000, "a"), segment(299_000, 299_500, "1. b")];
        let md = |ms| render(&transcript(ms, segments.clone()), "t", "-").markdown;
        assert_eq!(md(299_999), "# t\n\na\n\n1\\. b");
        assert_eq!(md(300_000), "# t\n\n**[00:00]** a\n\n**[04:59]** 1. b");
        assert_eq!(md(3_599_999), md(300_000));
        assert_eq!(
            md(3_600_000),
            "# t\n\n**[0:00:00]** a\n\n**[0:04:59]** 1. b"
        );
        assert_eq!(clock(3_725_999, true), "1:02:05");
    }

    #[test]
    fn a_long_paragraph_ends_with_a_sentence() {
        let segments: Vec<Segment> = (0..10)
            .map(|i| {
                let text = if i == 7 { "end.”" } else { "word" };
                segment(i * 10_000, (i + 1) * 10_000, text)
            })
            .collect();
        let starts: Vec<u64> = paragraphs(&segments).iter().map(|p| p.0).collect();
        assert_eq!(starts, [0, 80_000]);
    }

    #[test]
    fn chinese_and_japanese_segments_join_without_a_space() {
        let joined = |a, b| {
            paragraphs(&[segment(0, 1, a), segment(1, 2, b)])[0]
                .1
                .clone()
        };
        assert_eq!(joined("今日は", "晴れ。"), "今日は晴れ。");
        assert_eq!(joined("çok", "iyi"), "çok iyi");
        assert_eq!(joined("да", "нет"), "да нет");
    }

    #[test]
    fn tags_silence_and_damage_are_shown() {
        let t = Transcript {
            title: Some("Song *1*".into()),
            artist: Some("A".into()),
            album: Some("B".into()),
            truncated: true,
            ..Transcript::default()
        };
        let doc = render(&t, "file", "Konuşma algılanmadı.");
        assert_eq!(
            doc.markdown,
            "# Song \\*1\\*\n\nArtist: A\n\nAlbum: B\n\nKonuşma algılanmadı."
        );
        assert_eq!(doc.warnings, [NO_SPEECH_WARNING, TRUNCATED_WARNING]);
        // The gap can be anywhere, so the warning must not promise the text before it is complete.
        assert_eq!(
            TRUNCATED_WARNING,
            "Some of the audio could not be read; the transcript may be incomplete."
        );
    }

    #[test]
    fn a_title_from_the_file_name_is_cleaned() {
        let doc = render(&transcript(0, Vec::new()), " my\u{a0}talk \n 2 ", "-");
        assert!(doc.markdown.starts_with("# my talk 2\n\n"));
        assert_eq!(doc.title.as_deref(), Some("my talk 2"));
    }

    #[test]
    fn only_what_markdown_would_read_is_escaped() {
        for (text, expected) in [
            ("3.5 million", "3.5 million"),
            ("-5 degrees", "-5 degrees"),
            ("+90 is Turkey", "+90 is Turkey"),
            ("3. third", "3\\. third"),
            ("3) third", "3\\) third"),
            ("1984.", "1984\\."),
            ("- item", "\\- item"),
            ("+", "\\+"),
            ("---", "\\---"),
            ("# one", "\\# one"),
            ("> said", "\\> said"),
            ("a <b> `c`", "a \\<b> \\`c\\`"),
            ("&amp; &lt; &#39; &#x27;", "\\&amp; \\&lt; \\&#39; \\&#x27;"),
            ("AT&T & co; R&D", "AT&T & co; R&D"),
        ] {
            assert_eq!(escape_paragraph(text), expected);
        }
    }

    #[test]
    fn a_number_sign_at_the_end_of_the_title_is_kept() {
        let heading = |stem| render(&transcript(0, Vec::new()), stem, "-").markdown;
        assert!(heading("Side #").starts_with("# Side \\#\n"));
        assert!(heading("Side ##").starts_with("# Side #\\#\n"));
        assert!(heading("In C#").starts_with("# In C#\n"));
    }

    #[test]
    fn sentences_end_in_other_scripts_too() {
        for text in [
            "Yes.",
            "他说：“好。”",
            "「はい。」",
            "هل؟",
            "ٹھیک ہے۔",
            "ठीक है।",
        ] {
            assert!(ends_sentence(text), "{text}");
        }
        assert!(!ends_sentence("and,"));
    }

    struct Fake(std::result::Result<Transcript, AudioError>);

    impl Transcriber for Fake {
        fn transcribe(
            &self,
            _: &Path,
            _: &CancelToken,
            progress: &(dyn Fn(f32) + Sync),
        ) -> std::result::Result<Transcript, AudioError> {
            progress(0.5);
            self.0.clone()
        }
    }

    fn convert(path: PathBuf, fake: Option<Fake>, limit: u64) -> Result<Document> {
        let options = ConvertOptions {
            max_file_size: limit,
            audio: fake.map(|fake| AudioOptions {
                transcriber: Arc::new(fake),
                no_speech_text: "-".into(),
            }),
            ..ConvertOptions::default()
        };
        let mut ctx = ConvertContext {
            options: &options,
            assets: &mut NullAssetSink,
            cancel: &CancelToken::new(),
            progress: &|_| {},
        };
        default_registry(&RegistryConfig::default()).convert_file(&path, &mut ctx)
    }

    #[test]
    fn a_file_over_the_size_limit_goes_to_the_transcriber_by_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("talk.MP3");
        std::fs::write(&path, vec![0xFFu8; 100]).unwrap();
        let heard = transcript(1_000, vec![segment(0, 900, "Hi.")]);
        let doc = convert(path.clone(), Some(Fake(Ok(heard))), 10).unwrap();
        assert_eq!(doc.markdown, "# talk\n\nHi.");
        let error = convert(path, None, 10).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ModelRequired);
    }

    #[test]
    fn an_opus_stream_only_the_engine_notices_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.ogg");
        // Another stream comes first, so the type of the file does not say Opus.
        let mut bytes = b"OggS".to_vec();
        bytes.resize(200, 0);
        bytes.extend_from_slice(b"OpusHead");
        std::fs::write(&path, bytes).unwrap();
        let refused = || Fake(Err(AudioError::new(AudioErrorKind::UnsupportedFormat, "x")));
        let error = convert(path, Some(refused()), 1_000).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnsupportedOpus);
        // The converter for documents gives the same reason (a real Opus file never reaches the engine).
        let opus =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/audio/opus.opus");
        let error = convert(opus, None, 1_000_000).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnsupportedOpus);
    }

    #[test]
    fn engine_errors_keep_their_meaning_and_never_fall_back_to_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not-audio.wav");
        std::fs::write(&path, "just text").unwrap();
        for (kind, expected) in [
            (
                AudioErrorKind::UnsupportedFormat,
                ErrorKind::UnsupportedAudio,
            ),
            (AudioErrorKind::Corrupt, ErrorKind::Corrupt),
            (AudioErrorKind::Io, ErrorKind::Io),
            (AudioErrorKind::Model, ErrorKind::ModelUnusable),
            (AudioErrorKind::Memory, ErrorKind::OutOfMemory),
            (AudioErrorKind::Cpu, ErrorKind::UnsupportedCpu),
            (AudioErrorKind::Helper, ErrorKind::EngineFailed),
        ] {
            let fake = Fake(Err(AudioError::new(kind, "x")));
            let error = convert(path.clone(), Some(fake), 1_000).unwrap_err();
            assert_eq!(error.kind(), expected);
        }
        let cancelled = convert(path, Some(Fake(Err(AudioError::Cancelled))), 1_000);
        assert_eq!(cancelled.unwrap_err().kind(), ErrorKind::Cancelled);
    }
}
