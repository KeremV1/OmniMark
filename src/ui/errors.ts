import type { AppError, DownloadError, Warning } from '../api';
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

/** User-facing text for a warning of a finished file. */
export function warningText(warning: Warning): string {
  const key = `warning.${warning.kind}`;
  if (!hasMessage(key)) return warning.message ?? warning.kind;
  const vars: Record<string, string | number> = {};
  for (const [name, value] of Object.entries(warning)) {
    if (typeof value === 'string' || typeof value === 'number') vars[name] = value;
  }
  if (warning.names) {
    const names = warning.names.join(', ');
    const more = (warning.count ?? 0) - warning.names.length;
    vars.names = more > 0 ? t('warning.andMore', { names, n: more }) : names;
  }
  if (warning.warning) vars.warning = warningText(warning.warning);
  return t(key, vars);
}

/** User-facing text for a failed model download. */
export function downloadErrorText({ kind, message, neededBytes }: DownloadError): string {
  if (kind === 'network') return t('download.network');
  if (kind === 'diskSpace' && neededBytes !== undefined) return t('download.diskSpace', { size: formatMegabytes(neededBytes, getLang()) });
  return t('ocr.downloadFailed', { message });
}
