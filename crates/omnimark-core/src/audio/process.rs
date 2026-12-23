//! Runs `omnimark-audio` for one file and collects its replies.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use super::protocol::{Reply, Request, GPU_ARG, PROTOCOL_VERSION};
use super::{AudioError, AudioErrorKind, Transcriber, Transcript};
use crate::cancel::CancelToken;

/// Path of the helper, for development and tests.
pub const HELPER_ENV: &str = "OMNIMARK_AUDIO_HELPER";
/// Longest line the helper may send.
const MAX_LINE: u64 = 1024 * 1024;
const POLL: Duration = Duration::from_millis(100);
/// The same for the helper that uses the graphics card.
pub const GPU_HELPER_ENV: &str = "OMNIMARK_AUDIO_GPU_HELPER";
/// A graphics driver can hang. Its first use prepares the card, which took 20 s here; after that
/// there is a sign of life every few seconds.
const GPU_SILENCE: Duration = Duration::from_secs(120);
/// For the question whether there is a card.
const GPU_ANSWER: Duration = Duration::from_secs(20);
const GPU_END: Duration = Duration::from_secs(5);

/// The bundled name first, then the name `cargo build` produces.
fn helper_file_names() -> [String; 2] {
    let suffix = std::env::consts::EXE_SUFFIX;
    [
        format!("omnimark-transcriber{suffix}"),
        format!("omnimark-audio{suffix}"),
    ]
}

/// `explicit` (the `HELPER_ENV` variable) wins; else the helper in `folder`, the folder of the
/// running program. The path may not exist: then every audio file fails with a clear error.
pub fn locate_helper(explicit: Option<OsString>, folder: &Path) -> PathBuf {
    if let Some(path) = explicit.filter(|value| !value.is_empty()) {
        return PathBuf::from(path);
    }
    let [bundled, built] = helper_file_names().map(|name| folder.join(name));
    if !bundled.is_file() && built.is_file() {
        return built;
    }
    bundled
}

/// The helper for graphics cards, if this package has one that can start here. Same rules as
/// `locate_helper`.
pub fn locate_gpu_helper(explicit: Option<OsString>, folder: &Path) -> Option<PathBuf> {
    let name = format!("omnimark-transcriber-gpu{}", std::env::consts::EXE_SUFFIX);
    let path = match explicit.filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => folder.join(name),
    };
    (path.is_file() && has_graphics_library()).then_some(path)
}

/// Without this library, which comes with the graphics driver, Windows would show an error window
/// when the helper starts.
#[cfg(windows)]
fn has_graphics_library() -> bool {
    std::env::var_os("SystemRoot").is_some_and(|root| {
        Path::new(&root)
            .join("System32")
            .join("vulkan-1.dll")
            .is_file()
    })
}

#[cfg(not(windows))]
fn has_graphics_library() -> bool {
    true
}

/// What a helper for graphics cards says about this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuState {
    NoCard,
    Card(String),
    /// The helper did not start, crashed or hangs, which is often the driver's fault.
    Broken,
}

pub fn gpu_state(helper: &Path) -> GpuState {
    ask_for_card(helper).unwrap_or(GpuState::Broken)
}

fn ask_for_card(helper: &Path) -> Option<GpuState> {
    let mut command = quiet(helper);
    // The helper exits by itself when this pipe closes.
    command.arg(GPU_ARG).stdin(Stdio::piped());
    let mut running = Running(Some(command.spawn().ok()?));
    let _stdin = running.child().stdin.take();
    let lines = read_lines(running.child().stdout.take()?);
    match lines.recv_timeout(GPU_ANSWER) {
        Ok(line) => {
            let name = line.ok()?.trim().to_string();
            // The name counts only if the helper also ends well.
            (!name.is_empty() && running.exit_code(GPU_END)? == 0).then_some(GpuState::Card(name))
        }
        Err(RecvTimeoutError::Timeout) => None,
        // It said nothing: without a card it ends with 1, after a crash with something else.
        Err(RecvTimeoutError::Disconnected) => {
            (running.exit_code(GPU_END)? == 1).then_some(GpuState::NoCard)
        }
    }
}

