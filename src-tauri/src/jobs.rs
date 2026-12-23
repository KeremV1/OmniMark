//! Batch conversion: a small worker pool that reports every step as a `ConvertEvent`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use omnimark_core::assets::{AssetSink, DirAssetSink, NullAssetSink};
use omnimark_core::output::{write_atomic, OutputAllocator};
use omnimark_core::zip_output::{write_zip_file, ZipOutput, ZipWritten};
use omnimark_core::{
    convert_isolated, CancelToken, ConvertContext, ConvertError, ConvertOptions, ErrorKind,
    Registry, Warning,
};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "event",
    content = "data"
)]
pub enum ConvertEvent {
    Started {
        total: usize,
    },
    FileStarted {
        path: String,
    },
    Progress {
        path: String,
        fraction: f32,
    },
    FileFinished {
        path: String,
        output: String,
        warnings: Vec<ShownWarning>,
        /// Set for a `.zip`: how it was written and how many files were converted or skipped.
        zip: Option<ZipInfo>,
    },
    FileFailed {
        path: String,
        kind: ErrorKind,
        message: String,
    },
    FileCancelled {
        path: String,
    },
    Finished {
        ok: usize,
        failed: usize,
        cancelled: usize,
    },
}

/// A warning and its English text, for a kind the interface has no words for.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShownWarning {
    #[serde(flatten)]
    pub warning: Warning,
    pub message: String,
}

