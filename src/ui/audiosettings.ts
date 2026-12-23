import { audioGpu, setAudioGpu } from '../api';
import type { AudioError, AudioStore } from '../audio';
import { t } from '../i18n';
import { audioErrorText, modelRows, updatingText } from './audiomodel';
import { h, keepFocus, setText } from './dom';
import { errorText } from './errors';

export interface AudioSection {
  el: HTMLElement;
  /** The OCR models are downloading; only one download may run at a time. */
  setOtherDownload(running: boolean): void;
  destroy(): void;
}

/**
 * Settings > Audio. Every change applies at once, whatever happens to the rest of the dialog.
 * `showError` gets the text of a new error, or `null` when the last one is over.
 */
export function createAudioSection(store: AudioStore, showError: (text: string | null) => void): AudioSection {
  store.clearError();
  let otherDownload = false;
  let shownError: AudioError | null = null;

  const rows = modelRows(store.state()).map(({ model, name, hint }) => {
    const id = `audio-${model}`;
    const radio = h('input', {
      type: 'radio',
      name: 'audio-model',
      id,
      'aria-describedby': `${id}-hint ${id}-meta`,
      onchange: () => void store.select(model),
    }) as HTMLInputElement;
    const meta = h('small', { class: 'model-meta', id: `${id}-meta` });
    // The button text alone ("Delete") does not say which model it is about.
    const button = (key: 'audio.download' | 'audio.delete' | 'ocr.downloadCancel', action: string, onclick: () => void) =>
      h('button', { class: 'btn btn-small', type: 'button', id: `${id}-${action}`, 'aria-labelledby': `${id}-${action} ${id}-name`, onclick }, t(key)) as HTMLButtonElement;
    const download = button('audio.download', 'download', () => void store.download(model));
    const remove = button('audio.delete', 'delete', () => void store.remove(model));
    const stop = button('ocr.downloadCancel', 'stop', () => void store.stop());
    const progress = h('progress', { max: 100, value: 0, 'aria-labelledby': `${id}-name` }) as HTMLProgressElement;
    const progressText = h('span', { class: 'ocr-progress-text' });
    const progressRow = h('div', { class: 'ocr-progress', hidden: true }, progress, progressText, stop);
    const el = h(
      'div',
      { class: 'model-row' },
      radio,
      h(
        'label',
        { for: id },
        h('span', { class: 'model-name', id: `${id}-name` }, name),
        h('small', { class: 'hint', id: `${id}-hint` }, hint),
        meta,
      ),
      download,
      remove,
      progressRow,
    );
    return { radio, meta, download, remove, stop, progress, progressText, progressRow, el };
  });

  // Shown once a graphics card is known.
  const gpuBox = h('input', { type: 'checkbox', id: 'audio-gpu', 'aria-describedby': 'audio-gpu-hint', onchange: () => void changeGpu() }) as HTMLInputElement;
  const gpuName = h('span', {});
  const gpuHint = h('small', { class: 'hint', id: 'audio-gpu-hint' });
  const gpuRow = h('div', { class: 'field field-check audio-gpu', hidden: true }, gpuBox, h('label', { for: 'audio-gpu' }, gpuName, gpuHint));

  async function loadGpu(): Promise<void> {
    const gpu = await audioGpu().catch(() => null);
    if (!gpu) return;
    gpuBox.checked = gpu.enabled;
    setText(gpuName, gpu.name === null ? t('settings.gpuUnnamed') : t('settings.gpu', { name: gpu.name }));
    setText(gpuHint, [t('settings.gpuHint'), gpu.experimental ? t('settings.gpuExperimental') : ''].filter(Boolean).join(' '));
    gpuRow.hidden = false;
  }

  async function changeGpu(): Promise<void> {
    const enabled = gpuBox.checked;
    try {
      await setAudioGpu(enabled);
      showError(null);
    } catch (err) {
      gpuBox.checked = !enabled;
      showError(errorText(err));
    }
  }

  const hint = h('small', { class: 'hint', role: 'status' });
  const el = h(
    'fieldset',
    { class: 'speech' },
    h('legend', {}, t('settings.audio')),
    hint,
    ...rows.map((r) => r.el),
    gpuRow,
  );

  function render(): void {
    const state = store.state();
    setText(hint, updatingText(state) ?? t('settings.audioHint'));
    modelRows(state, otherDownload).forEach((view, i) => {
      const row = rows[i]!;
      const downloading = view.percent !== null;
      const change = () => {
        row.radio.checked = view.active;
        row.radio.disabled = !view.installed;
        setText(row.meta, [view.size, view.state].filter(Boolean).join(' · '));
        row.download.hidden = view.installed || downloading;
        row.download.disabled = !view.canDownload;
        row.remove.hidden = !view.installed || downloading;
        row.remove.disabled = !view.canDelete;
        row.progressRow.hidden = !downloading;
        if (view.percent !== null) {
          row.progress.value = view.percent;
          setText(row.progressText, t('ocr.downloading', { percent: view.percent }));
        }
      };
      keepFocus(row.el, change, [row.stop, row.radio, row.download]);
    });
    if (state.error !== shownError) {
      shownError = state.error;
      showError(shownError && audioErrorText(shownError));
    }
  }

  const unsubscribe = store.subscribe(render, { showsErrors: true });
  render();
  void store.refresh();
  void loadGpu();

  return {
    el,
    setOtherDownload(running) {
      otherDownload = running;
      render();
    },
    destroy: unsubscribe,
  };
}
