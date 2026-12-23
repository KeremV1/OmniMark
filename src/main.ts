import {
  type AppError,
  audioStatus,
  cancel,
  cancelDownload,
  convert,
  type ConvertEvent,
  deleteAudioModel,
  downloadAudioModel,
  getSettings,
  inspectFiles,
  openOutputDir,
  pickFiles,
  pickFolder,
  reveal,
  setAudioModel,
  type Settings,
  setSettings,
} from './api';
import { createAudioStore, initialAudioState } from './audio';
import { loadLang, resolveLang, t } from './i18n';
import {
  addEntries,
  applyEvent,
  beginBatch,
  convertiblePaths,
  emptyQueue,
  endBatch,
  failBatch,
  removablePaths,
  removePaths,
  setAllSelected,
  setAudioReady,
  setFilter,
  setSelected,
  startablePaths,
} from './queue';
import type { Actions, View } from './ui/context';
import { findUpdate, installUpdate, shouldCheckForUpdates } from './updater';
import { audioErrorText, openAudioModelDialog } from './ui/audiomodel';
import { openDetailsDialog } from './ui/details';
import { createDropzone, listenDragDrop } from './ui/dropzone';
import { errorText, isAppError } from './ui/errors';
import { createFirstRun } from './ui/firstrun';
import { createFooter } from './ui/footer';
import { createList } from './ui/list';
import { createPreview } from './ui/preview';
import { openSettingsDialog } from './ui/settings';
import { installShortcuts } from './ui/shortcuts';
import { createToolbar } from './ui/toolbar';
import { footerNotice } from './ui/update';

/** Most files one folder drop may add (mirrors the backend limit). */
const FOLDER_FILE_LIMIT = 1000;

const FALLBACK_SETTINGS: Settings = {
  outputDir: '',
  extractImages: true,
  workers: 2,
  language: 'auto',
  ocr: { enabled: false },
  onboarded: true,
  zipOutput: 'folder',
  checkUpdates: true,
};

let view: View = {
  queue: emptyQueue(),
  settings: FALLBACK_SETTINGS,
  preview: null,
  notice: null,
  dragging: false,
  update: null,
  audio: initialAudioState(),
};

/** Loads the chosen locale (English until it arrives or if it fails) and tags the document. */
async function applyLanguage(settings: Settings): Promise<void> {
  const systemLanguages = navigator.languages?.length ? navigator.languages : [navigator.language];
  const lang = await loadLang(resolveLang(settings.language, systemLanguages));
  document.documentElement.lang = lang;
}

type Ui = { update(view: View): void; listHasFocus(): boolean; focusRow(path: string): void; closeMenu(): boolean; destroy(): void };
let ui: Ui | null = null;

function setView(next: Partial<View>): void {
  view = { ...view, ...next };
  ui?.update(view);
}

const audio = createAudioStore(
  {
    status: audioStatus,
    download: downloadAudioModel,
    cancelDownload,
    select: setAudioModel,
    remove: deleteAudioModel,
  },
  (error) => setView({ notice: { tone: 'error', text: audioErrorText(error) } }),
);
audio.subscribe((state) => {
  const queue = state.status === view.audio.status ? view.queue : setAudioReady(view.queue, state.status?.active != null);
  setView({ audio: state, queue });
});

/** What to say about files that were not added, if anything. */
function addedNotice(truncated: boolean, skipped: number): View['notice'] {
  if (truncated) return { tone: 'info', text: t('notice.truncated', { n: FOLDER_FILE_LIMIT }) };
  if (skipped > 0) return { tone: 'info', text: skipped === 1 ? t('notice.skipped1') : t('notice.skipped', { n: skipped }) };
  return null;
}

function addPaths(paths: string[]): void {
  inspectFiles(paths)
    .then(({ entries, truncated, skipped }) => {
      setView({
        queue: addEntries(view.queue, entries),
        notice: addedNotice(truncated, skipped) ?? view.notice,
      });
    })
    .catch(actions.fail);
}

function onConvertEvent(event: ConvertEvent): void {
  setView({ queue: applyEvent(view.queue, event) });
  if (event.event === 'fileFailed' && event.data.kind === 'modelRequired') void audio.refresh();
}

function convertPaths(requested: string[]): void {
  const paths = startablePaths(view.queue, requested);
  if (paths.length === 0 || view.queue.running || view.audio.updating !== null) return;
  setView({ queue: beginBatch(view.queue, paths), notice: null });
  audio.setConverting(true);
  convert(paths, t('warning.noSpeech'), onConvertEvent)
    .then(() => setView({ queue: endBatch(view.queue) }))
    .catch((err: unknown) => {
      const error: AppError = isAppError(err) ? err : { kind: 'io', message: String(err) };
      setView({ queue: failBatch(view.queue, error), notice: { tone: 'error', text: errorText(err) } });
    })
    .finally(() => audio.setConverting(false));
}

