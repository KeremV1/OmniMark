//! Runs the real helper. Tests that need a model use `OMNIMARK_AUDIO_TEST_MODEL` (CI: the tiny
//! Whisper model, never offered to users) and are skipped without it.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use omnimark_core::audio::{
    AudioError, AudioErrorKind, HelperTranscriber, Transcriber, Transcript,
};
use omnimark_core::CancelToken;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn run(model: &Path, audio: &Path) -> (Result<Transcript, AudioError>, Vec<f32>) {
    let helper = HelperTranscriber::new(env!("CARGO_BIN_EXE_omnimark-audio").into(), model.into());
    let seen = Mutex::new(Vec::new());
    let result = helper.transcribe(audio, &CancelToken::new(), &|f| {
        seen.lock().unwrap().push(f)
    });
    (result, seen.into_inner().unwrap())
}

fn kind(result: Result<Transcript, AudioError>) -> AudioErrorKind {
    match result {
        Err(AudioError::Engine { kind, .. }) => kind,
        other => panic!("{other:?}"),
    }
}

fn model() -> Option<PathBuf> {
    let model = std::env::var_os("OMNIMARK_AUDIO_TEST_MODEL").map(PathBuf::from);
    if model.is_none() {
        eprintln!("OMNIMARK_AUDIO_TEST_MODEL is not set; skipping");
    }
    model
}

/// How many of the numbers one to five were heard, as digits or as words.
fn heard(transcript: &Transcript) -> usize {
    let text: String = transcript
        .segments
        .iter()
        .map(|s| s.text.to_lowercase() + " ")
        .collect();
    [
        ("1", "one"),
        ("2", "two"),
        ("3", "three"),
        ("4", "four"),
        ("5", "five"),
    ]
    .iter()
    .filter(|(digit, word)| text.contains(digit) || text.contains(word))
    .count()
}

#[test]
fn every_format_is_transcribed() {
    let Some(model) = model() else { return };
    for name in [
        "markitdown/files/test.wav",
        "markitdown/files/test.mp3",
        "markitdown/files/test.m4a",
        "audio/alac.m4a",
        "audio/count.flac",
        "audio/count.ogg",
    ] {
        let (result, progress) = run(&model, &fixture(name));
        let transcript = result.unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(heard(&transcript), 5, "{name}: {transcript:?}");
        assert!(transcript.duration_ms.abs_diff(6_440) < 100, "{name}");
        assert!(!transcript.truncated, "{name}");
        assert!(progress.windows(2).all(|p| p[0] <= p[1]), "{name}");
    }
}

#[test]
fn a_damaged_recording_keeps_the_part_before_the_damage() {
    let Some(model) = model() else { return };
    let transcript = run(&model, &fixture("audio/truncated.flac")).0.unwrap();
    assert!(transcript.truncated);
    assert!((1..5).contains(&heard(&transcript)), "{transcript:?}");
}

#[test]
fn cancel_stops_the_helper() {
    let Some(model) = model() else { return };
    let helper = HelperTranscriber::new(env!("CARGO_BIN_EXE_omnimark-audio").into(), model);
    let cancel = CancelToken::new();
    let remote = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        remote.cancel();
    });
    let result = helper.transcribe(&fixture("markitdown/files/test.wav"), &cancel, &|_| {});
    assert_eq!(result, Err(AudioError::Cancelled));
}

#[test]
fn bad_input_has_a_clear_kind() {
    let dir = tempfile::tempdir().unwrap();
    let none = Path::new("missing.bin");
    let text = dir.path().join("not-audio.mp3");
    std::fs::write(&text, "plain text, no audio at all").unwrap();
    assert_eq!(kind(run(none, &text).0), AudioErrorKind::Corrupt);
    let m4a = std::fs::read(fixture("markitdown/files/test.m4a")).unwrap();
    let cut = dir.path().join("cut.m4a");
    std::fs::write(&cut, &m4a[..m4a.len() / 2]).unwrap();
    assert_eq!(kind(run(none, &cut).0), AudioErrorKind::Corrupt);
    let opus = fixture("audio/opus.opus");
    assert_eq!(kind(run(none, &opus).0), AudioErrorKind::UnsupportedFormat);
    let missing = dir.path().join("missing.wav");
    assert_eq!(kind(run(none, &missing).0), AudioErrorKind::Io);
    let wav = fixture("markitdown/files/test.wav");
    assert_eq!(kind(run(none, &wav).0), AudioErrorKind::Model);
    let junk = dir.path().join("junk.bin");
    std::fs::write(&junk, vec![7u8; 4096]).unwrap();
    assert_eq!(kind(run(&junk, &wav).0), AudioErrorKind::Model);
}
