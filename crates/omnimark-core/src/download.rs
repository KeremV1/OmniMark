//! Downloads pinned model files with progress and cancellation, checks their SHA-256 and installs
//! them atomically. Only `fetch` uses the network, and it runs only when the user asks for it.

use std::ffi::OsString;
use std::fs::{File, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::cancel::CancelToken;

pub const MODELS_ENV: &str = "OMNIMARK_MODELS_DIR";
/// Same as the Tauri identifier, so the CLI and the app share one models folder.
pub const APP_IDENTIFIER: &str = "io.github.keremv1.omnimark";
const CHUNK: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(100);
/// Not a limit for downloads in practice: it only ends a reader thread that still waits for a
/// silent server after its download was cancelled or given up.
const MAX_BODY_TIME: Duration = Duration::from_secs(24 * 3600);
/// Time a new `.part` file has to get its lock before it can count as abandoned.
const LOCK_GRACE: Duration = Duration::from_secs(10);
/// The same where files cannot be locked: the time since the last write has to decide.
const NO_LOCK_GRACE: Duration = Duration::from_secs(3600);
/// Free space that must remain after a download.
const SPARE_SPACE: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFile {
    pub name: &'static str,
    pub url: &'static str,
    /// Lower-case hex SHA-256.
    pub sha256: &'static str,
    pub size: u64,
}

/// `<local data>/io.github.keremv1.omnimark/models` (Windows: `%LOCALAPPDATA%\…`).
pub fn default_models_root() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join(APP_IDENTIFIER).join("models"))
}

/// `--models-dir` > `OMNIMARK_MODELS_DIR` (non-empty) > the platform default.
pub fn resolve_models_root(
    explicit: Option<PathBuf>,
    env: Option<OsString>,
    default: Option<PathBuf>,
) -> Option<PathBuf> {
    explicit
        .or_else(|| env.filter(|value| !value.is_empty()).map(PathBuf::from))
        .or(default)
}

pub(crate) fn has_size(path: &Path, size: u64) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("download failed: {0}")]
    Network(String),
    #[error("{file} has an unexpected size ({actual} bytes)")]
    Size { file: String, actual: u64 },
    #[error("{file} failed the SHA-256 check")]
    Checksum { file: String },
    #[error("not enough disk space: {needed} bytes needed, {available} available")]
    DiskSpace { needed: u64, available: u64 },
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("download cancelled")]
    Cancelled,
}

/// Downloads every file of `files` that is not already present and verified.
pub fn fetch(
    dir: &Path,
    files: &[ModelFile],
    cancel: &CancelToken,
    progress: &dyn Fn(DownloadProgress),
) -> Result<(), DownloadError> {
    fetch_with(dir, files, cancel, progress, Timeouts::default())
}

/// Network timeouts of one download. A slow link may take hours for a large model, so only
/// silence counts: a server that sends nothing for `stall` fails the download.
#[derive(Clone, Copy)]
struct Timeouts {
    connect: Duration,
    recv_response: Duration,
    stall: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(20),
            recv_response: Duration::from_secs(30),
            stall: Duration::from_secs(60),
        }
    }
}

fn fetch_with(
    dir: &Path,
    files: &[ModelFile],
    cancel: &CancelToken,
    progress: &dyn Fn(DownloadProgress),
    timeouts: Timeouts,
) -> Result<(), DownloadError> {
    if cancel.is_cancelled() {
        return Err(DownloadError::Cancelled);
    }
    std::fs::create_dir_all(dir)?;
    remove_stale_parts(dir);
    let total: u64 = files.iter().map(|file| file.size).sum();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(timeouts.connect))
        .timeout_recv_response(Some(timeouts.recv_response))
        .timeout_recv_body(Some(MAX_BODY_TIME))
        .build()
        .into();
    let mut missing = Vec::with_capacity(files.len());
    for file in files {
        let present = verify_unless(&dir.join(file.name), file, &|| cancel.is_cancelled())?;
        missing.push(!present.ok_or(DownloadError::Cancelled)?);
    }
    // A file system that cannot tell its free space does not block the download.
    if let Ok(available) = fs4::available_space(dir) {
        check_space(missing_size(files, &missing), available)?;
    }
    let mut done = 0u64;
    for (file, missing) in files.iter().zip(missing) {
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        if !missing {
            done += file.size;
            progress(DownloadProgress {
                downloaded: done,
                total,
            });
            continue;
        }
        let (agent, url, limit) = (agent.clone(), file.url, file.size + 1);
        let request = move || {
            let response = agent
                .get(url)
                .call()
                .map_err(|e| std::io::Error::other(format!("{url}: {e}")))?;
            Ok(response
                .into_body()
                .into_with_config()
                .limit(limit)
                .reader())
        };
        let mut reader = WatchedReader::new(request, timeouts.stall);
        let base = done;
        install(&mut reader, dir, file, cancel, &mut |written| {
            progress(DownloadProgress {
                downloaded: base + written,
                total,
            })
        })
        .map_err(|error| full_disk(error, total - done, dir))?;
        done += file.size;
    }
    // Again, for a part that was too young at the start: the user interrupted and tried again.
    remove_stale_parts(dir);
    progress(DownloadProgress {
        downloaded: total,
        total,
    });
    Ok(())
}

