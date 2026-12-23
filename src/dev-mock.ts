/**
 * Fake backend for `npm run dev` in a plain browser (no Tauri). Loaded only when
 * `import.meta.env.DEV && !('__TAURI_INTERNALS__' in window)`, so it never ships.
 *
 * `?scenario=` picks a screen for screenshots: `queue` (default), `empty`, `drag`,
 * `idle` (files added, nothing converted), `preview`, `settings`, `details`, `menu`,
 * `settings-audio` (scrolled to the audio section), `audio` (a row needs a speech model),
 * `audio-model` (its choice dialog), `audio-download` (download running, dialog closed),
 * `audio-dialog` (download running in the dialog), `audio-failed` (download failed in the dialog).
 * `&lang=en|tr|ru|de|es|fr|pt-BR` forces the UI language.
 */
import type { Channel } from '@tauri-apps/api/core';
import { mockConvertFileSrc, mockIPC, mockWindows } from '@tauri-apps/api/mocks';
import type { AudioModel, AudioStatus, ConvertEvent, DownloadEvent, FileEntry, OcrStatus, Settings } from './api';
import { isLang } from './i18n';
import type { Actions } from './ui/context';

const DIR = 'C:\\Users\\alex\\Documents\\Reports';
const OUT = 'C:\\Users\\alex\\Documents\\OmniMark';

const SAMPLES: FileEntry[] = [
  { path: `${DIR}\\Yıllık rapor 2026.pdf`, name: 'Yıllık rapor 2026.pdf', kind: 'pdf', size: 2_516_582, supported: true },
  { path: `${DIR}\\Ürün yol haritası sunumu.pptx`, name: 'Ürün yol haritası sunumu.pptx', kind: 'powerPoint', size: 8_493_465, supported: true },
  { path: `${DIR}\\Bütçe 2027.xlsx`, name: 'Bütçe 2027.xlsx', kind: 'excel', size: 184_320, supported: true },
  { path: `${DIR}\\ofis-fotoğrafı.jpg`, name: 'ofis-fotoğrafı.jpg', kind: 'image', size: 1_258_291, supported: true },
  { path: `${DIR}\\Sözleşme taslağı.docx`, name: 'Sözleşme taslağı.docx', kind: 'word', size: 56_320, supported: true },
  { path: `${DIR}\\Proje dosyaları.zip`, name: 'Proje dosyaları.zip', kind: 'zip', size: 4_194_304, supported: true },
  { path: `${DIR}\\Toplantı kaydı.m4a`, name: 'Toplantı kaydı.m4a', kind: 'audio', size: 21_390_950, supported: true },
];

const SAMPLE_MARKDOWN = `# Yıllık rapor 2026

Bu rapor, şirketin 2026 yılı faaliyetlerini ve **temel göstergelerini** özetler.

## Öne çıkanlar

- Gelir bir önceki yıla göre %18 arttı.
- Yeni iki bölge ofisi açıldı.
- Müşteri memnuniyeti 4,6 / 5 oldu.

## Çeyrek sonuçları

| Çeyrek | Gelir (milyon ₺) | Değişim |
|---|---:|---:|
| Q1 | 42,1 | +12% |
| Q2 | 47,8 | +15% |
| Q3 | 51,3 | +19% |
| Q4 | 58,0 | +24% |

> Rakamlar denetlenmemiş ön sonuçlardır.

Ayrıntılar için https://example.com/rapor adresine bakın.

<script>alert('bu metin olarak görünmeli')</script>
`;

const startScenario = new URLSearchParams(location.search).get('scenario') ?? 'queue';
const forcedLang = new URLSearchParams(location.search).get('lang');
let settings: Settings = {
  outputDir: OUT,
  extractImages: true,
  workers: 2,
  language: forcedLang && isLang(forcedLang) ? forcedLang : 'auto',
  ocr: { enabled: false },
  onboarded: startScenario !== 'firstrun',
  zipOutput: 'folder',
  checkUpdates: true,
};
let cancelDownload = false;
let cancelRun: (() => void) | null = null;

function outputOf(path: string): string {
  const name = path.split('\\').pop() ?? path;
  return `${OUT}\\${name.replace(/\.[^.]+$/, '')}.md`;
}

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