/// No console window, no messages of the engine.
fn quiet(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

pub struct HelperTranscriber {
    helper: PathBuf,
    model: PathBuf,
    gpu_helper: Option<PathBuf>,
    /// The graphics card did not work; the rest of the batch does not try it again.
    gpu_failed: AtomicBool,
}

impl HelperTranscriber {
    pub fn new(helper: PathBuf, model: PathBuf) -> Self {
        Self {
            helper,
            model,
            gpu_helper: None,
            gpu_failed: AtomicBool::new(false),
        }
    }

    /// Tries `helper` first, which uses the graphics card.
    pub fn with_gpu(mut self, helper: Option<PathBuf>) -> Self {
        self.gpu_helper = helper;
        self
    }
}

/// The file is to blame, not the graphics card: the processor would say the same.
fn is_about_the_file(error: &AudioError) -> bool {
    use AudioErrorKind::{Corrupt, Io, UnsupportedFormat};
    match error {
        AudioError::Cancelled => true,
        AudioError::Engine { kind, .. } => matches!(kind, Corrupt | Io | UnsupportedFormat),
    }
}

/// Ends the helper on every way out. `None` once it is gone.
struct Running(Option<Child>);

impl Running {
    fn child(&mut self) -> &mut Child {
        self.0.as_mut().expect("the helper runs")
    }

    /// Waits for the end: the exit code, -1 after a signal, or `None` if it does not end in time.
    fn exit_code(&mut self, limit: Duration) -> Option<i32> {
        let pause = POLL / 10;
        for _ in 0..=limit.as_millis() / pause.as_millis() {
            if let Ok(Some(status)) = self.child().try_wait() {
                self.0 = None;
                return Some(status.code().unwrap_or(-1));
            }
            std::thread::sleep(pause);
        }
        None
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let Some(child) = &mut self.0 else { return };
        let _ = child.kill();
        // Usually gone at once. One that is stuck in a graphics driver may take its time, and nobody
        // should wait for that.
        if self.exit_code(Duration::from_secs(1)).is_none() {
            if let Some(mut child) = self.0.take() {
                std::thread::spawn(move || child.wait());
            }
        }
    }
}

fn helper_error(message: impl Into<String>) -> AudioError {
    AudioError::new(AudioErrorKind::Helper, message)
}

impl Transcriber for HelperTranscriber {
    fn transcribe(
        &self,
        path: &Path,
        cancel: &CancelToken,
        progress: &(dyn Fn(f32) + Sync),
    ) -> Result<Transcript, AudioError> {
        let request = Request {
            protocol: PROTOCOL_VERSION,
            audio: std::path::absolute(path)
                .map_err(|e| AudioError::new(AudioErrorKind::Io, e.to_string()))?,
            model: self.model.clone(),
        };
        let mut gpu_failed = false;
        if let Some(helper) = &self.gpu_helper {
            if !self.gpu_failed.load(Ordering::Relaxed) {
                match run(helper, &request, Some(GPU_SILENCE), cancel, progress) {
                    Err(error) if !is_about_the_file(&error) => {
                        self.gpu_failed.store(true, Ordering::Relaxed);
                        // The processor starts from the beginning.
                        progress(0.0);
                        // A computer without a card is nothing to report.
                        let no_card = AudioErrorKind::Gpu;
                        gpu_failed =
                            !matches!(error, AudioError::Engine { kind, .. } if kind == no_card);
                    }
                    result => return result,
                }
            }
        }
        let transcript = run(&self.helper, &request, None, cancel, progress)?;
        Ok(Transcript {
            gpu_failed,
            ..transcript
        })
    }
}

/// One file with one helper. `silence`: how long it may say nothing before it counts as hanging.
fn run(
    helper: &Path,
    request: &Request,
    silence: Option<Duration>,
    cancel: &CancelToken,
    progress: &(dyn Fn(f32) + Sync),
) -> Result<Transcript, AudioError> {
    let mut line = serde_json::to_string(request).map_err(|e| helper_error(e.to_string()))?;
    line.push('\n');
    let child = quiet(helper)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| helper_error(format!("the audio helper did not start: {e}")))?;
    let mut running = Running(Some(child));
    // Kept open until the end: the helper exits by itself when this pipe closes.
    let mut stdin = running.child().stdin.take().expect("stdin is piped");
    let stdout = running.child().stdout.take().expect("stdout is piped");
    stdin
        .write_all(line.as_bytes())
        .and_then(|()| stdin.flush())
        .map_err(|e| helper_error(format!("the audio helper stopped: {e}")))?;
    let result = collect(read_lines(stdout), silence, cancel, progress);
    drop(running);
    drop(stdin);
    result
}