/// Bytes still to download; `missing` has one entry per file.
fn missing_size(files: &[ModelFile], missing: &[bool]) -> u64 {
    files
        .iter()
        .zip(missing)
        .filter(|(_, missing)| **missing)
        .map(|(file, _)| file.size)
        .sum()
}

/// The files must fit with a little room to spare; nothing is needed when they are all present.
fn check_space(needed: u64, available: u64) -> Result<(), DownloadError> {
    let with_spare = needed + SPARE_SPACE;
    if needed > 0 && available < with_spare {
        return Err(DownloadError::DiskSpace {
            needed: with_spare,
            available,
        });
    }
    Ok(())
}

/// Turns the write error of a disk that filled up during the download into `DiskSpace`; `left` is
/// the size of the files not yet installed.
fn full_disk(error: DownloadError, left: u64, dir: &Path) -> DownloadError {
    match error {
        DownloadError::Io(e)
            if matches!(e.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded) =>
        {
            DownloadError::DiskSpace {
                needed: left + SPARE_SPACE,
                available: fs4::available_space(dir).unwrap_or(0),
            }
        }
        other => other,
    }
}

/// Runs `open` and reads what it returns on a thread of its own, because a blocked connection or
/// network read cannot be interrupted.
/// While nothing arrives, `read` returns `Interrupted` every `POLL` (so the caller can check for
/// a cancel) and `TimedOut` once the silence reaches `stall`. Silence is counted in empty polls,
/// not by the clock, which goes on while the computer sleeps.
struct WatchedReader {
    blocks: Receiver<std::io::Result<Vec<u8>>>,
    current: Vec<u8>,
    used: usize,
    empty_polls: u32,
    stall: Duration,
}

