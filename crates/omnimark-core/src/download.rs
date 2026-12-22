//! Downloads pinned model files with progress and cancellation, checks their SHA-256 and installs
//! them atomically. Only `fetch` uses the network, and it runs only when the user asks for it.

use std::ffi::OsString;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::cancel::CancelToken;

pub const MODELS_ENV: &str = "OMNIMARK_MODELS_DIR";
/// Same as the Tauri identifier, so the CLI and the app share one models folder.
pub const APP_IDENTIFIER: &str = "io.github.keremv1.omnimark";
const CHUNK: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(100);
const MAX_BODY_TIME: Duration = Duration::from_secs(6 * 3600);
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
    std::fs::create_dir_all(dir)?;
    remove_stale_parts(dir);
    let total: u64 = files.iter().map(|file| file.size).sum();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(timeouts.connect))
        .timeout_recv_response(Some(timeouts.recv_response))
        // Ends a reader thread left behind by a cancelled or stalled download.
        .timeout_recv_body(Some(MAX_BODY_TIME))
        .build()
        .into();
    let mut missing = Vec::with_capacity(files.len());
    for file in files {
        missing.push(!verify(&dir.join(file.name), file)?);
    }
    let needed: u64 = files
        .iter()
        .zip(&missing)
        .filter(|(_, missing)| **missing)
        .map(|(file, _)| file.size)
        .sum();
    // A file system that cannot tell its free space does not block the download.
    if let Ok(available) = fs4::available_space(dir) {
        check_space(needed, available)?;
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
        })?;
        done += file.size;
    }
    progress(DownloadProgress {
        downloaded: total,
        total,
    });
    Ok(())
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

/// Runs `open` and reads what it returns on a thread of its own, because a blocked connection or
/// network read cannot be interrupted.
/// While nothing arrives, `read` returns `Interrupted` every `POLL` (so the caller can check for
/// a cancel) and `TimedOut` once the silence reaches `stall`.
struct WatchedReader {
    blocks: Receiver<std::io::Result<Vec<u8>>>,
    current: Vec<u8>,
    used: usize,
    last_data: Instant,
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
            last_data: Instant::now(),
            stall,
        }
    }
}

impl Read for WatchedReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.used == self.current.len() {
            self.current = match self.blocks.recv_timeout(POLL) {
                Ok(result) => result?,
                Err(RecvTimeoutError::Timeout) if self.last_data.elapsed() >= self.stall => {
                    return Err(std::io::Error::new(
                        ErrorKind::TimedOut,
                        "the server stopped sending data",
                    ))
                }
                Err(RecvTimeoutError::Timeout) => return Err(ErrorKind::Interrupted.into()),
                Err(RecvTimeoutError::Disconnected) => Vec::new(),
            };
            self.used = 0;
            self.last_data = Instant::now();
        }
        let n = out.len().min(self.current.len() - self.used);
        out[..n].copy_from_slice(&self.current[self.used..self.used + n]);
        self.used += n;
        Ok(n)
    }
}

/// Size and SHA-256 of an existing file; `Ok(false)` when it is missing or different.
pub fn verify(path: &Path, file: &ModelFile) -> std::io::Result<bool> {
    if !has_size(path, file.size) {
        return Ok(false);
    }
    let mut input = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; CHUNK];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hex(&hasher.finalize()) == file.sha256)
}

/// Best effort: removes `*.part` files left behind by crashed downloads (older than an hour).
fn remove_stale_parts(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let stale = path.extension().is_some_and(|e| e == "part")
            // Not `entry.metadata()`: on Windows a folder listing keeps the old time while another
            // process is still writing, and a slow download can take longer than an hour.
            && std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(3600));
        if stale {
            let _ = std::fs::remove_file(path);
        }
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
    let result = write_checked(reader, &part, file, cancel, on_bytes)
        .and_then(|()| std::fs::rename(&part, dir.join(file.name)).map_err(DownloadError::from));
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

