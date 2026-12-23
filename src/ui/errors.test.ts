import { describe, expect, it } from 'vitest';
import audioSource from '../../crates/omnimark-core/src/formats/audio.rs?raw';
import { LANGS, loadLang, t } from '../i18n';
import { errorText, warningText } from './errors';

describe('unsupported audio', () => {
  it('names Opus only for Opus and says what to do, in every language', async () => {
    for (const lang of LANGS) {
      await loadLang(lang);
      const opus = errorText({ kind: 'unsupportedOpus', message: 'raw' });
      const other = errorText({ kind: 'unsupportedAudio', message: 'raw' });
      for (const word of ['Opus', 'WhatsApp', 'Telegram', 'MP3', 'M4A']) expect(opus, lang).toContain(word);
      expect(other, lang).toMatch(/MP3.*M4A/);
      expect(other, lang).not.toContain('Opus');
    }
  });
});

describe('audio warnings', () => {
  /** The texts the core sends, so a change there cannot silently end the translation. */
  const warnings = [...audioSource.matchAll(/pub const \w+_WARNING: &str =\s*"([^"]+)"/g)].map((m) => m[1]!);

  it('are shown in the language of the interface', async () => {
    expect(warnings).toHaveLength(2);
    for (const lang of LANGS) {
      await loadLang(lang);
      expect(warnings.map(warningText).sort(), lang).toEqual([t('audio.incomplete'), t('audio.noSpeech')].sort());
      if (lang !== 'en') for (const w of warnings) expect(warningText(w), lang).not.toBe(w);
    }
  });

  it('leave the warnings of other files as they are', () => {
    expect(warningText('Page 4: an image could not be extracted.')).toBe('Page 4: an image could not be extracted.');
  });
});