/// The next line, or `None` at the end. A longer one than the helper ever sends is an error, so a
/// broken helper cannot fill the memory.
fn read_line(reader: &mut impl BufRead) -> Option<std::io::Result<String>> {
    let mut line = String::new();
    match reader.take(MAX_LINE).read_line(&mut line) {
        Ok(0) => None,
        Ok(_) if line.len() as u64 == MAX_LINE && !line.ends_with('\n') => {
            Some(Err(std::io::Error::other("its reply is too long")))
        }
        Ok(_) => Some(Ok(line)),
        Err(error) => Some(Err(error)),
    }
}

/// Reads lines on a thread of their own, so waiting for one never delays a cancel.
fn read_lines(stdout: impl Read + Send + 'static) -> Receiver<std::io::Result<String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        while let Some(line) = read_line(&mut reader) {
            let failed = line.is_err();
            if tx.send(line).is_err() || failed {
                break;
            }
        }
    });
    rx
}

fn collect(
    lines: Receiver<std::io::Result<String>>,
    silence: Option<Duration>,
    cancel: &CancelToken,
    progress: &(dyn Fn(f32) + Sync),
) -> Result<Transcript, AudioError> {
    let mut transcript = Transcript::default();
    let mut greeted = false;
    // Counted in polls, because a clock would go on while the computer sleeps.
    let mut silent = Duration::ZERO;
    loop {
        if cancel.is_cancelled() {
            return Err(AudioError::Cancelled);
        }
        let line = match lines.recv_timeout(POLL) {
            Ok(Ok(line)) => line,
            Err(RecvTimeoutError::Timeout) => {
                silent += POLL;
                if silence.is_some_and(|limit| silent >= limit) {
                    return Err(helper_error("the audio helper does not answer"));
                }
                continue;
            }
            Ok(Err(e)) => return Err(helper_error(format!("the audio helper stopped: {e}"))),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(helper_error("the audio helper stopped unexpectedly"))
            }
        };
        silent = Duration::ZERO;
        let reply: Reply = serde_json::from_str(&line)
            .map_err(|_| helper_error("the audio helper sent an unreadable reply"))?;
        match reply {
            Reply::Error { kind, message } => return Err(AudioError::new(kind, message)),
            Reply::Info {
                protocol,
                title,
                artist,
                album,
            } => {
                if protocol != PROTOCOL_VERSION {
                    return Err(helper_error("the audio helper has a different version"));
                }
                greeted = true;
                transcript.title = title;
                transcript.artist = artist;
                transcript.album = album;
            }
            _ if !greeted => return Err(helper_error("the audio helper skipped its greeting")),
            Reply::Progress { fraction } => progress(fraction),
            Reply::Segment(segment) => transcript.segments.push(segment),
            Reply::Done {
                duration_ms,
                truncated,
            } => {
                transcript.duration_ms = duration_ms;
                transcript.truncated = truncated;
                return Ok(transcript);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const INFO: &str = r#"{"type":"info","protocol":1,"title":"T","artist":null,"album":null}"#;

    fn run(text: &str) -> (Result<Transcript, AudioError>, Vec<f32>) {
        let seen = Mutex::new(Vec::new());
        let result = collect(
            read_lines(std::io::Cursor::new(text.to_string())),
            None,
            &CancelToken::new(),
            &|f| seen.lock().unwrap().push(f),
        );
        (result, seen.into_inner().unwrap())
    }

    fn kind(result: Result<Transcript, AudioError>) -> AudioErrorKind {
        match result {
            Err(AudioError::Engine { kind, .. }) => kind,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn collects_a_whole_conversation() {
        let (result, progress) = run(&format!(
            "{INFO}\n{}\n{}\n{}\n",
            r#"{"type":"segment","startMs":0,"endMs":900,"text":" One."}"#,
            r#"{"type":"progress","fraction":0.5}"#,
            r#"{"type":"done","durationMs":1000,"truncated":true}"#
        ));
        let transcript = result.unwrap();
        assert_eq!(transcript.title.as_deref(), Some("T"));
        assert_eq!(transcript.segments[0].text, " One.");
        assert_eq!((transcript.duration_ms, transcript.truncated), (1000, true));
        assert_eq!(progress, [0.5]);
    }

    #[test]
    fn a_crash_nonsense_or_wrong_version_is_a_helper_error() {
        let segment = r#"{"type":"segment","startMs":0,"endMs":900,"text":"x"}"#;
        for text in [
            String::new(),
            format!("{INFO}\n{segment}\n"),
            format!("{INFO}\nggml: hello\n"),
            format!("{segment}\n"),
            INFO.replace("\"protocol\":1", "\"protocol\":2"),
        ] {
            assert_eq!(kind(run(&text).0), AudioErrorKind::Helper, "{text}");
        }
    }

    #[test]
    fn the_helpers_own_errors_keep_their_kind() {
        let (result, _) = run(r#"{"type":"error","kind":"cpu","message":"no AVX2"}"#);
        assert_eq!(kind(result), AudioErrorKind::Cpu);
    }

    #[test]
    fn an_endless_reply_is_an_error() {
        let endless = std::io::repeat(b'x');
        let result = collect(read_lines(endless), None, &CancelToken::new(), &|_| {});
        assert_eq!(kind(result), AudioErrorKind::Helper);
    }

    #[test]
    fn cancel_wins_over_a_silent_helper() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(
            collect(rx, None, &cancel, &|_| {}),
            Err(AudioError::Cancelled)
        );
    }

    #[test]
    fn a_hanging_helper_is_an_error_only_with_a_limit() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let limit = Some(Duration::from_millis(1));
        let result = collect(rx, limit, &CancelToken::new(), &|_| {});
        assert_eq!(kind(result), AudioErrorKind::Helper);
    }

    #[test]
    fn only_problems_with_the_file_are_final_on_the_graphics_card() {
        use AudioErrorKind::*;
        let is_final = |kind| is_about_the_file(&AudioError::new(kind, "x"));
        assert!([UnsupportedFormat, Corrupt, Io].into_iter().all(is_final));
        assert!(![Model, Memory, Cpu, Gpu, Helper].into_iter().any(is_final));
        assert!(is_about_the_file(&AudioError::Cancelled));
    }

    #[test]
    fn the_graphics_helper_must_exist() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(locate_gpu_helper(None, dir.path()), None);
        assert_eq!(locate_gpu_helper(Some("missing".into()), dir.path()), None);
        assert_eq!(gpu_state(Path::new("does-not-exist")), GpuState::Broken);
        let suffix = std::env::consts::EXE_SUFFIX;
        let bundled = dir.path().join(format!("omnimark-transcriber-gpu{suffix}"));
        std::fs::write(&bundled, "").unwrap();
        let expected = has_graphics_library().then_some(bundled);
        assert_eq!(locate_gpu_helper(None, dir.path()), expected);
    }

    #[test]
    fn the_helper_is_found_by_variable_bundled_name_or_build_name() {
        let dir = tempfile::tempdir().unwrap();
        let [bundled, built] = helper_file_names().map(|name| dir.path().join(name));
        assert_eq!(locate_helper(Some("x".into()), dir.path()), Path::new("x"));
        assert_eq!(locate_helper(Some("".into()), dir.path()), bundled);
        std::fs::write(&built, "").unwrap();
        assert_eq!(locate_helper(None, dir.path()), built);
        std::fs::write(&bundled, "").unwrap();
        assert_eq!(locate_helper(None, dir.path()), bundled);
    }

    #[test]
    fn a_missing_helper_is_reported() {
        let t = HelperTranscriber::new("does-not-exist".into(), "m.bin".into());
        assert_eq!(
            kind(t.transcribe(Path::new("a.mp3"), &CancelToken::new(), &|_| {})),
            AudioErrorKind::Helper
        );
    }
}
