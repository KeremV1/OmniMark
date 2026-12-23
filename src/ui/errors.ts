import type { AppError, DownloadError } from '../api';
import { getLang, hasMessage, type MessageKey, t } from '../i18n';
import { formatMegabytes } from '../platform';

export function isAppError(e: unknown): e is AppError {
  return typeof e === 'object' && e !== null && 'kind' in e && 'message' in e;
}

/** User-facing text for a failed command. */
export function errorText(e: unknown): string {
  const key = isAppError(e) ? `error.${e.kind}` : '';
  return hasMessage(key) ? t(key) : t('error.generic');
}

/** The warnings of `formats/audio.rs` in the core. Those of other file types stay in English. */
const AUDIO_WARNINGS: Record<string, MessageKey> = {
  'Some of the audio could not be read; the transcript may be incomplete.': 'audio.incomplete',
  'No speech was detected.': 'audio.noSpeech',
};

/** User-facing text for a warning of a finished file. */
export function warningText(warning: string): string {
  const key = AUDIO_WARNINGS[warning];
  return key ? t(key) : warning;
}

/** User-facing text for a failed model download. */
export function downloadErrorText({ kind, message, neededBytes }: DownloadError): string {
  if (kind === 'network') return t('download.network');
  if (kind === 'diskSpace' && neededBytes !== undefined) return t('download.diskSpace', { size: formatMegabytes(neededBytes, getLang()) });
  return t('ocr.downloadFailed', { message });
}
