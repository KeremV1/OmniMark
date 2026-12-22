//! Turns one audio file into timed text for OmniMark. Reads one request line from stdin, answers
//! with JSON lines on stdout (`omnimark_core::audio::protocol`) and exits. It also exits as soon
//! as stdin closes, so it never outlives the app.

mod chunk;
mod decode;
mod engine;
mod level;
mod resample;

use std::io::{BufRead, Write};
use std::process::ExitCode;

use chunk::{samples_to_ms, Chunk, Chunker};
use decode::{Block, Source};
use engine::Engine;
use omnimark_core::audio::protocol::{Reply, Request, PROTOCOL_VERSION};
use omnimark_core::audio::{AudioError, AudioErrorKind, Segment};
use resample::Resampler;

fn send(reply: &Reply) {
    let Ok(line) = serde_json::to_string(reply) else {
        return;
    };
    let mut out = std::io::stdout().lock();
    // A closed pipe means the app is gone.
    if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
        std::process::exit(1);
    }
}

fn main() -> ExitCode {
    if std::env::args().any(|a| a == "--version") {
        println!("omnimark-audio {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    match read_request().and_then(|request| run(&request)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(AudioError::Engine { kind, message }) => {
            send(&Reply::Error { kind, message });
            ExitCode::FAILURE
        }
        Err(AudioError::Cancelled) => ExitCode::FAILURE,
    }
}

fn read_request() -> Result<Request, AudioError> {
    let bad = |e: String| AudioError::new(AudioErrorKind::Helper, e);
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| bad(e.to_string()))?;
    let request: Request = serde_json::from_str(&line).map_err(|e| bad(e.to_string()))?;
    if request.protocol != PROTOCOL_VERSION {
        return Err(bad("different protocol version".into()));
    }
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        std::process::exit(1);
    });
    Ok(request)
}

fn run(request: &Request) -> Result<(), AudioError> {
    if !engine::cpu_supported() {
        return Err(AudioError::new(
            AudioErrorKind::Cpu,
            "this processor has no AVX2 support",
        ));
    }
    let mut source = Source::open(&request.audio)?;
    send(&Reply::Info {
        protocol: PROTOCOL_VERSION,
        title: source.title.clone(),
        artist: source.artist.clone(),
        album: source.album.clone(),
    });

    let total_ms = source.seconds.map(|s| (s * 1000.0) as u64);
    let mut engine = Engine::load(&request.model)?;
    let mut chunker = Chunker::default();
    let mut resampler: Option<(u32, Resampler)> = None;
    let (mut mono, mut converted) = (Vec::new(), Vec::new());
    let mut samples = 0u64;
    let mut broken = None;
    loop {
        match source.next(&mut mono) {
            Block::Samples { rate } => {
                if resampler.as_ref().is_some_and(|(r, _)| *r != rate) {
                    broken = Some("the sample rate changes inside the file".to_string());
                    break;
                }
                let (_, r) = resampler.get_or_insert_with(|| (rate, Resampler::new(rate)));
                converted.clear();
                r.push(&mono, &mut converted);
                samples += converted.len() as u64;
                for chunk in chunker.push(&converted) {
                    process(&mut engine, chunk, total_ms)?;
                }
            }
            Block::End => break,
            Block::Broken(message) => {
                broken = Some(message);
                break;
            }
        }
    }
    if let Some((_, r)) = resampler.as_mut() {
        converted.clear();
        r.finish(&mut converted);
        samples += converted.len() as u64;
        for chunk in chunker.push(&converted) {
            process(&mut engine, chunk, total_ms)?;
        }
    }
    if samples == 0 {
        return Err(AudioError::new(
            AudioErrorKind::Corrupt,
            broken.unwrap_or_else(|| "the file contains no audio".into()),
        ));
    }
    if let Some(chunk) = chunker.finish() {
        process(&mut engine, chunk, total_ms)?;
    }
    send(&Reply::Done {
        duration_ms: samples_to_ms(samples),
        truncated: broken.is_some(),
    });
    Ok(())
}

fn process(engine: &mut Engine, chunk: Chunk, total_ms: Option<u64>) -> Result<(), AudioError> {
    let Chunk {
        start_ms,
        mut samples,
    } = chunk;
    let length_ms = samples_to_ms(samples.len() as u64);
    let report = move |percent: i32| {
        let at = start_ms + length_ms * percent.clamp(0, 100) as u64 / 100;
        if let Some(total) = total_ms.filter(|t| *t > 0) {
            send(&Reply::Progress {
                fraction: (at as f32 / total as f32).min(1.0),
            });
        }
    };
    if !level::is_silent(&samples) {
        level::raise_quiet(&mut samples);
        for segment in engine.transcribe(samples, report)? {
            send(&Reply::Segment(Segment {
                start_ms: start_ms + segment.start_ms,
                end_ms: start_ms + segment.end_ms,
                text: segment.text,
            }));
        }
    }
    report(100);
    Ok(())
}
