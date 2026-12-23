//! `omnimark convert` — converts files to Markdown with the same core as the desktop app.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand, ValueEnum};
use omnimark_core::assets::{AssetSink, DirAssetSink, NullAssetSink};
use omnimark_core::audio::models::{choose_model, AudioModel};
use omnimark_core::audio::{locate_helper, AudioOptions, HelperTranscriber, HELPER_ENV};
use omnimark_core::download::{
    default_models_root, resolve_models_root, DownloadProgress, MODELS_ENV,
};
use omnimark_core::formats::{default_registry, pdfium_library_file_name, RegistryConfig};
use omnimark_core::ocr::models::{fetch_ocrs, ocrs_dir, ocrs_status};
use omnimark_core::ocr::{build_engine, EngineConfig, OcrChoice, OcrLanguage};
use omnimark_core::output::{write_atomic, OutputAllocator};
use omnimark_core::zip_output::{write_zip_file, ZipOutput};
use omnimark_core::{convert_isolated, CancelToken, ConvertContext, ConvertError, ConvertOptions};

#[derive(Parser)]
#[command(name = "omnimark", version, about = "Convert documents to Markdown")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Convert one or more files.
    Convert(ConvertArgs),
    /// List or download the optional OCR and speech models.
    #[command(subcommand)]
    Models(ModelsCommand),
}

#[derive(Args)]
struct ModelsDir {
    /// Models folder [default: OMNIMARK_MODELS_DIR, then the local data folder].
    #[arg(long)]
    models_dir: Option<PathBuf>,
}