async function fakeConvert(files: string[], channel: Channel<ConvertEvent>): Promise<void> {
  const send = (e: ConvertEvent) => channel.onmessage(e);
  let cancelled = false;
  let release: () => void = () => {};
  const hang = new Promise<void>((r) => (release = r));
  cancelRun = () => {
    cancelled = true;
    release();
  };
  send({ event: 'started', data: { total: files.length } });
  let ok = 0;
  let failed = 0;
  let nCancelled = 0;
  await Promise.all(
    files.map(async (path, i) => {
      await wait(20 * i);
      send({ event: 'fileStarted', data: { path } });
      if (path.endsWith('.docx')) {
        await wait(60);
        failed++;
        send({ event: 'fileFailed', data: { path, kind: 'corrupt', message: 'word/document.xml: unexpected end of zip archive' } });
        return;
      }
      if (path.endsWith('.pptx')) {
        // Stays mid-conversion so screenshots show a progress bar and the Cancel button.
        for (const f of startScenario === 'waiting' ? [] : [0.2, 0.41, 0.62]) {
          await wait(40);
          send({ event: 'progress', data: { path, fraction: f } });
        }
        await hang;
        nCancelled++;
        send({ event: 'fileCancelled', data: { path } });
        return;
      }
      for (const f of [0.3, 0.7]) {
        await wait(30);
        if (cancelled) break;
        send({ event: 'progress', data: { path, fraction: f } });
      }
      ok++;
      if (path.endsWith('.zip')) {
        const base = (path.split('\\').pop() ?? path).replace(/\.zip$/i, '');
        const mode = settings.zipOutput;
        const output = mode === 'single' ? outputOf(path) : mode === 'zip' ? `${OUT}\\${base}-md.zip` : `${OUT}\\${base}`;
        send({ event: 'fileFinished', data: { path, output, warnings: [], zip: { mode, converted: 12, skipped: 2 } } });
        return;
      }
      send({ event: 'fileFinished', data: { path, output: outputOf(path), warnings: path.endsWith('.pdf') ? [{ kind: 'pageWithoutText', page: 4 }] : [] } });
    }),
  );
  cancelRun = null;
  send({ event: 'finished', data: { ok, failed, cancelled: nCancelled } });
}

async function fakeDownload(channel: Channel<DownloadEvent>): Promise<void> {
  cancelDownload = false;
  for (let percent = 0; percent <= 100; percent += 20) {
    if (cancelDownload) {
      channel.onmessage({ event: 'cancelled' });
      return;
    }
    channel.onmessage({ event: 'progress', data: { downloaded: Math.round(percent * 122_126.56), total: 12_212_656 } });
    await wait(80);
  }
  channel.onmessage({ event: cancelDownload ? 'cancelled' : 'finished' } as DownloadEvent);
}

const AUDIO_SIZES: Record<AudioModel, number> = { standard: 190_085_487, advanced: 574_041_195 };
let installed: AudioModel[] = startScenario.startsWith('audio') ? [] : ['standard'];
let activeModel: AudioModel | null = installed[0] ?? null;

function audioStatus(): AudioStatus {
  const models = (['standard', 'advanced'] as const).map((model) => ({ model, sizeBytes: AUDIO_SIZES[model], installed: installed.includes(model) }));
  return { models, active: activeModel };
}

async function fakeAudioDownload(model: AudioModel, channel: Channel<DownloadEvent>): Promise<void> {
  cancelDownload = false;
  const total = AUDIO_SIZES[model];
  for (let percent = 0; percent <= 100; percent += 2) {
    channel.onmessage({ event: 'progress', data: { downloaded: Math.ceil((total * percent) / 100), total } });
    if (startScenario === 'audio-failed' && percent === 10) {
      channel.onmessage({ event: 'failed', data: { kind: 'diskSpace', message: `not enough disk space: ${total} bytes needed, 1024 available`, neededBytes: total } });
      return;
    }
    await wait(40);
    // Stays there so screenshots show a running download.
    while (percent === 42 && (startScenario === 'audio-download' || startScenario === 'audio-dialog') && !cancelDownload) await wait(100);
    if (cancelDownload) {
      channel.onmessage({ event: 'cancelled' });
      return;
    }
  }
  installed = [...installed, model];
  activeModel = model;
  channel.onmessage({ event: 'finished' });
}

const OCR_STATUS: OcrStatus = {
  engine: 'ocrs',
  ready: false,
  needsDownload: true,
  ocrsDownloadBytes: 12_212_656,
  downloading: false,
};

