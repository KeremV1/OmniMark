import { Channel, invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';

/** Mirrors `omnimark_core::detect::FileKind` (serialized camelCase). */
export type FileKind =
  | 'pdf'
  | 'word'
  | 'excel'
  | 'powerPoint'
  | 'html'
  | 'csv'
  | 'text'
  | 'json'
  | 'image'
  | 'zip'
  | 'audio'
  | 'unknown';

/** Error kinds from the core (`ErrorKind`) plus the app-level ones (`AppError`). */
export type ErrorKind =
  | 'unsupported'
  | 'unsupportedAudio'
  | 'unsupportedVideo'
  | 'corrupt'
  | 'encrypted'
  | 'tooLarge'
  | 'cancelled'
  | 'io'
  | 'missingComponent'
  | 'modelRequired'
  | 'modelUnusable'
  | 'outOfMemory'
  | 'unsupportedCpu'
  | 'engineFailed'
  /** Set by the interface: the run ended without a result for the file. */
  | 'interrupted'
  | 'busy'
  | 'downloadBusy'
  | 'invalidPath';

export interface AppError {
  kind: ErrorKind;
  message: string;
}

export interface FileEntry {
  path: string;
  name: string;
  kind: FileKind;
  size: number;
  supported: boolean;
  /** Why it is not supported, where there is more to say than that. */
  error?: AppError | null;
}

export type SettingsLanguage = 'auto' | 'en' | 'tr' | 'ru' | 'de' | 'es' | 'fr' | 'pt-BR';

export interface OcrSettings {
  enabled: boolean;
}

/** What a converted `.zip` becomes: a folder tree, one combined file or a zip of the folder tree. */
export type ZipOutput = 'folder' | 'single' | 'zip';

export interface Settings {
  outputDir: string;
  extractImages: boolean;
  workers: number;
  language: SettingsLanguage;
  ocr: OcrSettings;
  /** The first-run card was answered. */
  onboarded: boolean;
  zipOutput: ZipOutput;
  /** Look for a new version at startup. */
  checkUpdates: boolean;
}

/** Which OCR engine will run and whether it is ready (`ocr_status`). */
export interface OcrStatus {
  /** `null` = this build has no OCR engine. */
  engine: 'windows' | 'ocrs' | null;
  ready: boolean;
  /** ocrs is the engine and its models still have to be downloaded. */
  needsDownload: boolean;
  ocrsDownloadBytes: number;
  downloading: boolean;
}

/** The speech models, smaller one first. */
export const AUDIO_MODELS = ['standard', 'advanced'] as const;
export type AudioModel = (typeof AUDIO_MODELS)[number];

export interface AudioModelStatus {
  model: AudioModel;
  sizeBytes: number;
  installed: boolean;
}

/** Which speech models are installed and which one transcribes (`audio_status`). */
export interface AudioStatus {
  models: AudioModelStatus[];
  /** `null` = none is installed. */
  active: AudioModel | null;
}

/** The graphics card that can transcribe (`audio_gpu`). */
export interface AudioGpu {
  /** `null` when the driver does not answer. */
  name: string | null;
  enabled: boolean;
  /** Not tried out on this system yet. */
  experimental: boolean;
}

/** Why a model download failed. */
export type DownloadFailure = 'network' | 'diskSpace' | 'other';

export interface DownloadError {
  kind: DownloadFailure;
  message: string;
  /** With `diskSpace`: the free space the download asks for. */
  neededBytes?: number;
}

export type DownloadEvent =
  | { event: 'progress'; data: { downloaded: number; total: number } }
  | { event: 'finished' }
  | { event: 'failed'; data: DownloadError }
  | { event: 'cancelled' };

export interface OutlineHeading {
  level: number;
  text: string;
  /** The heading line lies inside the returned (capped) text. */
  inPreview: boolean;
}

export interface OutputText {
  text: string;
  truncated: boolean;
  /** Size of the whole file in bytes. */
  totalBytes: number;
  /** Exact byte length of `text`. */
  shownBytes: number;
  /** Headings of the whole document, not only of the returned text. */
  headings: OutlineHeading[];
  headingsTruncated: boolean;
}

/** Set on a finished `.zip`: how it was written and how many files were converted or skipped. */
export interface ZipInfo {
  mode: ZipOutput;
  converted: number;
  skipped: number;
}

/** What a conversion skipped or changed. The other fields are the values of its text (`warning.rs`). */
export interface Warning {
  kind: string;
  /** English text, for a kind without a translation. */
  message?: string;
  count?: number;
  /** The first files of an archive that `count` is about. */
  names?: string[];
  /** For `inFile`: what happened to that file of the archive. */
  warning?: Warning;
  [value: string]: unknown;
}

export type ConvertEvent =
  | { event: 'started'; data: { total: number } }
  | { event: 'fileStarted'; data: { path: string } }
  | { event: 'progress'; data: { path: string; fraction: number } }
  | { event: 'fileFinished'; data: { path: string; output: string; warnings: Warning[]; zip?: ZipInfo | null } }
  | { event: 'fileFailed'; data: { path: string; kind: ErrorKind; message: string } }
  | { event: 'fileCancelled'; data: { path: string } }
  | { event: 'finished'; data: { ok: number; failed: number; cancelled: number } };

/** Extensions the converters accept. */
export const SUPPORTED_EXTENSIONS = [
  'pdf', 'docx', 'xlsx', 'xlsm', 'xls', 'ods', 'pptx', 'html', 'htm', 'csv', 'txt', 'md', 'markdown', 'json', 'jsonl',
  'jpg', 'jpeg', 'png', 'webp', 'gif', 'bmp', 'tif', 'tiff', 'zip',
  'mp3', 'm4a', 'm4b', 'wav', 'flac', 'ogg', 'oga', 'opus',
];

/** `skipped`: files in dropped folders that no converter takes. */
export function inspectFiles(paths: string[]): Promise<{ entries: FileEntry[]; truncated: boolean; skipped: number }> {
  return invoke('inspect_files', { paths });
}

/**
 * Resolves when the batch ends; rejects with an `AppError` (for example `busy`).
 * `noSpeechText` goes into the Markdown of a recording in which nobody speaks.
 */
export function convert(files: string[], noSpeechText: string, onEvent: (e: ConvertEvent) => void): Promise<void> {
  const channel = new Channel<ConvertEvent>();
  channel.onmessage = onEvent;
  return invoke('convert', { files, noSpeechText, onEvent: channel });
}

export function cancel(): Promise<void> {
  return invoke('cancel');
}

export function readOutput(path: string): Promise<OutputText> {
  return invoke('read_output', { path });
}

/** Opens a produced `.md` in the default application. */
export function openOutput(path: string): Promise<void> {
  return invoke('open_output', { path });
}

/** Asks the backend to re-apply the WebView2 memory level (no-op off Windows). */
export function trimMemory(): Promise<void> {
  return invoke('trim_memory');
}

export function openOutputDir(): Promise<void> {
  return invoke('open_output_dir');
}

export function reveal(path: string): Promise<void> {
  return invoke('reveal', { path });
}

export function openLogDir(): Promise<void> {
  return invoke('open_log_dir');
}

export function getSettings(): Promise<Settings> {
  return invoke('get_settings');
}

/** Returns the sanitized settings the backend actually stored. */
export function setSettings(settings: Settings): Promise<Settings> {
  return invoke('set_settings', { settings });
}

/** `allFilesLabel` is the localized name of the catch-all filter, for example `t('dialog.allFiles')`. */
export async function pickFiles(allFilesLabel: string): Promise<string[]> {
  const picked = await open({
    multiple: true,
    directory: false,
    filters: [
      { name: 'OmniMark', extensions: SUPPORTED_EXTENSIONS },
      { name: allFilesLabel, extensions: ['*'] },
    ],
  });
  return picked ?? [];
}

export async function pickFolder(): Promise<string | null> {
  const picked = await open({ multiple: false, directory: true });
  return picked ?? null;
}

export function ocrStatus(): Promise<OcrStatus> {
  return invoke('ocr_status');
}

/** Resolves when the download ends (see the last event for the outcome); rejects with an `AppError` (for example `downloadBusy`). */
export function downloadOcrModels(onEvent: (e: DownloadEvent) => void): Promise<void> {
  const channel = new Channel<DownloadEvent>();
  channel.onmessage = onEvent;
  return invoke('download_ocr_models', { onEvent: channel });
}

export function audioStatus(): Promise<AudioStatus> {
  return invoke('audio_status');
}

/** Like `downloadOcrModels`; the backend has made the model active before `finished` arrives. */
export function downloadAudioModel(model: AudioModel, onEvent: (e: DownloadEvent) => void): Promise<void> {
  const channel = new Channel<DownloadEvent>();
  channel.onmessage = onEvent;
  return invoke('download_audio_model', { model, onEvent: channel });
}

export function setAudioModel(model: AudioModel): Promise<AudioStatus> {
  return invoke('set_audio_model', { model });
}

/** `null` without a usable graphics card. The first call takes a moment: it asks the driver. */
export function audioGpu(): Promise<AudioGpu | null> {
  return invoke('audio_gpu');
}

export function setAudioGpu(enabled: boolean): Promise<void> {
  return invoke('set_audio_gpu', { enabled });
}

/** Rejects with `busy` during a conversion and `downloadBusy` during a download. */
export function deleteAudioModel(model: AudioModel): Promise<AudioStatus> {
  return invoke('delete_audio_model', { model });
}

/** Stops the running download, OCR or speech: the backend allows only one at a time. */
export function cancelDownload(): Promise<void> {
  return invoke('cancel_download');
}