const actions: Actions = {
  addFiles() {
    pickFiles(t('dialog.allFiles'))
      .then((paths) => paths.length > 0 && addPaths(paths))
      .catch(actions.fail);
  },
  addPaths,
  removeSelected() {
    const paths = removablePaths(view.queue);
    const queue = removePaths(view.queue, paths);
    setView({ queue, preview: view.preview && paths.includes(view.preview) ? null : view.preview });
  },
  removePath(path) {
    setView({ queue: removePaths(view.queue, [path]), preview: view.preview === path ? null : view.preview });
  },
  setSelected(path, value) {
    setView({ queue: setSelected(view.queue, path, value) });
  },
  setAllSelected(value) {
    setView({ queue: setAllSelected(view.queue, value) });
  },
  setFilter(filter) {
    setView({ queue: setFilter(view.queue, filter) });
  },
  convertSelected() {
    convertPaths(convertiblePaths(view.queue));
  },
  convertPaths,
  cancel() {
    cancel().catch(actions.fail);
  },
  openPreview(path) {
    setView({ preview: path });
  },
  closePreview() {
    setView({ preview: null });
  },
  showDetails(path) {
    const item = view.queue.items.find((i) => i.path === path);
    if (item) openDetailsDialog(item);
  },
  reveal(path) {
    reveal(path).catch(actions.fail);
  },
  changeOutputDir() {
    pickFolder()
      .then((dir) => (dir ? saveSettings({ ...view.settings, outputDir: dir, onboarded: true }) : undefined))
      .catch(actions.fail);
  },
  dismissFirstRun() {
    saveSettings({ ...view.settings, onboarded: true }).catch(actions.fail);
  },
  openOutputDir() {
    openOutputDir().catch(actions.fail);
  },
  openSettings() {
    openSettingsDialog({ settings: view.settings, onSave: saveSettings, describeError: errorText, audio });
  },
  chooseAudioModel(path) {
    openAudioModelDialog(audio, () => {
      // The button that opened the dialog is gone once a model is installed.
      if (document.activeElement === document.body) ui?.focusRow(path);
    });
  },
  stopAudioDownload() {
    void audio.stop();
  },
  installUpdate() {
    const current = view.update;
    const offer = footerNotice(view);
    if (!current || !offer || offer.busy) return;
    setView({ update: { ...current, phase: 'installing' } });
    // The restart comes as soon as the update is downloaded: nothing may start until then.
    audio.setUpdating(current.version);
    installUpdate().catch((err: unknown) => {
      console.error('update install failed', err);
      setView({ update: { ...current, phase: 'failed' } });
      audio.setUpdating(null);
    });
  },
  dismissNotice() {
    setView({ notice: null });
  },
  setDragging(value) {
    if (view.dragging !== value) setView({ dragging: value });
  },
  fail(error) {
    console.error(error);
    setView({ notice: { tone: 'error', text: errorText(error) } });
  },
};

async function saveSettings(next: Settings): Promise<void> {
  const stored = await setSettings(next);
  const languageChanged = stored.language !== view.settings.language;
  view = { ...view, settings: stored };
  if (languageChanged) {
    await applyLanguage(stored);
    mount();
  } else {
    ui?.update(view);
  }
}

function createNotice() {
  const text = document.createElement('span');
  const close = document.createElement('button');
  close.type = 'button';
  close.className = 'btn-icon btn-icon-small';
  close.textContent = '×';
  close.addEventListener('click', () => actions.dismissNotice());
  const el = document.createElement('div');
  el.className = 'notice';
  el.setAttribute('role', 'status');
  el.append(text, close);
  return {
    el,
    update(v: View) {
      el.hidden = v.notice === null;
      if (v.notice) {
        el.dataset.tone = v.notice.tone;
        text.textContent = v.notice.text;
        close.setAttribute('aria-label', t('action.close'));
        close.title = t('action.close');
      }
    },
  };
}

/** Builds (or rebuilds, after a language change) the whole window from `view`. */
function mount(): void {
  const app = document.querySelector<HTMLElement>('#app');
  if (!app) return;
  // Tear down the previous window's global listeners and observers before rebuilding.
  ui?.destroy();

  const toolbar = createToolbar(actions);
  const notice = createNotice();
  const list = createList(actions);
  const dropzone = createDropzone(actions);
  const preview = createPreview(actions);
  const footer = createFooter(actions);
  const firstRun = createFirstRun(actions);

  const pane = document.createElement('div');
  pane.className = 'pane';
  pane.append(firstRun.el, list.el, dropzone.el, dropzone.overlay);
  const content = document.createElement('main');
  content.className = 'content';
  content.append(pane, preview.el);

  app.replaceChildren(toolbar.el, notice.el, content, footer.el);
  document.title = t('app.title');

  ui = {
    update(v) {
      document.body.classList.toggle('is-dragging', v.dragging);
      list.el.hidden = v.queue.items.length === 0;
      toolbar.update(v);
      notice.update(v);
      list.update(v);
      dropzone.update(v);
      preview.update(v);
      footer.update(v);
      firstRun.update(v);
    },
    listHasFocus: () => list.hasFocus(),
    focusRow: (path) => list.focusRow(path),
    closeMenu: () => list.closeMenu(),
    destroy: () => list.destroy(),
  };
  ui.update(view);
}

async function boot(): Promise<void> {
  let scenario: ((a: Actions) => void) | null = null;
  if (import.meta.env.DEV && !('__TAURI_INTERNALS__' in window)) {
    const mock = await import('./dev-mock');
    mock.installDevMock();
    scenario = mock.runScenario;
  }

  try {
    view = { ...view, settings: await getSettings() };
  } catch (err) {
    console.error(err);
  }
  await applyLanguage(view.settings);
  mount();
  void audio.refresh();

  installShortcuts({
    addFiles: () => actions.addFiles(),
    convert: () => actions.convertSelected(),
    removeSelected: () => {
      if (!ui?.listHasFocus()) return false;
      actions.removeSelected();
      return true;
    },
    escape: () => {
      if (ui?.closeMenu()) return true;
      if (view.preview) {
        actions.closePreview();
        return true;
      }
      return false;
    },
  });

  if (shouldCheckForUpdates(view.settings)) {
    void findUpdate().then((version) => {
      if (version) setView({ update: { version, phase: 'available' } });
    });
  }

  listenDragDrop(actions).catch((err: unknown) => console.error('drag and drop unavailable', err));
  scenario?.(actions);
}

void boot();
