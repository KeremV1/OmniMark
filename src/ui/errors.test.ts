import { describe, expect, it } from 'vitest';
import source from '../../crates/omnimark-core/src/warning.rs?raw';
import { hasMessage, LANGS, loadLang, t } from '../i18n';
import { errorText, warningText } from './errors';

describe('unsupported audio', () => {
  it('says what to do, in every language', async () => {
    for (const lang of LANGS) {
      await loadLang(lang);
      const other = errorText({ kind: 'unsupportedAudio', message: 'raw' });
      expect(other, lang).toMatch(/MP3.*M4A/);
    }
  });
});

describe('warnings', () => {
  /** The variants the core can send and their values, so a new one cannot stay untranslated. */
  const body = /pub enum Warning \{([\s\S]*?)\n\}/.exec(source)![1]!;
  const variants = [...body.matchAll(/^ {4}([A-Z]\w+)(?: \{([^}]*)\})?,$/gm)].map(([, name, fields]) => ({
    kind: name![0]!.toLowerCase() + name!.slice(1),
    values: [...(fields ?? '').matchAll(/(\w+):/g)].map((m) => m[1]!).sort(),
  }));

  it('all have a text with the values the core sends', async () => {
    expect(variants.length).toBeGreaterThan(30);
    await loadLang('en');
    for (const { kind, values } of variants) {
      const key = `warning.${kind}`;
      expect(hasMessage(key), key).toBe(true);
      if (hasMessage(key)) expect([...t(key).matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort(), key).toEqual(values);
    }
  });

  it('are shown in the language of the interface', async () => {
    const zip = { kind: 'zipFailed', count: 5, names: ['a.pdf', 'b.pdf', 'c.pdf'], message: 'raw' };
    const nested = { kind: 'inFile', file: 'a/b.pdf', warning: { kind: 'pageWithoutText', page: 3 }, message: 'raw' };
    await loadLang('en');
    expect(warningText(zip)).toBe('Skipped, could not be converted (5): a.pdf, b.pdf, c.pdf and 2 more');
    await loadLang('tr');
    expect(warningText({ ...zip, count: 3 })).toBe('Atlandı, dönüştürülemedi (3): a.pdf, b.pdf, c.pdf');
    expect(warningText(nested)).toBe('a/b.pdf: 3. sayfada metin katmanı yok (taranmış olabilir). Okumak için OCR’yi açın.');
  });

  it('fall back to the English text for an unknown kind', () => {
    expect(warningText({ kind: 'fromTheFuture', message: 'Something new.' })).toBe('Something new.');
  });
});