impl From<Warning> for ShownWarning {
    fn from(warning: Warning) -> Self {
        Self {
            message: warning.to_string(),
            warning,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZipInfo {
    pub mode: ZipOutput,
    pub converted: usize,
    pub skipped: usize,
}

pub struct BatchRequest {
    pub files: Vec<PathBuf>,
    pub output_dir: PathBuf,
    pub options: ConvertOptions,
    pub workers: usize,
    /// Added to the warnings of every finished document (for example "OCR was skipped").
    pub ocr_warning: Option<Warning>,
    pub zip_output: ZipOutput,
}

enum Outcome {
    Ok,
    Failed,
    Cancelled,
}

/// Smallest progress change worth an event.
const PROGRESS_STEP: f32 = 0.01;

/// Converts `request.files` with up to `request.workers` threads and reports every step through
/// `emit`. Audio files run one after another on one more thread: a single one keeps all cores
/// busy, and neither kind waits for the other.
pub fn run_batch(
    registry: &Registry,
    request: &BatchRequest,
    cancel: &CancelToken,
    emit: &(dyn Fn(ConvertEvent) + Sync),
) {
    emit(ConvertEvent::Started {
        total: request.files.len(),
    });
    let allocator = OutputAllocator::new(&request.output_dir);
    let (ok, failed, cancelled) = (
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    );
    // Looking at a file opens it, which a cancelled batch can skip.
    let (audio, documents): (Vec<&Path>, Vec<&Path>) = request
        .files
        .iter()
        .map(PathBuf::as_path)
        .partition(|path| !cancel.is_cancelled() && registry.reads_path(path));
    let (next_audio, next_document) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let work = |files: &[&Path], next: &AtomicUsize| {
        while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
            let counter = match convert_one(registry, &allocator, path, request, cancel, emit) {
                Outcome::Ok => &ok,
                Outcome::Failed => &failed,
                Outcome::Cancelled => &cancelled,
            };
            counter.fetch_add(1, Ordering::Relaxed);
        }
    };
    let workers = request.workers.clamp(1, 8).min(documents.len());
    std::thread::scope(|scope| {
        if !audio.is_empty() {
            scope.spawn(|| work(&audio, &next_audio));
        }
        for _ in 0..workers {
            scope.spawn(|| work(&documents, &next_document));
        }
    });
    emit(ConvertEvent::Finished {
        ok: ok.into_inner(),
        failed: failed.into_inner(),
        cancelled: cancelled.into_inner(),
    });
}

fn convert_one(
    registry: &Registry,
    allocator: &OutputAllocator,
    path: &Path,
    request: &BatchRequest,
    cancel: &CancelToken,
    emit: &(dyn Fn(ConvertEvent) + Sync),
) -> Outcome {
    let options = &request.options;
    let shown = path.display().to_string();
    if cancel.is_cancelled() {
        emit(ConvertEvent::FileCancelled { path: shown });
        return Outcome::Cancelled;
    }
    emit(ConvertEvent::FileStarted {
        path: shown.clone(),
    });

    let last_reported = Mutex::new(0.0f32);
    let progress = |fraction: f32| {
        let mut last = last_reported
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Exactly 0 after progress: the conversion started over (audio without the graphics card).
        if fraction - *last >= PROGRESS_STEP || (fraction == 0.0 && *last > 0.0) {
            *last = fraction;
            emit(ConvertEvent::Progress {
                path: shown.clone(),
                fraction,
            });
        }
    };

    if is_zip_name(path) {
        match write_zip_file(
            request.zip_output,
            registry,
            path,
            allocator,
            options,
            cancel,
            &progress,
        ) {
            Ok(Some(written)) => return finish_zip(shown, written, request, emit),
            Ok(None) => {} // an Office file with a .zip name: the normal converters take it
            Err(error) => return report_error(shown, error, emit),
        }
    }

    let target = allocator.allocate(path);

    let mut dir_sink = DirAssetSink::new(target.assets_dir.clone());
    let mut null_sink = NullAssetSink;
    let sink: &mut dyn AssetSink = if options.extract_images {
        &mut dir_sink
    } else {
        &mut null_sink
    };

    let mut ctx = ConvertContext {
        options,
        assets: sink,
        cancel,
        progress: &progress,
    };
    let result = convert_isolated(registry, path, &mut ctx).and_then(|document| {
        write_atomic(&target.markdown_path, &document.markdown)?;
        Ok(document)
    });

    match result {
        Ok(document) => {
            // OCR has nothing to do with a recording.
            let ocr_warning = request
                .ocr_warning
                .clone()
                .filter(|_| !registry.reads_path(path));
            emit(ConvertEvent::FileFinished {
                path: shown,
                output: target.markdown_path.display().to_string(),
                warnings: document
                    .warnings
                    .into_iter()
                    .chain(ocr_warning)
                    .map(ShownWarning::from)
                    .collect(),
                zip: None,
            });
            Outcome::Ok
        }
        Err(error) => {
            let _ = dir_sink.remove();
            report_error(shown, error, emit)
        }
    }
}

fn is_zip_name(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

fn finish_zip(
    shown: String,
    written: ZipWritten,
    request: &BatchRequest,
    emit: &(dyn Fn(ConvertEvent) + Sync),
) -> Outcome {
    emit(ConvertEvent::FileFinished {
        path: shown,
        output: written.output.display().to_string(),
        warnings: written
            .warnings
            .into_iter()
            .chain(request.ocr_warning.clone())
            .map(ShownWarning::from)
            .collect(),
        zip: Some(ZipInfo {
            mode: request.zip_output,
            converted: written.converted,
            skipped: written.skipped,
        }),
    });
    Outcome::Ok
}

fn report_error(
    shown: String,
    error: ConvertError,
    emit: &(dyn Fn(ConvertEvent) + Sync),
) -> Outcome {
    if matches!(error, ConvertError::Cancelled) {
        emit(ConvertEvent::FileCancelled { path: shown });
        Outcome::Cancelled
    } else {
        emit(ConvertEvent::FileFailed {
            path: shown,
            kind: error.kind(),
            message: error.to_string(),
        });
        Outcome::Failed
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use omnimark_core::audio::{AudioError, AudioOptions, Segment, Transcriber, Transcript};
    use omnimark_core::formats::{default_registry, RegistryConfig};
    use omnimark_core::{Converter, Document, FileInfo, Input};
    use std::sync::mpsc::{channel, Receiver};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    /// Only reached when a test is about to fail.
    const GIVE_UP: Duration = Duration::from_secs(20);

    fn collect(
        registry: &Registry,
        request: &BatchRequest,
        cancel: &CancelToken,
    ) -> Vec<ConvertEvent> {
        let events = Mutex::new(Vec::new());
        run_batch(registry, request, cancel, &|e| {
            events.lock().unwrap().push(e)
        });
        events.into_inner().unwrap()
    }

    #[test]
    fn converts_files_and_reports_results() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("in");
        std::fs::create_dir(&input).unwrap();
        std::fs::write(input.join("a.txt"), "hello").unwrap();
        std::fs::write(input.join("b.bin"), [0u8, 1, 2, 3]).unwrap();
        let out = dir.path().join("out");
        let request = BatchRequest {
            files: vec![input.join("a.txt"), input.join("b.bin")],
            output_dir: out.clone(),
            options: ConvertOptions::default(),
            workers: 2,
            ocr_warning: None,
            zip_output: ZipOutput::default(),
        };
        let registry = default_registry(&RegistryConfig::default());
        let events = collect(&registry, &request, &CancelToken::new());
        assert_eq!(events.first(), Some(&ConvertEvent::Started { total: 2 }));
        assert_eq!(
            events.last(),
            Some(&ConvertEvent::Finished {
                ok: 1,
                failed: 1,
                cancelled: 0
            })
        );
        assert!(events.iter().any(|e| matches!(
            e,
            ConvertEvent::FileFailed {
                kind: ErrorKind::Unsupported,
                ..
            }
        )));
        assert_eq!(std::fs::read_to_string(out.join("a.md")).unwrap(), "hello");
        assert!(!out.join("b_assets").exists());
    }

    #[test]
    fn cancelled_before_start_cancels_every_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "x").unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        let request = BatchRequest {
            files: vec![dir.path().join("a.txt")],
            output_dir: dir.path().join("out"),
            options: ConvertOptions::default(),
            workers: 1,
            ocr_warning: None,
            zip_output: ZipOutput::default(),
        };
        let events = collect(
            &default_registry(&RegistryConfig::default()),
            &request,
            &cancel,
        );
        assert!(events.contains(&ConvertEvent::FileCancelled {
            path: dir.path().join("a.txt").display().to_string()
        }));
        assert_eq!(
            events.last(),
            Some(&ConvertEvent::Finished {
                ok: 0,
                failed: 0,
                cancelled: 1
            })
        );
    }

    #[test]
    fn ocr_warning_is_added_to_every_finished_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "x").unwrap();
        let request = BatchRequest {
            files: vec![dir.path().join("a.txt")],
            output_dir: dir.path().join("out"),
            options: ConvertOptions::default(),
            workers: 1,
            ocr_warning: Some(Warning::OcrSkipped {
                reason: "none".into(),
            }),
            zip_output: ZipOutput::default(),
        };
        let events = collect(
            &default_registry(&RegistryConfig::default()),
            &request,
            &CancelToken::new(),
        );
        assert!(events.iter().any(|e| matches!(e, ConvertEvent::FileFinished { warnings, .. } if warnings.len() == 1 && warnings[0].message == "OCR was skipped: none.")));
    }

    fn write_zip(path: &std::path::Path) {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in [
            ("a.txt", &b"alpha"[..]),
            ("dir/b.txt", b"beta"),
            ("c.bin", &[0u8, 1]),
        ] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn a_zip_is_one_row_with_counts_in_every_mode() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("pack.zip");
        write_zip(&archive);
        let registry = default_registry(&RegistryConfig::default());
        for (mode, expected) in [
            (ZipOutput::Folder, "out/pack"),
            (ZipOutput::Single, "out/pack.md"),
            (ZipOutput::Zip, "out/pack-md.zip"),
        ] {
            let out = dir.path().join(format!("{mode:?}")).join("out");
            let request = BatchRequest {
                files: vec![archive.clone()],
                output_dir: out.clone(),
                options: ConvertOptions::default(),
                workers: 1,
                ocr_warning: None,
                zip_output: mode,
            };
            let events = collect(&registry, &request, &CancelToken::new());
            let finished: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    ConvertEvent::FileFinished { output, zip, .. } => Some((output, zip)),
                    _ => None,
                })
                .collect();
            assert_eq!(finished.len(), 1, "{mode:?}");
            let (output, zip) = finished[0];
            assert!(
                std::path::Path::new(output).ends_with(expected.trim_start_matches("out/")),
                "{mode:?}: {output}"
            );
            assert!(std::path::Path::new(output).exists());
            assert_eq!(
                zip,
                &Some(ZipInfo {
                    mode,
                    converted: 2,
                    skipped: 1
                })
            );
            assert_eq!(
                events.last(),
                Some(&ConvertEvent::Finished {
                    ok: 1,
                    failed: 0,
                    cancelled: 0
                })
            );
        }
    }

    #[test]
    fn a_zip_without_supported_files_fails_as_one_row() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("junk.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        writer
            .start_file("c.bin", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut writer, &[0u8, 1]).unwrap();
        writer.finish().unwrap();
        let request = BatchRequest {
            files: vec![archive],
            output_dir: dir.path().join("out"),
            options: ConvertOptions::default(),
            workers: 1,
            ocr_warning: None,
            zip_output: ZipOutput::Folder,
        };
        let events = collect(
            &default_registry(&RegistryConfig::default()),
            &request,
            &CancelToken::new(),
        );
        assert!(events.iter().any(|e| matches!(
            e,
            ConvertEvent::FileFailed {
                kind: ErrorKind::Unsupported,
                ..
            }
        )));
    }

    /// Calls `hear` for every file and answers with one sentence when it returns true.
    struct FakeTranscriber<F>(F);

    impl<F: Fn(&(dyn Fn(f32) + Sync)) -> bool + Send + Sync> Transcriber for FakeTranscriber<F> {
        fn transcribe(
            &self,
            _: &Path,
            cancel: &CancelToken,
            progress: &(dyn Fn(f32) + Sync),
        ) -> Result<Transcript, AudioError> {
            let heard = (self.0)(progress);
            if cancel.is_cancelled() {
                return Err(AudioError::Cancelled);
            }
            assert!(heard, "gave up waiting");
            Ok(Transcript {
                duration_ms: 1_000,
                segments: vec![Segment {
                    start_ms: 0,
                    end_ms: 900,
                    text: "Hi.".into(),
                }],
                ..Transcript::default()
            })
        }
    }

    fn speech(
        hear: impl Fn(&(dyn Fn(f32) + Sync)) -> bool + Send + Sync + 'static,
    ) -> Option<AudioOptions> {
        Some(AudioOptions {
            transcriber: Arc::new(FakeTranscriber(hear)),
            no_speech_text: "-".into(),
        })
    }

    /// Writes `names` into `dir` and asks for them in that order.
    fn audio_request(
        dir: &Path,
        names: &[&str],
        audio: Option<AudioOptions>,
        workers: usize,
    ) -> BatchRequest {
        let files = names.iter().map(|name| dir.join(name)).collect::<Vec<_>>();
        for file in &files {
            std::fs::write(file, "text").unwrap();
        }
        BatchRequest {
            files,
            output_dir: dir.join("out"),
            options: ConvertOptions {
                audio,
                ..ConvertOptions::default()
            },
            workers,
            ocr_warning: None,
            zip_output: ZipOutput::default(),
        }
    }

    fn finished(ok: usize, failed: usize, cancelled: usize) -> Option<ConvertEvent> {
        Some(ConvertEvent::Finished {
            ok,
            failed,
            cancelled,
        })
    }

    #[test]
    fn audio_files_are_transcribed_one_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let counts = Arc::new((Mutex::new((0usize, 0usize)), Condvar::new()));
        let shared = counts.clone();
        // Every call gives a second one the chance to join it.
        let audio = speech(move |_| {
            let (counts, changed) = &*shared;
            let mut now = counts.lock().unwrap();
            now.0 += 1;
            now.1 = now.1.max(now.0);
            changed.notify_all();
            let wait = Duration::from_millis(200);
            let (mut now, _) = changed
                .wait_timeout_while(now, wait, |now| now.1 < 2)
                .unwrap();
            now.0 -= 1;
            true
        });
        let request = audio_request(dir.path(), &["a.mp3", "b.wav", "c.txt", "d.flac"], audio, 4);
        let registry = default_registry(&RegistryConfig::default());
        let events = collect(&registry, &request, &CancelToken::new());
        assert_eq!(events.first(), Some(&ConvertEvent::Started { total: 4 }));
        assert_eq!(events.last().cloned(), finished(4, 0, 0));
        assert_eq!(counts.0.lock().unwrap().1, 1, "most calls at the same time");
        let text = std::fs::read_to_string(dir.path().join("out/a.md")).unwrap();
        assert_eq!(text, "# a\n\nHi.");
    }

    #[test]
    fn documents_finish_while_audio_is_still_being_transcribed() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = channel();
        let rx = Mutex::new(rx);
        let audio = speech(move |_| {
            let rx = rx.lock().unwrap();
            (0..2).all(|_| rx.recv_timeout(GIVE_UP).is_ok())
        });
        let request = audio_request(dir.path(), &["a.mp3", "b.txt", "c.txt"], audio, 1);
        let outputs = Mutex::new(Vec::new());
        let last = Mutex::new(None);
        run_batch(
            &default_registry(&RegistryConfig::default()),
            &request,
            &CancelToken::new(),
            &|event| {
                if let ConvertEvent::FileFinished { path, .. } = &event {
                    outputs.lock().unwrap().push(path.clone());
                    let _ = tx.send(());
                }
                *last.lock().unwrap() = Some(event);
            },
        );
        assert_eq!(last.into_inner().unwrap(), finished(3, 0, 0));
        let expected = [1, 2, 0].map(|i: usize| request.files[i].display().to_string());
        assert_eq!(outputs.into_inner().unwrap(), expected);
    }

    /// Accepts `.slow` files and holds them until something arrives on the channel.
    struct SlowConverter(Mutex<Receiver<()>>);

    impl Converter for SlowConverter {
        fn name(&self) -> &'static str {
            "slow"
        }
        fn accepts(&self, info: &FileInfo) -> bool {
            info.has_extension(&["slow"])
        }
        fn convert(
            &self,
            _: &Input,
            _: &mut ConvertContext<'_>,
        ) -> omnimark_core::Result<Document> {
            let waited = self.0.lock().unwrap().recv_timeout(GIVE_UP);
            waited.map_err(ConvertError::corrupt)?;
            Ok(Document::new("slow"))
        }
    }

    #[test]
    fn audio_does_not_wait_for_a_slow_document() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = channel();
        let mut registry = default_registry(&RegistryConfig::default());
        registry.register(SlowConverter(Mutex::new(rx)));
        let request = audio_request(dir.path(), &["a.slow", "b.mp3"], speech(|_| true), 1);
        let last = Mutex::new(None);
        run_batch(&registry, &request, &CancelToken::new(), &|event| {
            if matches!(event, ConvertEvent::FileFinished { .. }) {
                let _ = tx.send(());
            }
            *last.lock().unwrap() = Some(event);
        });
        assert_eq!(last.into_inner().unwrap(), finished(2, 0, 0));
        // The text converter takes the file over when the slow one gives up.
        let text = std::fs::read_to_string(dir.path().join("out/a.md")).unwrap();
        assert_eq!(text, "slow");
    }

    #[test]
    fn cancel_stops_the_running_audio_file_and_the_waiting_ones() {
        let dir = tempfile::tempdir().unwrap();
        let audio = speech(|progress| {
            progress(0.5);
            true
        });
        let request = audio_request(dir.path(), &["a.mp3", "b.mp3"], audio, 2);
        let cancel = CancelToken::new();
        let events = Mutex::new(Vec::new());
        run_batch(
            &default_registry(&RegistryConfig::default()),
            &request,
            &cancel,
            &|event| {
                if matches!(event, ConvertEvent::Progress { .. }) {
                    cancel.cancel();
                }
                events.lock().unwrap().push(event);
            },
        );
        let events = events.into_inner().unwrap();
        for file in &request.files {
            let path = file.display().to_string();
            assert!(events.contains(&ConvertEvent::FileCancelled { path }));
        }
        assert_eq!(events.last().cloned(), finished(0, 0, 2));
        assert!(!dir.path().join("out/a.md").exists());
    }

    #[test]
    fn ocr_warning_is_not_added_to_audio_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut request = audio_request(dir.path(), &["a.mp3", "b.txt"], speech(|_| true), 1);
        request.ocr_warning = Some(Warning::OcrSkipped {
            reason: "none".into(),
        });
        let registry = default_registry(&RegistryConfig::default());
        let events = collect(&registry, &request, &CancelToken::new());
        let warned = |file: &Path| {
            let file = file.display().to_string();
            events.iter().any(|e| matches!(e, ConvertEvent::FileFinished { path, warnings, .. } if *path == file && !warnings.is_empty()))
        };
        assert!(!warned(&request.files[0]));
        assert!(warned(&request.files[1]));
    }

    #[test]
    fn audio_without_a_model_fails_alone() {
        let dir = tempfile::tempdir().unwrap();
        let request = audio_request(dir.path(), &["a.mp3", "b.txt"], None, 2);
        let registry = default_registry(&RegistryConfig::default());
        let events = collect(&registry, &request, &CancelToken::new());
        let failed: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                ConvertEvent::FileFailed { path, kind, .. } => Some((path.clone(), *kind)),
                _ => None,
            })
            .collect();
        let path = request.files[0].display().to_string();
        assert_eq!(failed, [(path, ErrorKind::ModelRequired)]);
        assert_eq!(events.last().cloned(), finished(1, 1, 0));
    }
}