#[derive(Subcommand)]
enum ModelsCommand {
    /// Show which model files are present.
    List(ModelsDir),
    /// Download a model (checked with SHA-256).
    Fetch {
        #[arg(value_enum)]
        model: ModelName,
        #[command(flatten)]
        dir: ModelsDir,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ModelName {
    Ocrs,
    WhisperStandard,
    WhisperAdvanced,
}

#[derive(Clone, Copy, ValueEnum)]
enum AudioModelArg {
    Standard,
    Advanced,
}

impl From<AudioModelArg> for AudioModel {
    fn from(arg: AudioModelArg) -> Self {
        match arg {
            AudioModelArg::Standard => Self::Standard,
            AudioModelArg::Advanced => Self::Advanced,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum OcrArg {
    Auto,
    Windows,
    Ocrs,
}

#[derive(Clone, Copy, ValueEnum)]
enum LangArg {
    Auto,
    Tr,
    En,
}

impl From<OcrArg> for OcrChoice {
    fn from(arg: OcrArg) -> Self {
        match arg {
            OcrArg::Auto => Self::Auto,
            OcrArg::Windows => Self::Windows,
            OcrArg::Ocrs => Self::Ocrs,
        }
    }
}

impl From<LangArg> for OcrLanguage {
    fn from(arg: LangArg) -> Self {
        match arg {
            LangArg::Auto => Self::Auto,
            LangArg::Tr => Self::Tr,
            LangArg::En => Self::En,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum ZipArg {
    Folder,
    Single,
    Zip,
}

impl From<ZipArg> for ZipOutput {
    fn from(arg: ZipArg) -> Self {
        match arg {
            ZipArg::Folder => Self::Folder,
            ZipArg::Single => Self::Single,
            ZipArg::Zip => Self::Zip,
        }
    }
}

#[derive(Args)]
struct ConvertArgs {
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    /// Output folder.
    #[arg(short, long, default_value = ".")]
    out: PathBuf,
    /// Do not write embedded images.
    #[arg(long)]
    no_images: bool,
    /// Print Markdown to stdout instead of writing files (images are not written).
    #[arg(long)]
    stdout: bool,
    /// Path to the pdfium library file [default: vendor/pdfium/ under the current folder, then
    /// next to the executable].
    #[arg(long, env = "OMNIMARK_PDFIUM_PATH")]
    pdfium: Option<PathBuf>,
    /// Read text in images: `--ocr` (auto), `--ocr=windows` or `--ocr=ocrs`. Off by default.
    #[arg(
        long,
        value_enum,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "auto"
    )]
    ocr: Option<OcrArg>,
    /// OCR language.
    #[arg(long, value_enum, default_value = "auto")]
    ocr_lang: LangArg,
    /// Speech model for audio files [default: the downloaded one, advanced if both are].
    #[arg(long, value_enum)]
    audio_model: Option<AudioModelArg>,
    /// What a `.zip` becomes: one combined file like MarkItDown (`single`), a folder tree
    /// (`folder`) or `<name>-md.zip` (`zip`). Ignored with `--stdout`, which prints the combined text.
    #[arg(long, value_enum, default_value = "single")]
    zip_output: ZipArg,
    #[command(flatten)]
    models: ModelsDir,
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Convert(args) => convert(args),
        Command::Models(command) => models(command),
    }
}

fn models_root(dir: &ModelsDir) -> Option<PathBuf> {
    resolve_models_root(
        dir.models_dir.clone(),
        std::env::var_os(MODELS_ENV),
        default_models_root(),
    )
}

fn engine_config(dir: &ModelsDir) -> EngineConfig {
    EngineConfig {
        models_root: models_root(dir),
    }
}

fn models(command: ModelsCommand) -> ExitCode {
    let (dir, fetch) = match &command {
        ModelsCommand::List(dir) => (dir, None),
        ModelsCommand::Fetch { model, dir } => (dir, Some(*model)),
    };
    let Some(root) = models_root(dir) else {
        eprintln!("error: no models folder; pass --models-dir");
        return ExitCode::FAILURE;
    };
    let Some(model) = fetch else {
        println!("models folder: {}", root.display());
        for status in ocrs_status(&root) {
            let state = if status.present { "present" } else { "missing" };
            println!(
                "ocrs  {:<24} {:>6.1} MB  {state}",
                status.name,
                status.size as f64 / 1e6
            );
        }
        for model in AudioModel::ALL {
            let state = if model.is_installed(&root) {
                "present"
            } else {
                "missing"
            };
            println!(
                "{:<16}  {:<28} {:>6.1} MB  {state}",
                speech_model_name(model),
                model.file().name,
                model.file().size as f64 / 1e6
            );
        }
        return ExitCode::SUCCESS;
    };
    let speech = match model {
        ModelName::Ocrs => None,
        ModelName::WhisperStandard => Some(AudioModel::Standard),
        ModelName::WhisperAdvanced => Some(AudioModel::Advanced),
    };
    let name = speech.map_or("ocrs", speech_model_name);
    let last = std::cell::Cell::new(u64::MAX);
    let progress = |p: DownloadProgress| {
        let percent = p.downloaded * 100 / p.total.max(1);
        if percent != last.replace(percent) {
            eprint!(
                "\rDownloading {name}: {percent:>3}% ({:.1}/{:.1} MB)",
                p.downloaded as f64 / 1e6,
                p.total as f64 / 1e6
            );
        }
    };
    let cancel = CancelToken::new();
    let (result, place) = match speech {
        None => (fetch_ocrs(&root, &cancel, &progress), ocrs_dir(&root)),
        Some(model) => (model.fetch(&root, &cancel, &progress), model.path(&root)),
    };
    eprintln!();
    match result {
        Ok(()) => {
            println!("ok {name} -> {}", place.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The name `models fetch` takes.
fn speech_model_name(model: AudioModel) -> &'static str {
    match model {
        AudioModel::Standard => "whisper-standard",
        AudioModel::Advanced => "whisper-advanced",
    }
}

/// The speech engine with the chosen model; `Ok(None)` when no model is downloaded and none was
/// asked for (audio files then fail with a hint, everything else converts).
fn audio_options(args: &ConvertArgs) -> Result<Option<(AudioModel, AudioOptions)>, String> {
    let root = models_root(&args.models);
    let wanted = args.audio_model.map(AudioModel::from);
    let model = match (&root, wanted) {
        (Some(root), Some(model)) if model.is_installed(root) => Some(model),
        (_, Some(model)) => {
            let name = speech_model_name(model);
            return Err(format!(
                "the speech model is not downloaded; run `omnimark models fetch {name}`"
            ));
        }
        (Some(root), None) => choose_model(root, None),
        (None, None) => None,
    };
    let (Some(root), Some(model)) = (root, model) else {
        return Ok(None);
    };
    let folder = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    let helper = locate_helper(std::env::var_os(HELPER_ENV), &folder);
    let options = AudioOptions {
        transcriber: Arc::new(HelperTranscriber::new(helper, model.path(&root))),
        no_speech_text: "No speech was detected.".into(),
    };
    Ok(Some((model, options)))
}

/// The error text, with what the user can do about a problem with the speech model `model`.
fn describe(error: &ConvertError, model: Option<AudioModel>) -> String {
    match (error, model) {
        (ConvertError::ModelRequired, _) => format!(
            "{error}; run `omnimark models fetch whisper-advanced` (574 MB) or `omnimark models fetch whisper-standard` (190 MB)"
        ),
        (ConvertError::ModelUnusable(_), Some(model)) => format!(
            "{error}; run `omnimark models fetch {}` to check it and download it again if it is damaged",
            speech_model_name(model)
        ),
        (ConvertError::OutOfMemory, Some(AudioModel::Advanced)) => {
            format!("{error}; the smaller model needs less: `--audio-model standard`")
        }
        _ => error.to_string(),
    }
}

fn convert(args: ConvertArgs) -> ExitCode {
    let bases: Vec<PathBuf> = [
        std::env::current_dir().ok(),
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let registry = default_registry(&RegistryConfig {
        pdfium_library: resolve_pdfium(args.pdfium.clone(), &bases, Path::is_file),
    });
    let mut options = ConvertOptions {
        extract_images: !args.no_images && !args.stdout,
        ocr_language: args.ocr_lang.into(),
        ..ConvertOptions::default()
    };
    if let Some(choice) = args.ocr {
        match build_engine(choice.into(), &engine_config(&args.models)) {
            Ok(engine) => options.ocr = Some(engine),
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    let mut audio_model = None;
    match audio_options(&args) {
        Ok(Some((model, audio))) => {
            audio_model = Some(model);
            options.audio = Some(audio);
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    }
    let allocator = OutputAllocator::new(&args.out);
    let cancel = CancelToken::new();
    let progress = |_: f32| {};
    let mut failed = false;

    for input in &args.inputs {
        if args.stdout {
            let mut sink = NullAssetSink;
            let mut ctx = ConvertContext {
                options: &options,
                assets: &mut sink,
                cancel: &cancel,
                progress: &progress,
            };
            match convert_isolated(&registry, input, &mut ctx) {
                Ok(document) => {
                    println!("{}", document.markdown);
                    for warning in &document.warnings {
                        eprintln!("warning {}: {warning}", input.display());
                    }
                }
                Err(error) => {
                    eprintln!(
                        "error {}: {}",
                        input.display(),
                        describe(&error, audio_model)
                    );
                    failed = true;
                }
            }
            continue;
        }

        if input
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
        {
            match write_zip_file(
                args.zip_output.into(),
                &registry,
                input,
                &allocator,
                &options,
                &cancel,
                &progress,
            ) {
                Ok(Some(written)) => {
                    println!(
                        "ok {} -> {} ({} files converted, {} skipped)",
                        input.display(),
                        written.output.display(),
                        written.converted,
                        written.skipped
                    );
                    for warning in &written.warnings {
                        eprintln!("warning {}: {warning}", input.display());
                    }
                    continue;
                }
                // An Office file with a .zip name: the normal converters take it.
                Ok(None) => {}
                Err(error) => {
                    eprintln!(
                        "error {}: {}",
                        input.display(),
                        describe(&error, audio_model)
                    );
                    failed = true;
                    continue;
                }
            }
        }

        let target = allocator.allocate(input);
        let mut dir_sink = DirAssetSink::new(target.assets_dir.clone());
        let mut null_sink = NullAssetSink;
        let sink: &mut dyn AssetSink = if options.extract_images {
            &mut dir_sink
        } else {
            &mut null_sink
        };
        let mut ctx = ConvertContext {
            options: &options,
            assets: sink,
            cancel: &cancel,
            progress: &progress,
        };
        let result = convert_isolated(&registry, input, &mut ctx).and_then(|document| {
            write_atomic(&target.markdown_path, &document.markdown)
                .map(|_| document)
                .map_err(Into::into)
        });
        match result {
            Ok(document) => {
                println!(
                    "ok {} -> {}",
                    input.display(),
                    target.markdown_path.display()
                );
                for warning in &document.warnings {
                    eprintln!("warning {}: {warning}", input.display());
                }
            }
            Err(error) => {
                let _ = dir_sink.remove();
                eprintln!(
                    "error {}: {}",
                    input.display(),
                    describe(&error, audio_model)
                );
                failed = true;
            }
        }
    }

    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Where a release or development build finds pdfium without `--pdfium`: the fetch scripts copy
/// the library to `vendor/pdfium/<name>` on every OS; the archive's own `bin/` (Windows) and
/// `lib/` (macOS, Linux) folders are fallbacks.
fn pdfium_candidates(base: &Path) -> Vec<PathBuf> {
    let name = pdfium_library_file_name();
    let vendor = base.join("vendor").join("pdfium");
    vec![
        vendor.join(name),
        vendor.join("bin").join(name),
        vendor.join("lib").join(name),
    ]
}

/// `--pdfium` (or `OMNIMARK_PDFIUM_PATH`, which clap reads into the same option) wins; otherwise
/// the first existing vendored library under each base folder, in order.
fn resolve_pdfium(
    explicit: Option<PathBuf>,
    bases: &[PathBuf],
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    explicit.or_else(|| {
        bases
            .iter()
            .flat_map(|base| pdfium_candidates(base))
            .find(|candidate| exists(candidate))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_errors_say_what_to_do() {
        use AudioModel::{Advanced, Standard};
        let missing = describe(&ConvertError::ModelRequired, None);
        assert!(missing.contains("`omnimark models fetch whisper-standard`"));
        assert!(missing.contains("`omnimark models fetch whisper-advanced`"));
        let damaged = ConvertError::ModelUnusable("bad magic".into());
        let text = describe(&damaged, Some(Standard));
        assert!(text.contains("bad magic"), "{text}");
        assert!(
            text.contains("`omnimark models fetch whisper-standard`"),
            "{text}"
        );
        // Only Advanced has a smaller model to fall back to.
        let text = describe(&ConvertError::OutOfMemory, Some(Advanced));
        assert!(text.contains("`--audio-model standard`"), "{text}");
        assert_eq!(
            describe(&ConvertError::OutOfMemory, Some(Standard)),
            ConvertError::OutOfMemory.to_string()
        );
    }

    #[test]
    fn pdfium_resolution_order() {
        let name = pdfium_library_file_name();
        let cwd = PathBuf::from("cwd");
        let exe = PathBuf::from("exe");
        let bases = [cwd.clone(), exe.clone()];
        let at = |p: PathBuf| move |c: &Path| c == p;

        // An explicit path (flag or env var) always wins.
        let explicit = Some(PathBuf::from("custom/pdfium"));
        assert_eq!(resolve_pdfium(explicit.clone(), &bases, |_| true), explicit);
        // vendor/pdfium/<name> under the current dir comes first ...
        let cwd_lib = cwd.join("vendor/pdfium").join(name);
        assert_eq!(
            resolve_pdfium(None, &bases, |c| c == cwd_lib || c.starts_with(&exe)),
            Some(cwd_lib.clone())
        );
        // ... then the archive's bin/ folder, then the executable's dir.
        let cwd_bin = cwd.join("vendor/pdfium/bin").join(name);
        assert_eq!(
            resolve_pdfium(None, &bases, at(cwd_bin.clone())),
            Some(cwd_bin)
        );
        let exe_lib = exe.join("vendor/pdfium").join(name);
        assert_eq!(
            resolve_pdfium(None, &bases, at(exe_lib.clone())),
            Some(exe_lib)
        );
        assert_eq!(resolve_pdfium(None, &bases, |_| false), None);
    }
}
