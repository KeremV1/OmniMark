import { AUDIO_MODELS, type AudioModel } from '../api';
import type { AudioError, AudioState, AudioStore } from '../audio';
import { getLang, t } from '../i18n';
import { formatMegabytes } from '../platform';
import { h, keepFocus, setText } from './dom';
import { downloadErrorText, errorText } from './errors';

export function modelName(model: AudioModel): string {
  return t(`audio.${model}`);
}

/** One model as the choice dialog and the settings show it. */
export interface ModelRow {
  model: AudioModel;
  name: string;
  hint: string;
  /** Empty until the status is known, like `state`. */
  size: string;
  state: string;
  installed: boolean;
  active: boolean;
  /** Set while this model downloads. */
  percent: number | null;
  canDownload: boolean;
  canDelete: boolean;
}

/** `otherDownload`: a download outside the store (OCR models) runs. */
export function modelRows(state: AudioState, otherDownload = false): ModelRow[] {
  const idle = state.download === null && !otherDownload;
  return AUDIO_MODELS.map((model) => {
    const info = state.status?.models.find((m) => m.model === model);
    const installed = info?.installed ?? false;
    const active = state.status?.active === model;
    return {
      model,
      name: modelName(model),
      hint: t(`audio.${model}Hint`),
      size: info ? formatMegabytes(info.sizeBytes, getLang()) : '',
      state: info ? t(active ? 'audio.inUse' : installed ? 'audio.installed' : 'audio.notInstalled') : '',
      installed,
      active,
      percent: state.download?.model === model ? state.download.percent : null,
      canDownload: info !== undefined && !installed && idle && state.updating === null,
      canDelete: installed && idle && !state.converting,
    };
  });
}

/** Why nothing can be downloaded while an update is being installed; `null` when none is. */
export function updatingText(state: AudioState): string | null {
  return state.updating === null ? null : `${t('update.available', { version: state.updating })} · ${t('update.installing')}`;
}

export function audioErrorText(error: AudioError): string {
  switch (error.kind) {
    case 'network':
    case 'diskSpace':
    case 'other':
      return downloadErrorText({ ...error, kind: error.kind });
    default:
      return errorText(error);
  }
}

export interface ChoiceView {
  mode: 'choice' | 'downloading' | 'finished';
  canDownload: boolean;
}

export function choiceView(state: AudioState): ChoiceView {
  if (state.download) return { mode: 'downloading', canDownload: false };
  if (state.status?.active) return { mode: 'finished', canDownload: false };
  return { mode: 'choice', canDownload: state.status !== null && state.updating === null };
}

/** Lets the user pick and download a speech model. Closing it does not stop the download. */
export function openAudioModelDialog(store: AudioStore, onClosed: () => void): HTMLDialogElement {
  store.clearError();

  const options = AUDIO_MODELS.map((model) => {
    const radio = h('input', {
      type: 'radio',
      name: 'audio-choice',
      id: `choice-${model}`,
      value: model,
      autofocus: model === 'advanced',
      'aria-describedby': `choice-${model}-hint`,
    }) as HTMLInputElement;
    radio.checked = model === (store.state().download?.model ?? 'advanced');
    const size = h('span', { class: 'model-size' });
    const el = h(
      'label',
      { class: 'model-option', for: `choice-${model}` },
      radio,
      h('span', { class: 'model-name' }, modelName(model)),
      size,
      h('small', { class: 'hint', id: `choice-${model}-hint` }, t(`audio.${model}Hint`)),
    );
    return { model, radio, size, el };
  });

  const optionList = h('div', { class: 'model-options', role: 'radiogroup', 'aria-labelledby': 'audio-choice-title' }, ...options.map((o) => o.el));

  const progressText = h('span', { id: 'choice-progress' });
  const percentText = h('span', { class: 'pct' });
  const progress = h('progress', { max: 100, value: 0, 'aria-labelledby': 'choice-progress' }) as HTMLProgressElement;
  const progressBox = h('div', { class: 'model-progress', hidden: true }, progressText, percentText, progress);
  const errorLine = h('p', { class: 'dialog-error', role: 'alert', hidden: true });
  const note = h('p', { class: 'dialog-note', role: 'status' });

  const close = h('button', { class: 'btn', type: 'button' });
  // Away from the place of Download, so a double-click there does not stop what it started.
  const stop = h('button', { class: 'btn dialog-stop', type: 'button', onclick: () => void store.stop() }, t('ocr.downloadCancel'));
  const download = h('button', { class: 'btn btn-primary', type: 'submit' }, t('audio.download')) as HTMLButtonElement;

  const form = h(
    'form',
    { method: 'dialog' },
    h('h2', { class: 'dialog-title', id: 'audio-choice-title' }, t('audio.chooseTitle')),
    note,
    optionList,
    progressBox,
    errorLine,
    h('div', { class: 'dialog-actions' }, stop, close, download),
  );
  const dialog = h('dialog', { class: 'dialog', 'aria-labelledby': 'audio-choice-title' }, form) as HTMLDialogElement;

  function render(state: AudioState): void {
    const view = choiceView(state);
    const downloading = view.mode === 'downloading';
    const rows = modelRows(state);
    options.forEach((option, i) => {
      if (state.download) option.radio.checked = option.model === state.download.model;
      option.radio.disabled = downloading;
      setText(option.size, rows[i]!.size);
    });
    optionList.classList.toggle('is-busy', downloading);
    setText(note, updatingText(state) ?? t('audio.once'));
    progressBox.hidden = !downloading;
    if (state.download) {
      progress.value = state.download.percent;
      setText(progressText, t('audio.downloading', { model: modelName(state.download.model) }));
      setText(percentText, t('status.percent', { n: state.download.percent }));
    }
    errorLine.hidden = state.error === null;
    setText(errorLine, state.error ? audioErrorText(state.error) : '');
    setText(close, t(downloading ? 'action.close' : 'action.cancel'));
    stop.hidden = !downloading;
    download.hidden = downloading;
    download.disabled = !view.canDownload;
  }

  const unsubscribe = store.subscribe(
    (state) => {
      keepFocus(form, () => render(state), [stop, download, close]);
      if (choiceView(state).mode === 'finished') dialog.close();
    },
    { showsErrors: true },
  );
  close.addEventListener('click', () => dialog.close());
  form.addEventListener('submit', (ev) => {
    ev.preventDefault();
    const chosen = options.find((o) => o.radio.checked);
    if (chosen) void store.download(chosen.model);
  });
  dialog.addEventListener('close', () => {
    unsubscribe();
    dialog.remove();
    onClosed();
  });

  render(store.state());
  document.body.append(dialog);
  dialog.showModal();
  if (!store.state().download) void store.refresh();
  return dialog;
}
