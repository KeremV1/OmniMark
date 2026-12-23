import { beforeEach, describe, expect, it } from 'vitest';
import type { AudioStatus } from '../api';
import type { AudioError, AudioState } from '../audio';
import { LANGS, loadLang, t } from '../i18n';
import { audioErrorText, choiceView, modelRows, updatingText } from './audiomodel';

const none: AudioStatus = {
  models: [
    { model: 'standard', sizeBytes: 190_085_487, installed: false },
    { model: 'advanced', sizeBytes: 574_041_195, installed: false },
  ],
  active: null,
};
const both: AudioStatus = { models: none.models.map((m) => ({ ...m, installed: true })), active: 'standard' };
const state = (change: Partial<AudioState> = {}): AudioState => ({ status: none, download: null, error: null, converting: false, updating: null, ...change });
const failure = (kind: AudioError['kind'], message = 'raw', neededBytes?: number): AudioError => ({ kind, message, model: 'advanced', neededBytes });

beforeEach(async () => void (await loadLang('en')));

describe('model choice dialog', () => {
  it('offers both models and waits for the size before downloading', () => {
    expect(choiceView(state())).toEqual({ mode: 'choice', canDownload: true });
    expect(choiceView(state({ status: null }))).toEqual({ mode: 'choice', canDownload: false });
  });

  it('shows a running download, also one started elsewhere', () => {
    const view = choiceView(state({ download: { model: 'standard', percent: 40 } }));
    expect(view).toEqual({ mode: 'downloading', canDownload: false });
  });

  it('allows another try after a failure', () => {
    expect(choiceView(state({ error: failure('network') }))).toEqual({ mode: 'choice', canDownload: true });
  });

  it('is finished once a model is in use', () => {
    expect(choiceView(state({ status: both })).mode).toBe('finished');
  });
});

describe('model rows', () => {
  it('describes the models in English', () => {
    expect(modelRows(state()).map((r) => [r.name, r.hint, r.size, r.state])).toEqual([
      ['Standard', 'Gives quick results and takes up little space. Ideal for English and Spanish.', '190.1 MB', 'Not installed'],
      ['Advanced', 'The most detailed results in every language. Takes longer on long recordings.', '574.0 MB', 'Not installed'],
    ]);
  });

  it('describes the models in Turkish', async () => {
    await loadLang('tr');
    expect(modelRows(state({ status: both })).map((r) => [r.name, r.hint, r.size, r.state])).toEqual([
      ['Standart', 'Kısa sürede sonuç verir, az yer kaplar. İngilizce ve İspanyolca için ideal.', '190,1 MB', 'Kullanılıyor'],
      ['Gelişmiş', 'Tüm dillerde en ayrıntılı sonuç. Uzun kayıtlarda daha çok zaman alır.', '574,0 MB', 'Yüklü'],
    ]);
  });

  it('still lists both models before the status is known', () => {
    expect(modelRows(state({ status: null })).map((r) => [r.model, r.size, r.state])).toEqual([
      ['standard', '', ''],
      ['advanced', '', ''],
    ]);
  });

  it('downloads what is missing and deletes what is installed', () => {
    const [standard, advanced] = modelRows(state({ status: { ...none, models: [both.models[0]!, none.models[1]!], active: 'standard' } }));
    expect(standard).toMatchObject({ installed: true, active: true, canDownload: false, canDelete: true });
    expect(advanced).toMatchObject({ installed: false, active: false, canDownload: true, canDelete: false });
  });

  it('blocks deleting during a conversion and everything during a download', () => {
    expect(modelRows(state({ status: both, converting: true })).every((r) => !r.canDelete)).toBe(true);
    expect(modelRows(state({ converting: true })).every((r) => r.canDownload)).toBe(true);
    const rows = modelRows(state({ status: { ...both, models: [both.models[0]!, none.models[1]!] }, download: { model: 'advanced', percent: 7 } }));
    expect(rows.map((r) => [r.canDownload, r.canDelete, r.percent])).toEqual([
      [false, false, null],
      [false, false, 7],
    ]);
    expect(modelRows(state({ status: both }), true).every((r) => !r.canDelete)).toBe(true);
    expect(modelRows(state(), true).every((r) => !r.canDownload)).toBe(true);
  });

  it('blocks downloads while an update is being installed and says why', () => {
    expect(modelRows(state({ updating: '0.3.0' })).every((r) => !r.canDownload)).toBe(true);
    expect(choiceView(state({ updating: '0.3.0' }))).toEqual({ mode: 'choice', canDownload: false });
    expect(updatingText(state({ updating: '0.3.0' }))).toBe('Update available (v0.3.0) · Installing…');
    expect(updatingText(state())).toBeNull();
  });
});

describe('texts', () => {
  it('says what to do about each failure', () => {
    const text = audioErrorText;
    expect(text(failure('network'))).toBe('The download failed. Check your internet connection and try again.');
    expect(text(failure('diskSpace', 'raw', 641_150_059))).toBe('Not enough disk space. Free up at least 641.2 MB and try again.');
    expect(text(failure('diskSpace', 'disk full'))).toBe('Download failed: disk full');
    expect(text(failure('other', 'checksum'))).toBe('Download failed: checksum');
    expect(text(failure('modelUnusable'))).toContain('download it again');
    expect(text(failure('outOfMemory'))).toContain('Standard');
    expect(text(failure('unsupportedCpu'))).toBe('This computer does not support audio transcription.');
    expect(text(failure('downloadBusy'))).toContain('Another download');
    expect(text(failure('busy'))).toBe('Another conversion is already running.');
  });

  it('names the settings section as the settings dialog does', async () => {
    for (const lang of LANGS) {
      await loadLang(lang);
      expect(t('error.modelUnusable'), lang).toContain(`${t('action.settings')} > ${t('settings.audio')}`);
    }
  });

  it('never leaves a placeholder behind', async () => {
    for (const lang of LANGS) {
      await loadLang(lang);
      for (const kind of ['network', 'diskSpace', 'other', 'modelRequired', 'modelUnusable', 'outOfMemory', 'unsupportedCpu', 'engineFailed', 'downloadBusy'] as const) {
        expect(audioErrorText(failure(kind, 'raw', 1)), `${lang}:${kind}`).not.toMatch(/[{}]/);
      }
    }
  });
});
