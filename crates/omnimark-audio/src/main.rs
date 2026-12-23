//! Turns one audio file into timed text for OmniMark. Reads one request line from stdin, answers
//! with JSON lines on stdout (`omnimark_core::audio::protocol`) and exits. It also exits as soon
//! as stdin closes, so it never outlives the app.

mod chunk;
mod decode;
mod engine;
#[cfg(feature = "gpu")]
mod gpu;
mod level;
mod resample;

use std::io::{BufRead, Write};
use std::process::ExitCode;

use chunk::{samples_to_ms, Chunk, Chunker};
use decode::Source;
use engine::Engine;
use omnimark_core::audio::protocol::{Reply, Request, GPU_ARG, PROTOCOL_VERSION};
use omnimark_core::audio::{cpu_supported, AudioError, AudioErrorKind, Segment};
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
    if std::env::args().any(|a| a == GPU_ARG) {
        exit_with_the_app();
        return match graphics_card(false) {
            Ok(Some((_, name))) => {
                println!("{name}");
                ExitCode::SUCCESS
            }
            _ => ExitCode::FAILURE,
        };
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

/// The card this program was built for, as its position and name; `None` in the normal program,
/// which uses the processor. `start`: also make sure that it starts.
fn graphics_card(start: bool) -> Result<Option<(i32, String)>, AudioError> {
    #[cfg(feature = "gpu")]
    {
        whisper_rs::install_logging_hooks();
        let gpu = gpu::find()
            .ok_or_else(|| AudioError::new(AudioErrorKind::Gpu, "no usable graphics card"))?;
        if start && !gpu::starts(&gpu) {
            let message = format!("{} does not start", gpu.name);
            return Err(AudioError::new(AudioErrorKind::Helper, message));
        }
        Ok(Some((gpu.index, gpu.name)))
    }
    #[cfg(not(feature = "gpu"))]
    {
        let _ = start;
        Ok(None)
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
    exit_with_the_app();
    Ok(request)
}

/// The app keeps stdin open as long as it needs this program.
fn exit_with_the_app() {
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        std::process::exit(2);
    });
}

fn run(request: &Request) -> Result<(), AudioError> {
    if !cpu_supported() {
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
    let card = graphics_card(true)?.map(|(index, _)| index);
    let mut engine = Engine::load(&request.model, card)?;
    let mut chunker = Chunker::default();
    let mut resampler: Option<(u32, Resampler)> = None;
    let (mut mono, mut converted) = (Vec::new(), Vec::new());
    let mut samples = 0u64;
    loop {
        let rate = source.next(&mut mono)?;
        converted.clear();
        // The rate can change between the streams of a chained file.
        if let Some((_, mut old)) = resampler.take_if(|(r, _)| Some(*r) != rate) {
            old.finish(&mut converted);
        }
        if let Some(rate) = rate {
            let (_, r) = resampler.get_or_insert_with(|| (rate, Resampler::new(rate)));
            r.push(&mono, &mut converted);
        }
        samples += converted.len() as u64;
        for chunk in chunker.push(&converted) {
            process(&mut engine, chunk, total_ms)?;
        }
        if rate.is_none() {
            break;
        }
    }
    if samples == 0 {
        return Err(AudioError::new(
            AudioErrorKind::Corrupt,
            source
                .damage
                .unwrap_or_else(|| "the file contains no audio".into()),
        ));
    }
    if let Some(chunk) = chunker.finish() {
        process(&mut engine, chunk, total_ms)?;
    }
    send(&Reply::Done {
        duration_ms: samples_to_ms(samples),
        truncated: source.damage.is_some(),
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
        for segment in engine.transcribe(&samples, report)? {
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
