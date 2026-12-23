import type { Lang } from './i18n';

export function isMac(userAgent: string = navigator.userAgent): boolean {
  return /Macintosh|Mac OS X|iPhone|iPad/i.test(userAgent);
}

export function modKeyLabel(): string {
  return isMac() ? '⌘' : 'Ctrl';
}

/** `512 B`, `2,4 MB` (tr) / `2.4 MB` (en); decimal separator per language. Binary units (1024). */
export function formatBytes(n: number, lang: Lang): string {
  if (n < 1024) return `${n} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let value = n / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  const text = new Intl.NumberFormat(lang, { minimumFractionDigits: 1, maximumFractionDigits: 1, useGrouping: false }).format(value);
  return `${text} ${units[unit]}`;
}

/** "12,2 MB" (tr) or "12.2 MB" (en): decimal megabytes with one decimal. */
export function formatMegabytes(bytes: number, lang: Lang): string {
  return `${new Intl.NumberFormat(lang, { minimumFractionDigits: 1, maximumFractionDigits: 1 }).format(bytes / 1_000_000)} MB`;
}

export function fileName(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}
