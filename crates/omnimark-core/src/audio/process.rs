//! Runs `omnimark-audio` for one file and collects its replies.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use super::protocol::{Reply, Request, PROTOCOL_VERSION};
use super::{AudioError, AudioErrorKind, Transcriber, Transcript};
use crate::cancel::CancelToken;

/// Path of the helper, for development and tests.
pub const HELPER_ENV: &str = "OMNIMARK_AUDIO_HELPER";
/// Longest line the helper may send.
const MAX_LINE: u64 = 1024 * 1024;
const POLL: Duration = Duration::from_millis(100);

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

pub struct HelperTranscriber {
    helper: PathBuf,
    model: PathBuf,
}

impl HelperTranscriber {
    pub fn new(helper: PathBuf, model: PathBuf) -> Self {
        Self { helper, model }
    }
}

/// Kills and reaps the helper on every way out.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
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
        let mut line = serde_json::to_string(&request).map_err(|e| helper_error(e.to_string()))?;
        line.push('\n');

        let mut command = Command::new(&self.helper);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let child = command
            .spawn()
            .map_err(|e| helper_error(format!("the audio helper did not start: {e}")))?;
        let mut running = Running(child);
        // Kept open until the end: the helper exits by itself when this pipe closes.
        let mut stdin = running.0.stdin.take().expect("stdin is piped");
        let stdout = running.0.stdout.take().expect("stdout is piped");
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|e| helper_error(format!("the audio helper stopped: {e}")))?;
        let result = collect(read_lines(stdout), cancel, progress);
        drop(running);
        drop(stdin);
        result
    }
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
    cancel: &CancelToken,
    progress: &(dyn Fn(f32) + Sync),
) -> Result<Transcript, AudioError> {
    let mut transcript = Transcript::default();
    let mut greeted = false;
    loop {
        if cancel.is_cancelled() {
            return Err(AudioError::Cancelled);
        }
        let line = match lines.recv_timeout(POLL) {
            Ok(Ok(line)) => line,
            Err(RecvTimeoutError::Timeout) => continue,
            Ok(Err(e)) => return Err(helper_error(format!("the audio helper stopped: {e}"))),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(helper_error("the audio helper stopped unexpectedly"))
            }
        };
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
        let result = collect(read_lines(endless), &CancelToken::new(), &|_| {});
        assert_eq!(kind(result), AudioErrorKind::Helper);
    }

    #[test]
    fn cancel_wins_over_a_silent_helper() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(collect(rx, &cancel, &|_| {}), Err(AudioError::Cancelled));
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
