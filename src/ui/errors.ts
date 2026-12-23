import type { AppError, DownloadError } from '../api';
import { getLang, hasMessage, t } from '../i18n';
import { formatMegabytes } from '../platform';

export function isAppError(e: unknown): e is AppError {
  return typeof e === 'object' && e !== null && 'kind' in e && 'message' in e;
}

/** User-facing text for a failed command. */
export function errorText(e: unknown): string {
  const key = isAppError(e) ? `error.${e.kind}` : '';
  return hasMessage(key) ? t(key) : t('error.generic');
}

/** User-facing text for a failed model download. */
export function downloadErrorText({ kind, message, neededBytes }: DownloadError): string {
  if (kind === 'network') return t('download.network');
  if (kind === 'diskSpace' && neededBytes !== undefined) return t('download.diskSpace', { size: formatMegabytes(neededBytes, getLang()) });
  return t('ocr.downloadFailed', { message });
}
