//! Runs the real helper. Tests that need a model use `OMNIMARK_AUDIO_TEST_MODEL` (CI: the tiny
//! Whisper model, never offered to users) and are skipped without it. `OMNIMARK_AUDIO_TEST_HELPER`
//! names another helper to test, such as a finished one for graphics cards.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use omnimark_core::audio::protocol::{Request, PROTOCOL_VERSION};
use omnimark_core::audio::{
    AudioError, AudioErrorKind, HelperTranscriber, Transcriber, Transcript,
};
use omnimark_core::CancelToken;

const HELPER: &str = env!("CARGO_BIN_EXE_omnimark-audio");
const RATE: usize = 16_000;
/// Several engines at once only slow each other down.
static ENGINE: Mutex<()> = Mutex::new(());

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn helper() -> PathBuf {
    std::env::var_os("OMNIMARK_AUDIO_TEST_HELPER").map_or(HELPER.into(), PathBuf::from)
}

fn run(model: &Path, audio: &Path) -> (Result<Transcript, AudioError>, Vec<f32>) {
    let helper = HelperTranscriber::new(helper(), model.into());
    let _alone = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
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
        "audio/opus.opus",
    ] {
        let (result, progress) = run(&model, &fixture(name));
        let transcript = result.unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(heard(&transcript), 5, "{name}: {transcript:?}");
        assert!(transcript.duration_ms.abs_diff(6_440) < 100, "{name}");
        assert!(!transcript.truncated, "{name}");
        assert!(progress.windows(2).all(|p| p[0] <= p[1]), "{name}");
        assert!(progress.last().is_some_and(|p| *p > 0.95), "{progress:?}");
        if name.ends_with(".mp3") {
            let title = "f67a499e-a7d0-4ca3-a49b-358bd934ae3e";
            assert_eq!(transcript.title.as_deref(), Some(title));
            assert_eq!(
                transcript.artist.as_deref(),
                Some("Artist Name Test String")
            );
            assert_eq!(transcript.album.as_deref(), Some("Album Name Test String"));
        }
    }
}

#[test]
fn the_processor_takes_over_when_the_graphics_card_fails() {
    let Some(model) = model() else { return };
    let _alone = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    // Starts, but answers nothing that a helper would.
    let broken = std::env::current_exe().unwrap();
    for gpu in ["does-not-exist".into(), broken] {
        let transcriber = HelperTranscriber::new(HELPER.into(), model.clone()).with_gpu(Some(gpu));
        // It is tried, and reported, only once.
        for reported in [true, false] {
            let audio = fixture("markitdown/files/test.wav");
            let result = transcriber.transcribe(&audio, &CancelToken::new(), &|_| {});
            let transcript = result.unwrap();
            assert_eq!(heard(&transcript), 5);
            assert_eq!(transcript.gpu_failed, reported);
        }
    }
}

/// 16 kHz and 16 kbit/s, and almost nothing is stored for the pause between the two halves.
#[test]
fn a_voice_message_is_transcribed() {
    let Some(model) = model() else { return };
    let (result, _) = run(&model, &fixture("audio/voice-message.opus"));
    let transcript = result.unwrap();
    assert_eq!(heard(&transcript), 5, "{transcript:?}");
    assert!(transcript.duration_ms.abs_diff(15_885) < 100);
    assert!(!transcript.truncated);
}

/// White noise of about -55 dB, louder than what the helper takes for silence.
fn noise(seconds: usize) -> Vec<f32> {
    let mut state = 1_u32;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as f32 / (1 << 23) as f32 - 1.0
    };
    (0..seconds * RATE).map(|_| next() * 0.0031).collect()
}

/// The spoken fixture as 16 kHz mono (it is 48 kHz stereo with 16 bits).
fn speech() -> Vec<f32> {
    let bytes = std::fs::read(fixture("markitdown/files/test.wav")).unwrap();
    let data = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
    let sample = |b: &[u8; 2]| f32::from(i16::from_le_bytes(*b)) / 32768.0;
    bytes[data..]
        .as_chunks::<12>()
        .0
        .iter()
        .map(|frames| frames.as_chunks().0.iter().map(sample).sum::<f32>() / 6.0)
        .collect()
}

fn write_wav(path: &Path, samples: &[f32]) {
    let length = samples.len() as u32 * 2;
    let rate = RATE as u32;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + length).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend(b"\x02\0\x10\0data");
    out.extend(length.to_le_bytes());
    for sample in samples {
        out.extend(((sample * 32767.0) as i16).to_le_bytes());
    }
    std::fs::write(path, out).unwrap();
}

#[test]
fn noise_gives_no_text() {
    let Some(model) = model() else { return };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("noise.wav");
    write_wav(&path, &noise(40));
    let transcript = run(&model, &path).0.unwrap();
    assert_eq!(transcript.segments, []);
    assert_eq!(transcript.duration_ms, 40_000);
}