export function installDevMock(): void {
  mockWindows('main');
  mockConvertFileSrc('windows');
  mockIPC(
    async (cmd, payload) => {
      const args = (payload ?? {}) as Record<string, unknown>;
      switch (cmd) {
        case 'get_settings':
          return settings;
        case 'set_settings':
          settings = { ...(args.settings as Settings) };
          return settings;
        case 'inspect_files': {
          const paths = args.paths as string[];
          return { entries: SAMPLES.filter((s) => paths.includes(s.path)), truncated: false, skipped: 0 };
        }
        case 'convert':
          return fakeConvert(args.files as string[], args.onEvent as Channel<ConvertEvent>);
        case 'cancel':
          cancelRun?.();
          return null;
        case 'read_output':
          return {
            text: SAMPLE_MARKDOWN,
            truncated: true,
            totalBytes: 5_033_165,
            shownBytes: 65_300,
            headings: [
              { level: 1, text: 'Yıllık rapor 2026', inPreview: true },
              { level: 2, text: 'Öne çıkanlar', inPreview: true },
              { level: 2, text: 'Çeyrek sonuçları', inPreview: true },
              { level: 2, text: 'Bölge ofisleri', inPreview: false },
              { level: 3, text: 'İstanbul', inPreview: false },
              { level: 3, text: 'Ankara', inPreview: false },
              { level: 2, text: 'Ekler', inPreview: false },
            ],
            headingsTruncated: true,
          };
        case 'ocr_status':
          return OCR_STATUS;
        case 'download_ocr_models':
          return fakeDownload(args.onEvent as Channel<DownloadEvent>);
        case 'audio_status':
          return audioStatus();
        case 'download_audio_model':
          return fakeAudioDownload(args.model as AudioModel, args.onEvent as Channel<DownloadEvent>);
        case 'set_audio_model':
          activeModel = args.model as AudioModel;
          return audioStatus();
        case 'audio_gpu':
          return { name: 'NVIDIA GeForce RTX 4050 Laptop GPU', enabled: true, experimental: false };
        case 'set_audio_gpu':
          return null;
        case 'delete_audio_model':
          installed = installed.filter((m) => m !== args.model);
          if (activeModel === args.model) activeModel = installed[0] ?? null;
          return audioStatus();
        case 'cancel_download':
          cancelDownload = true;
          return null;
        case 'plugin:app|version':
          return '0.1.0';
        case 'plugin:dialog|open':
          return (args.options as { directory?: boolean })?.directory ? 'C:\\Users\\alex\\Desktop\\Markdown' : SAMPLES.map((s) => s.path);
        default:
          return null;
      }
    },
    { shouldMockEvents: true },
  );
}

export function runScenario(actions: Actions): void {
  const scenario = startScenario;
  if (scenario === 'empty') return;
  if (scenario === 'drag') {
    actions.setDragging(true);
    return;
  }
  actions.addPaths(SAMPLES.map((s) => s.path));
  if (scenario === 'idle') return;
  setTimeout(() => {
    actions.convertPaths([SAMPLES[0].path, SAMPLES[1].path, SAMPLES[4].path]);
  }, 50);
  setTimeout(() => {
    if (scenario === 'preview') actions.openPreview(SAMPLES[0].path);
    if (scenario === 'settings') actions.openSettings();
    if (scenario === 'settings-audio') {
      actions.openSettings();
      document.querySelector('.speech')?.scrollIntoView({ block: 'center' });
    }
    if (scenario.startsWith('audio-')) actions.chooseAudioModel(SAMPLES[6].path);
    const dialog = document.querySelector<HTMLDialogElement>('dialog[open]');
    if (scenario === 'audio-download' || scenario === 'audio-dialog' || scenario === 'audio-failed') {
      setTimeout(() => dialog?.querySelector<HTMLButtonElement>('button[type=submit]')?.click(), 100);
    }
    if (scenario === 'audio-download') setTimeout(() => dialog?.close(), 200);
    if (scenario === 'details') actions.showDetails(SAMPLES[4].path);
    if (scenario === 'warnings') actions.showDetails(SAMPLES[0].path);
    if (scenario === 'menu') document.querySelectorAll<HTMLButtonElement>('.row:not(.row-head) .btn-icon')[0]?.click();
  }, 600);
}