fn write_checked(
    reader: &mut dyn Read,
    part: &Path,
    file: &ModelFile,
    cancel: &CancelToken,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<(), DownloadError> {
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(part)?;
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
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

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

    /// Serves `bodies` to consecutive connections over plain HTTP.
    fn serve(bodies: Vec<Vec<u8>>) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for body in bodies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap() == 0 {
                        break;
                    }
                    request.push(byte[0]);
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        (format!("http://{address}"), handle)
    }

    /// Serves a 200 response whose body is cut short or never arrives.
    fn serve_raw(responses: Vec<Vec<u8>>, stall: bool) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap() == 0 {
                        break;
                    }
                    request.push(byte[0]);
                }
                stream.write_all(&response).unwrap();
                if stall {
                    std::thread::sleep(Duration::from_secs(4));
                }
            }
        });
        (format!("http://{address}"), handle)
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
        let (base, server) = serve_raw(vec![head], true);
        let data = vec![7u8; 100];
        let files = [model("s.onnx", leak(format!("{base}/s.onnx")), &data)];
        let dir = tempfile::tempdir().unwrap();
        let timeouts = Timeouts {
            connect: Duration::from_secs(1),
            recv_response: Duration::from_secs(1),
            stall: Duration::from_secs(1),
        };
        let started = Instant::now();
        let result = fetch_with(dir.path(), &files, &CancelToken::new(), &|_| {}, timeouts);
        assert!(
            matches!(result, Err(DownloadError::Network(_))),
            "{result:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(4));
        assert!(part_files(dir.path()).is_empty());
        server.join().unwrap();
    }

    #[test]
    fn short_body_is_rejected_without_leftovers() {
        let data = vec![5u8; 100];
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789"
            .to_vec();
        let (base, server) = serve_raw(vec![head], false);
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
        let (base, server) = serve_raw(vec![first, second], false);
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
        let head =
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nabc".to_vec();
        let (base, server) = serve_raw(vec![head], true);
        let data = vec![7u8; 100];
        let files = [model("c.bin", leak(format!("{base}/c.bin")), &data)];
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        let remote = cancel.clone();
        let started = Instant::now();
        // The first bytes arrive, then the server goes silent; the cancel comes while waiting.
        let user = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            remote.cancel();
        });
        let result = fetch(dir.path(), &files, &cancel, &|_| {});
        user.join().unwrap();
        assert!(
            matches!(result, Err(DownloadError::Cancelled)),
            "{result:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(part_files(dir.path()).is_empty());
        server.join().unwrap();
    }

    #[test]
    fn cancel_stops_a_download_the_server_has_not_answered_yet() {
        let (base, server) = serve_raw(vec![Vec::new()], true);
        let data = vec![7u8; 100];
        let files = [model("c.bin", leak(format!("{base}/c.bin")), &data)];
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        let remote = cancel.clone();
        let started = Instant::now();
        let user = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            remote.cancel();
        });
        let result = fetch(dir.path(), &files, &cancel, &|_| {});
        user.join().unwrap();
        assert!(
            matches!(result, Err(DownloadError::Cancelled)),
            "{result:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        server.join().unwrap();
    }

    #[test]
    fn stale_parts_are_removed_but_not_one_that_is_still_being_written() {
        let dir = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
        let create = |name: &str| {
            let path = dir.path().join(name);
            File::create(&path).unwrap().set_modified(old).unwrap();
            path
        };
        let (left_behind, active) = (create("a.bin.part"), create("b.bin.part"));
        // Another process has been downloading for two hours and has just written a block.
        let mut writer = std::fs::OpenOptions::new()
            .append(true)
            .open(&active)
            .unwrap();
        writer.write_all(b"data").unwrap();
        remove_stale_parts(dir.path());
        assert!(!left_behind.exists());
        assert!(active.exists());
    }

    #[test]
    fn a_slow_but_steady_server_is_not_a_stall() {
        struct Slow(u8);
        impl Read for Slow {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(Duration::from_millis(150));
                if self.0 == 0 {
                    return Ok(0);
                }
                self.0 -= 1;
                out[0] = self.0;
                Ok(1)
            }
        }
        let mut reader = WatchedReader::new(|| Ok(Slow(5)), Duration::from_millis(400));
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