#[test]
fn speech_after_long_noise_is_transcribed_at_its_time() {
    let Some(model) = model() else { return };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("late.wav");
    let mut samples = noise(130);
    samples.extend(speech());
    write_wav(&path, &samples);
    let transcript = run(&model, &path).0.unwrap();
    assert_eq!(heard(&transcript), 5, "{transcript:?}");
    // The noise before it is not transcribed, except for a few seconds at the most.
    assert!(transcript.segments[0].start_ms > 115_000, "{transcript:?}");
}

#[test]
fn a_hole_in_the_file_is_reported() {
    let Some(model) = model() else { return };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hole.flac");
    let mut bytes = std::fs::read(fixture("audio/count.flac")).unwrap();
    let length = bytes.len();
    bytes[length * 3 / 10..length * 6 / 10].fill(0x55);
    std::fs::write(&path, bytes).unwrap();
    let transcript = run(&model, &path).0.unwrap();
    assert!(transcript.truncated);
    assert!(transcript.duration_ms.abs_diff(6_440) < 100);
}

#[test]
fn a_damaged_recording_keeps_the_part_before_the_damage() {
    let Some(model) = model() else { return };
    let transcript = run(&model, &fixture("audio/truncated.flac")).0.unwrap();
    assert!(transcript.truncated);
    assert!((1..5).contains(&heard(&transcript)), "{transcript:?}");
}

fn is_running(name: &str) -> bool {
    let list = if cfg!(windows) {
        let filter = format!("IMAGENAME eq {name}.exe");
        Command::new("tasklist").args(["/FI", &filter]).output()
    } else {
        Command::new("ps").args(["-A", "-o", "comm="]).output()
    };
    String::from_utf8_lossy(&list.unwrap().stdout).contains(name)
}

#[test]
fn cancel_stops_the_helper() {
    let Some(model) = model() else { return };
    // A name of its own, to find the process; Linux shows 15 letters.
    let name = "omt-cancel-test";
    let dir = tempfile::tempdir().unwrap();
    let helper = dir
        .path()
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(self::helper(), &helper).unwrap();
    let audio = dir.path().join("long.wav");
    write_wav(&audio, &speech().repeat(10));
    let cancel = CancelToken::new();
    let remote = cancel.clone();
    let watcher = std::thread::spawn(move || {
        let start = Instant::now();
        while !is_running(name) && start.elapsed() < Duration::from_secs(20) {}
        let seen = is_running(name);
        remote.cancel();
        seen
    });
    let result = HelperTranscriber::new(helper, model).transcribe(&audio, &cancel, &|_| {});
    assert_eq!(result, Err(AudioError::Cancelled));
    assert!(watcher.join().unwrap(), "the helper was never seen running");
    assert!(!is_running(name));
}

#[test]
fn the_helper_exits_when_the_app_is_gone() {
    let Some(model) = model() else { return };
    let dir = tempfile::tempdir().unwrap();
    let audio = dir.path().join("long.wav");
    write_wav(&audio, &speech().repeat(10));
    let mut child = Command::new(helper())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let request = Request {
        protocol: PROTOCOL_VERSION,
        audio,
        model,
    };
    writeln!(stdin, "{}", serde_json::to_string(&request).unwrap()).unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(lines.next().unwrap().unwrap().contains("info"));
    drop(stdin);
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(5) {
            child.kill().unwrap();
            panic!("still running without the app");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!status.success());
    assert!(!lines.any(|line| line.unwrap().contains("done")));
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
    let mut surround = std::fs::read(fixture("audio/opus.opus")).unwrap();
    // Three channels, which need a mapping table this file does not have.
    let head = surround.windows(8).position(|w| w == b"OpusHead").unwrap();
    surround[head + 9] = 3;
    let channels = dir.path().join("channels.opus");
    std::fs::write(&channels, surround).unwrap();
    assert!(run(none, &channels).0.is_err());
    let mut header = std::fs::read(fixture("markitdown/files/test.wav")).unwrap();
    let format = header.windows(4).position(|w| w == b"fmt ").unwrap();
    header[format + 12..format + 16].copy_from_slice(&4_294_967_291_u32.to_le_bytes());
    let rate = dir.path().join("rate.wav");
    std::fs::write(&rate, header).unwrap();
    assert_eq!(kind(run(none, &rate).0), AudioErrorKind::Corrupt);
    let missing = dir.path().join("missing.wav");
    assert_eq!(kind(run(none, &missing).0), AudioErrorKind::Io);
    let wav = fixture("markitdown/files/test.wav");
    assert_eq!(kind(run(none, &wav).0), AudioErrorKind::Model);
    let junk = dir.path().join("junk.bin");
    std::fs::write(&junk, vec![7u8; 4096]).unwrap();
    assert_eq!(kind(run(&junk, &wav).0), AudioErrorKind::Model);
}