impl WatchedReader {
    fn new<R: Read>(
        open: impl FnOnce() -> std::io::Result<R> + Send + 'static,
        stall: Duration,
    ) -> Self {
        let (tx, blocks) = std::sync::mpsc::sync_channel(4);
        std::thread::spawn(move || {
            let mut inner = match open() {
                Ok(inner) => inner,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            loop {
                let mut block = vec![0u8; CHUNK];
                let result = match inner.read(&mut block) {
                    Ok(n) => {
                        block.truncate(n);
                        Ok(block)
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => Err(e),
                };
                let last = !matches!(&result, Ok(block) if !block.is_empty());
                if tx.send(result).is_err() || last {
                    break;
                }
            }
        });
        Self {
            blocks,
            current: Vec::new(),
            used: 0,
            empty_polls: 0,
            stall,
        }
    }
}

impl Read for WatchedReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.used == self.current.len() {
            self.current = match self.blocks.recv_timeout(POLL) {
                Ok(result) => result?,
                Err(RecvTimeoutError::Timeout) => {
                    self.empty_polls += 1;
                    if POLL * self.empty_polls < self.stall {
                        return Err(ErrorKind::Interrupted.into());
                    }
                    return Err(std::io::Error::new(
                        ErrorKind::TimedOut,
                        "the server stopped sending data",
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => Vec::new(),
            };
            self.used = 0;
            self.empty_polls = 0;
        }
        let n = out.len().min(self.current.len() - self.used);
        out[..n].copy_from_slice(&self.current[self.used..self.used + n]);
        self.used += n;
        Ok(n)
    }
}

/// Size and SHA-256 of an existing file; `Ok(false)` when it is missing or different.
pub fn verify(path: &Path, file: &ModelFile) -> std::io::Result<bool> {
    Ok(verify_unless(path, file, &|| false)? == Some(true))
}

/// `verify`, or `None` as soon as `stop` returns true: hashing a large model takes a while.
fn verify_unless(
    path: &Path,
    file: &ModelFile,
    stop: &dyn Fn() -> bool,
) -> std::io::Result<Option<bool>> {
    if !has_size(path, file.size) {
        return Ok(Some(false));
    }
    let mut input = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; CHUNK];
    loop {
        if stop() {
            return Ok(None);
        }
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(Some(hex(&hasher.finalize()) == file.sha256))
}

/// Removes what killed downloads left behind in all model folders. Cheap, never waits, ignores
/// errors and leaves running downloads (of any process) alone; meant for the start of the app.
pub fn remove_abandoned_parts(models_root: &Path) {
    let folders = [
        #[cfg(feature = "ocr")]
        crate::ocr::models::OCRS_DIR,
        #[cfg(feature = "audio")]
        crate::audio::models::WHISPER_DIR,
    ];
    for folder in folders {
        remove_stale_parts(&models_root.join(folder));
    }
}

/// Best effort: removes the abandoned `.part` files in `dir`.
fn remove_stale_parts(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_str().is_some_and(is_part_name) {
            let _ = remove_if_abandoned(&entry.path());
        }
    }
}

/// `<model file>.<pid>-<nanos>.part`, the names `install` gives.
fn is_part_name(name: &str) -> bool {
    let number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    name.strip_suffix(".part")
        .and_then(|rest| rest.rsplit_once('.'))
        .and_then(|(model, id)| Some((model, id.split_once('-')?)))
        .is_some_and(|(model, (pid, nanos))| !model.is_empty() && number(pid) && number(nanos))
}

/// A running download holds the lock of its part; the system frees it when the process ends.
fn remove_if_abandoned(path: &Path) -> std::io::Result<()> {
    // Some network file systems give an exclusive lock only to a writer.
    let part = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    // Not from the folder listing: on Windows that keeps the old time while a file is written.
    let age = part.metadata()?.modified()?.elapsed().unwrap_or_default();
    if age < LOCK_GRACE {
        return Ok(());
    }
    match part.try_lock() {
        Ok(()) => std::fs::remove_file(path),
        Err(TryLockError::Error(_)) if age >= NO_LOCK_GRACE => std::fs::remove_file(path),
        Err(_) => Ok(()),
    }
}

/// Streams `reader` into a unique `<dir>/<name>.<pid>-<nanos>.part`, checks it, then renames it into place. The
/// partial file is removed on any failure, including cancellation.
pub(crate) fn install(
    reader: &mut dyn Read,
    dir: &Path,
    file: &ModelFile,
    cancel: &CancelToken,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<(), DownloadError> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let part = dir.join(format!("{}.{}-{nanos}.part", file.name, std::process::id()));
    // `_locked` lives until after the rename, so no cleanup can take the finished part.
    let result = write_checked(reader, &part, file, cancel, on_bytes).and_then(|_locked| {
        std::fs::rename(&part, dir.join(file.name)).map_err(DownloadError::from)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// Returns the written file, still open and locked.
fn write_checked(
    reader: &mut dyn Read,
    part: &Path,
    file: &ModelFile,
    cancel: &CancelToken,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<File, DownloadError> {
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(part)?;
    // Marks the part as in use. Without lock support the cleanup goes by its age.
    let _ = out.try_lock();
    let mut hasher = Sha256::new();
    let mut written = 0u64;
    let mut buffer = vec![0u8; CHUNK];
    loop {
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        let n = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(DownloadError::Network(e.to_string())),
        };
        written += n as u64;
        if written > file.size {
            return Err(DownloadError::Size {
                file: file.name.to_string(),
                actual: written,
            });
        }
        hasher.update(&buffer[..n]);
        out.write_all(&buffer[..n])?;
        on_bytes(written);
    }
    if written != file.size {
        return Err(DownloadError::Size {
            file: file.name.to_string(),
            actual: written,
        });
    }
    if hex(&hasher.finalize()) != file.sha256 {
        return Err(DownloadError::Checksum {
            file: file.name.to_string(),
        });
    }
    out.sync_all()?;
    // Writing a large file out takes a while; a cancel in that time still counts.
    if cancel.is_cancelled() {
        return Err(DownloadError::Cancelled);
    }
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Instant;

    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }

    fn model(name: &'static str, url: &'static str, data: &[u8]) -> ModelFile {
        ModelFile {
            name,
            url,
            sha256: leak(hex(&Sha256::digest(data))),
            size: data.len() as u64,
        }
    }

    /// The longest a test server waits for its client: a mistake must fail a test, not hang it.
    const PATIENCE: Duration = Duration::from_secs(30);

    fn accept(listener: &std::net::TcpListener) -> std::net::TcpStream {
        listener.set_nonblocking(true).unwrap();
        let started = Instant::now();
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    assert!(started.elapsed() < PATIENCE, "no client connected");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("{e}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        stream.set_write_timeout(Some(PATIENCE)).unwrap();
        stream
    }

    /// Serves `bodies` to consecutive connections over plain HTTP.
    fn serve(bodies: Vec<Vec<u8>>) -> (String, std::thread::JoinHandle<()>) {
        let response = |body: Vec<u8>| {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            [head.into_bytes(), body].concat()
        };
        serve_raw(bodies.into_iter().map(response).collect(), || {})
    }

    /// Sends each response as it is to one connection, then calls `sent` and closes it.
    fn serve_raw(
        responses: Vec<Vec<u8>>,
        mut sent: impl FnMut() + Send + 'static,
    ) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for response in responses {
                let mut stream = accept(&listener);
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap() == 0 {
                        break;
                    }
                    request.push(byte[0]);
                }
                stream.write_all(&response).unwrap();
                sent();
            }
        });
        (format!("http://{address}"), handle)
    }

    /// For `serve_raw`: keeps the connection open without sending anything until the returned
    /// sender is dropped.
    fn stay_silent() -> (std::sync::mpsc::Sender<()>, impl FnMut() + Send + 'static) {
        let (client_done, done) = std::sync::mpsc::channel();
        let wait = move || {
            let _ = done.recv_timeout(PATIENCE);
        };
        (client_done, wait)
    }

    /// Downloads from a server that sends `response` and then goes silent; the cancel comes while
    /// the client waits. Returns the folder and the time from the cancel to the end.
    fn cancel_while_waiting(response: &[u8]) -> (tempfile::TempDir, Duration) {
        let cancel = CancelToken::new();
        let user = cancel.clone();
        let (tx, cancelled_at) = std::sync::mpsc::channel();
        let (client_done, mut wait) = stay_silent();
        // Cancelling from the server makes sure that the client has connected before.
        let (base, server) = serve_raw(vec![response.to_vec()], move || {
            std::thread::sleep(Duration::from_millis(200));
            tx.send(Instant::now()).unwrap();
            user.cancel();
            wait();
        });
        let files = [model("c.bin", leak(format!("{base}/c.bin")), &[7u8; 100])];
        let dir = tempfile::tempdir().unwrap();
        let result = fetch(dir.path(), &files, &cancel, &|_| {});
        let ended = Instant::now();
        drop(client_done);
        assert!(
            matches!(result, Err(DownloadError::Cancelled)),
            "{result:?}"
        );
        server.join().unwrap();
        (dir, ended - cancelled_at.recv().unwrap())
    }

    fn part_files(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".part"))
            .collect()
    }

    #[test]
    fn models_root_resolution_order() {
        let flag = Some(PathBuf::from("flag"));
        let env = Some(OsString::from("env"));
        let default = Some(PathBuf::from("default"));
        assert_eq!(
            resolve_models_root(flag.clone(), env.clone(), default.clone()),
            flag
        );
        assert_eq!(
            resolve_models_root(None, env, default.clone()),
            Some(PathBuf::from("env"))
        );
        assert_eq!(
            resolve_models_root(None, Some(OsString::new()), default.clone()),
            default
        );
        assert!(
            default_models_root().is_some_and(|p| p.ends_with("io.github.keremv1.omnimark/models"))
        );
    }

    #[test]
    fn install_is_atomic_and_rejects_bad_checksums_sizes_and_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let data = b"model bytes".as_slice();
        let good = model("m.onnx", "unused", data);
        let cancel = CancelToken::new();
        install(&mut &data[..], dir.path(), &good, &cancel, &mut |_| {}).unwrap();
        assert_eq!(std::fs::read(dir.path().join("m.onnx")).unwrap(), data);
        assert!(verify(&dir.path().join("m.onnx"), &good).unwrap());

        let bad_sum = ModelFile {
            name: "b.onnx",
            sha256: leak("0".repeat(64)),
            ..good
        };
        assert!(matches!(
            install(&mut &data[..], dir.path(), &bad_sum, &cancel, &mut |_| {}),
            Err(DownloadError::Checksum { .. })
        ));
        let too_long = ModelFile {
            name: "c.onnx",
            size: 3,
            ..good
        };
        assert!(matches!(
            install(&mut &data[..], dir.path(), &too_long, &cancel, &mut |_| {}),
            Err(DownloadError::Size { .. })
        ));
        let cancelled = CancelToken::new();
        cancelled.cancel();
        let d = ModelFile {
            name: "d.onnx",
            ..good
        };
        assert!(matches!(
            install(&mut &data[..], dir.path(), &d, &cancelled, &mut |_| {}),
            Err(DownloadError::Cancelled)
        ));
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["m.onnx"], "no partial or failed files may remain");
    }

    #[test]
    fn fetch_downloads_with_progress_then_skips_verified_files() {
        let (a, b) = (vec![1u8; 70_000], vec![2u8; 10]);
        let (base, server) = serve(vec![a.clone(), b.clone()]);
        let files = [
            model("a.onnx", leak(format!("{base}/a.onnx")), &a),
            model("b.onnx", leak(format!("{base}/b.onnx")), &b),
        ];
        let dir = tempfile::tempdir().unwrap();
        let seen = Mutex::new(Vec::new());
        fetch(dir.path(), &files, &CancelToken::new(), &|p| {
            seen.lock().unwrap().push(p)
        })
        .unwrap();
        server.join().unwrap();
        let seen = seen.into_inner().unwrap();
        assert!(seen.windows(2).all(|w| w[0].downloaded <= w[1].downloaded));
        assert_eq!(
            seen.last(),
            Some(&DownloadProgress {
                downloaded: 70_010,
                total: 70_010
            })
        );
        // The server is gone: a second fetch must not connect at all.
        fetch(dir.path(), &files, &CancelToken::new(), &|_| {}).unwrap();
    }

    #[test]
    fn stalled_download_times_out_and_leaves_no_part_file() {
        let head =
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nabc".to_vec();
        let (client_done, wait) = stay_silent();
        let (base, server) = serve_raw(vec![head], wait);
        let data = vec![7u8; 100];
        let files = [model("s.onnx", leak(format!("{base}/s.onnx")), &data)];
        let dir = tempfile::tempdir().unwrap();
        let timeouts = Timeouts {
            connect: Duration::from_secs(1),
            recv_response: Duration::from_secs(1),
            stall: Duration::from_secs(1),
        };
        // The server closes the connection only after this, so nothing else can end the download.
        let result = fetch_with(dir.path(), &files, &CancelToken::new(), &|_| {}, timeouts);
        drop(client_done);
        assert!(
            matches!(&result, Err(DownloadError::Network(e)) if e.contains("stopped sending")),
            "{result:?}"
        );
        assert!(part_files(dir.path()).is_empty());
        server.join().unwrap();
    }

    #[test]
    fn short_body_is_rejected_without_leftovers() {
        let data = vec![5u8; 100];
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789"
            .to_vec();
        let (base, server) = serve_raw(vec![head], || {});
        let files = [model("t.onnx", leak(format!("{base}/t.onnx")), &data)];
        let dir = tempfile::tempdir().unwrap();
        let result = fetch(dir.path(), &files, &CancelToken::new(), &|_| {});
        assert!(
            matches!(result, Err(DownloadError::Size { .. })),
            "{result:?}"
        );
        assert!(part_files(dir.path()).is_empty());
        assert!(!dir.path().join("t.onnx").exists());
        server.join().unwrap();
    }

    #[test]
    fn http_error_for_second_file_keeps_the_first_and_leaves_no_part_file() {
        let a = vec![1u8; 20];
        let ok = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            a.len()
        );
        let mut first = ok.into_bytes();
        first.extend_from_slice(&a);
        let second =
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
        let (base, server) = serve_raw(vec![first, second], || {});
        let b = vec![2u8; 20];
        let files = [
            model("a.onnx", leak(format!("{base}/a.onnx")), &a),
            model("b.onnx", leak(format!("{base}/b.onnx")), &b),
        ];
        let dir = tempfile::tempdir().unwrap();
        let result = fetch(dir.path(), &files, &CancelToken::new(), &|_| {});
        assert!(
            matches!(result, Err(DownloadError::Network(_))),
            "{result:?}"
        );
        assert!(verify(&dir.path().join("a.onnx"), &files[0]).unwrap());
        assert!(!dir.path().join("b.onnx").exists());
        assert!(part_files(dir.path()).is_empty());
        server.join().unwrap();
    }

    #[test]
    fn cancel_after_the_last_byte_leaves_no_file() {
        struct CancelsAtEnd<'a>(&'a [u8], CancelToken);
        impl Read for CancelsAtEnd<'_> {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(out)?;
                if n == 0 {
                    self.1.cancel();
                }
                Ok(n)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let data = b"model bytes".as_slice();
        let file = model("m.bin", "unused", data);
        let cancel = CancelToken::new();
        let mut reader = CancelsAtEnd(data, cancel.clone());
        let result = install(&mut reader, dir.path(), &file, &cancel, &mut |_| {});
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn cancel_stops_a_silent_download_at_once() {
        let (dir, waited) = cancel_while_waiting(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nabc",
        );
        assert!(waited < Duration::from_secs(2), "{waited:?}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn cancel_stops_a_download_the_server_has_not_answered_yet() {
        let (dir, waited) = cancel_while_waiting(b"");
        assert!(waited < Duration::from_secs(2), "{waited:?}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// Creates `name` in `dir`, last written `age` seconds ago.
    fn aged(dir: &Path, name: &str, age: u64) -> PathBuf {
        let path = dir.join(name);
        let time = std::time::SystemTime::now() - Duration::from_secs(age);
        File::create(&path).unwrap().set_modified(time).unwrap();
        path
    }

    #[test]
    fn abandoned_parts_are_removed_even_when_young_and_other_files_stay() {
        let dir = tempfile::tempdir().unwrap();
        let old = 2 * 3600;
        let abandoned = [
            aged(dir.path(), "a.bin.12-345.part", 60),
            aged(dir.path(), "a.bin.13-345.part", old),
        ];
        let kept = [
            // Another process may be about to lock this one.
            aged(dir.path(), "a.bin.14-345.part", 0),
            aged(dir.path(), "a.bin", old),
            aged(dir.path(), "movie.mkv.part", old),
            aged(dir.path(), "a.bin.12-x.part", old),
            aged(dir.path(), "12-345.part", old),
        ];
        remove_stale_parts(dir.path());
        for path in abandoned {
            assert!(!path.exists(), "{}", path.display());
        }
        for path in kept {
            assert!(path.exists(), "{}", path.display());
        }
    }

    #[cfg(all(feature = "ocr", feature = "audio"))]
    #[test]
    fn the_cleanup_covers_every_model_folder_and_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        remove_abandoned_parts(&root.path().join("missing"));
        let part = |folder: &str| {
            std::fs::create_dir_all(root.path().join(folder)).unwrap();
            aged(&root.path().join(folder), "a.bin.12-345.part", 60)
        };
        let (ocr, speech) = (part("ocrs"), part("whisper"));
        let (top, other) = (part(""), part("other"));
        remove_abandoned_parts(root.path());
        assert!(!ocr.exists() && !speech.exists());
        assert!(top.exists() && other.exists());
    }

    #[test]
    fn checking_a_file_stops_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        let data = vec![1u8; 3 * CHUNK];
        let file = model("a.bin", "unused", &data);
        let path = dir.path().join("a.bin");
        std::fs::write(&path, &data).unwrap();
        let asked = std::cell::Cell::new(0);
        let stop = || asked.replace(asked.get() + 1) == 1;
        assert_eq!(verify_unless(&path, &file, &stop).unwrap(), None);
        assert_eq!(asked.get(), 2, "after the first block");
        assert!(verify(&path, &file).unwrap());
    }

    #[test]
    fn a_disk_that_fills_up_during_a_download_is_reported_as_full() {
        let dir = tempfile::tempdir().unwrap();
        for kind in [ErrorKind::StorageFull, ErrorKind::QuotaExceeded] {
            let error = full_disk(std::io::Error::from(kind).into(), 1000, dir.path());
            assert!(
                matches!(error, DownloadError::DiskSpace { needed, .. } if needed == 1000 + SPARE_SPACE),
                "{error}"
            );
        }
        let denied = std::io::Error::from(ErrorKind::PermissionDenied).into();
        assert!(matches!(
            full_disk(denied, 1000, dir.path()),
            DownloadError::Io(_)
        ));
    }

    #[test]
    fn only_missing_files_need_space() {
        let files = [vec![0u8; 1], vec![0u8; 20], vec![0u8; 300]]
            .map(|data| model("a.bin", "unused", &data));
        assert_eq!(missing_size(&files, &[true, false, true]), 301);
        assert_eq!(missing_size(&files, &[false; 3]), 0);
    }

    #[test]
    fn a_part_held_by_a_running_download_is_not_removed() {
        /// Before the last block, makes the part look two hours old and runs the cleanup.
        struct CleansUp<'a>(&'a [u8], &'a Path);
        impl Read for CleansUp<'_> {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.0.len() == 1 {
                    let part = self.1.join(&part_files(self.1)[0]);
                    let old = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
                    let handle = std::fs::OpenOptions::new().write(true).open(part)?;
                    handle.set_modified(old)?;
                    drop(handle);
                    remove_stale_parts(self.1);
                }
                let n = self.0.len().min(1);
                self.0.read(&mut out[..n])
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let data = b"model".as_slice();
        let file = model("m.bin", "unused", data);
        let mut reader = CleansUp(data, dir.path());
        let cancel = CancelToken::new();
        install(&mut reader, dir.path(), &file, &cancel, &mut |_| {}).unwrap();
        assert!(verify(&dir.path().join("m.bin"), &file).unwrap());
        assert!(part_files(dir.path()).is_empty());
    }

    #[test]
    fn a_part_too_young_at_the_start_is_removed_after_the_download() {
        let data = vec![3u8; 10];
        let (base, server) = serve(vec![data.clone()]);
        let files = [model("a.bin", leak(format!("{base}/a.bin")), &data)];
        let dir = tempfile::tempdir().unwrap();
        aged(dir.path(), "a.bin.12-345.part", 0);
        // Time passes while the file is downloaded.
        fetch(dir.path(), &files, &CancelToken::new(), &|_| {
            if dir.path().join("a.bin.12-345.part").exists() {
                aged(dir.path(), "a.bin.12-345.part", 60);
            }
        })
        .unwrap();
        server.join().unwrap();
        assert!(part_files(dir.path()).is_empty());
    }

    #[test]
    fn time_without_polls_is_not_silence() {
        struct Late;
        impl Read for Late {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(Duration::from_millis(2500));
                out[0] = 1;
                Ok(1)
            }
        }
        let mut reader = WatchedReader::new(|| Ok(Late), Duration::from_secs(2));
        // The computer sleeps: the clock goes on, but nobody could have received anything.
        std::thread::sleep(Duration::from_millis(2100));
        let mut byte = [0u8; 1];
        reader.read_exact(&mut byte).unwrap();
    }

    #[test]
    fn a_cancelled_download_does_not_look_at_the_files_first() {
        let huge = ModelFile {
            size: 1 << 60,
            ..model("h.bin", "unused", b"")
        };
        let cancel = CancelToken::new();
        cancel.cancel();
        let dir = tempfile::tempdir().unwrap();
        // Going on would end in `DiskSpace`.
        assert!(matches!(
            fetch(dir.path(), &[huge], &cancel, &|_| {}),
            Err(DownloadError::Cancelled)
        ));
    }

    #[test]
    fn a_slow_but_steady_server_is_not_a_stall() {
        struct Slow(u8);
        impl Read for Slow {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(Duration::from_millis(500));
                if self.0 == 0 {
                    return Ok(0);
                }
                self.0 -= 1;
                out[0] = self.0;
                Ok(1)
            }
        }
        let mut reader = WatchedReader::new(|| Ok(Slow(5)), Duration::from_secs(2));
        let mut all = Vec::new();
        // `read_to_end` retries on `Interrupted`, like `install`.
        reader.read_to_end(&mut all).unwrap();
        assert_eq!(all, [4, 3, 2, 1, 0]);
    }

    #[test]
    fn a_full_disk_is_reported_before_downloading() {
        assert!(check_space(0, 0).is_ok());
        assert!(check_space(10, 10 + SPARE_SPACE).is_ok());
        assert!(matches!(
            check_space(10, 9 + SPARE_SPACE),
            // The message must not say that less is needed than is available.
            Err(DownloadError::DiskSpace { needed, available }) if needed > available
        ));
    }
}
