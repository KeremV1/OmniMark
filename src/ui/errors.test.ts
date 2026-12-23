import { describe, expect, it } from 'vitest';
import { LANGS, loadLang } from '../i18n';
import { errorText } from './errors';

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
