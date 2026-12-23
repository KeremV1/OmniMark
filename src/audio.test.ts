import { describe, expect, it, vi } from 'vitest';
import type { AudioModel, AudioStatus, DownloadEvent } from './api';
import { type AudioApi, type AudioState, createAudioStore } from './audio';

const statusOf = (installed: AudioModel[], active: AudioModel | null = installed[0] ?? null): AudioStatus => ({
  models: [
    { model: 'standard', sizeBytes: 190_085_487, installed: installed.includes('standard') },
    { model: 'advanced', sizeBytes: 574_041_195, installed: installed.includes('advanced') },
  ],
  active,
});

/** A backend whose download runs until the test ends it. */
function backend(initial: AudioStatus = statusOf([])) {
  let current = initial;
  let emit: (e: DownloadEvent) => void = () => {};
  let settle: { resolve(): void; reject(e: unknown): void } | null = null;
  const api = {
    status: vi.fn(async () => current),
    download: vi.fn((_model: AudioModel, onEvent: (e: DownloadEvent) => void) => {
      emit = onEvent;
      return new Promise<void>((resolve, reject) => (settle = { resolve, reject }));
    }),
    cancelDownload: vi.fn(async () => {}),
    select: vi.fn(async (model: AudioModel): Promise<AudioStatus> => (current = { ...current, active: model })),
    remove: vi.fn(async (_model: AudioModel) => (current = statusOf([]))),
  } satisfies AudioApi;
  return {
    api,
    set: (next: AudioStatus) => (current = next),
    emit: (e: DownloadEvent) => emit(e),
    end: () => settle!.resolve(),
    refuse: (e: unknown) => settle!.reject(e),
  };
}

describe('audio store', () => {
  it('loads the status and tells subscribers', async () => {
    const b = backend(statusOf(['standard']));
    const store = createAudioStore(b.api);
    const seen: AudioState[] = [];
    const stop = store.subscribe((s) => seen.push(s));
    await store.refresh();
    expect(store.state().status?.active).toBe('standard');
    expect(seen[seen.length - 1]).toBe(store.state());
    stop();
    const count = seen.length;
    await store.refresh();
    expect(seen).toHaveLength(count);
  });

  it('keeps the newest status when answers arrive out of order', async () => {
    const b = backend();
    let answerFirst: (s: AudioStatus) => void = () => {};
    b.api.status.mockImplementationOnce(() => new Promise((r) => (answerFirst = r)));
    const store = createAudioStore(b.api);
    const first = store.refresh();
    b.set(statusOf(['advanced']));
    await store.refresh();
    answerFirst(statusOf([]));
    await first;
    expect(store.state().status?.active).toBe('advanced');
  });

  it('downloads, reports percent and ends with the new model active', async () => {
    const b = backend();
    const store = createAudioStore(b.api);
    await store.refresh();
    const run = store.download('advanced');
    expect(store.state().download).toEqual({ model: 'advanced', percent: 0 });
    b.emit({ event: 'progress', data: { downloaded: 287_020_597, total: 574_041_195 } });
    expect(store.state().download).toEqual({ model: 'advanced', percent: 49 });
    b.set(statusOf(['advanced']));
    b.emit({ event: 'finished' });
    expect(store.state()).toMatchObject({ download: null, error: null, status: { active: 'advanced' } });
    b.end();
    await run;
    expect(store.state().status).toEqual(statusOf(['advanced']));
  });

  it('finishes even if the command answers before its last event', async () => {
    const b = backend();
    const store = createAudioStore(b.api);
    await store.refresh();
    const run = store.download('standard');
    b.set(statusOf(['standard']));
    b.end();
    await run;
    expect(store.state()).toMatchObject({ download: null, status: { active: 'standard' } });
    b.emit({ event: 'progress', data: { downloaded: 1, total: 2 } });
    expect(store.state().download).toBeNull();
  });

  it('keeps downloading when every subscriber is gone', async () => {
    const b = backend();
    const store = createAudioStore(b.api);
    await store.refresh();
    const closeDialog = store.subscribe(() => {}, { showsErrors: true });
    void store.download('standard');
    closeDialog();
    b.emit({ event: 'progress', data: { downloaded: 1, total: 4 } });
    expect(store.state().download).toEqual({ model: 'standard', percent: 25 });
    expect(b.api.cancelDownload).not.toHaveBeenCalled();
  });

  it.each(['network', 'diskSpace', 'other'] as const)('keeps a %s failure for the open dialog and can start again', async (kind) => {
    const b = backend();
    const unseen = vi.fn();
    const store = createAudioStore(b.api, unseen);
    store.subscribe(() => {}, { showsErrors: true });
    const run = store.download('advanced');
    b.emit({ event: 'failed', data: { kind, message: 'raw' } });
    b.end();
    await run;
    expect(store.state()).toMatchObject({ download: null, error: { kind, message: 'raw', model: 'advanced' } });
    expect(unseen).not.toHaveBeenCalled();
    void store.download('advanced');
    expect(store.state()).toMatchObject({ download: { percent: 0 }, error: null });
    expect(b.api.download).toHaveBeenCalledTimes(2);
  });

  it('hands an error over when no dialog can show it', async () => {
    const b = backend();
    const unseen = vi.fn();
    const store = createAudioStore(b.api, unseen);
    store.subscribe(() => {});
    void store.download('advanced');
    b.emit({ event: 'failed', data: { kind: 'network', message: 'timed out' } });
    expect(unseen).toHaveBeenCalledWith({ kind: 'network', message: 'timed out', model: 'advanced' });
    expect(store.state().error).toBeNull();
  });

  it('stops on request without an error', async () => {
    const b = backend();
    const store = createAudioStore(b.api);
    store.subscribe(() => {}, { showsErrors: true });
    const run = store.download('advanced');
    await store.stop();
    expect(b.api.cancelDownload).toHaveBeenCalledTimes(1);
    b.emit({ event: 'cancelled' });
    b.end();
    await run;
    expect(store.state()).toMatchObject({ download: null, error: null, status: { active: null } });
  });

  it('never cancels a download it did not start', async () => {
    const b = backend();
    await createAudioStore(b.api).stop();
    expect(b.api.cancelDownload).not.toHaveBeenCalled();
  });

  it('refuses a second download while one runs', async () => {
    const b = backend();
    const store = createAudioStore(b.api);
    void store.download('advanced');
    await store.download('standard');
    expect(b.api.download).toHaveBeenCalledTimes(1);
    expect(store.state().download?.model).toBe('advanced');
  });

  it('reports the backend refusing because another download runs', async () => {
    const b = backend();
    const store = createAudioStore(b.api);
    store.subscribe(() => {}, { showsErrors: true });
    const run = store.download('advanced');
    b.refuse({ kind: 'downloadBusy', message: 'a download is already running' });
    await run;
    expect(store.state()).toMatchObject({ download: null, error: { kind: 'downloadBusy' } });
  });

  it('selects and removes models, and keeps the status when that fails', async () => {
    const b = backend(statusOf(['standard', 'advanced'], 'advanced'));
    const store = createAudioStore(b.api);
    store.subscribe(() => {}, { showsErrors: true });
    await store.refresh();
    await store.select('standard');
    expect(store.state().status?.active).toBe('standard');
    b.api.remove.mockRejectedValueOnce({ kind: 'busy', message: 'converting' });
    await store.remove('standard');
    expect(store.state()).toMatchObject({ status: { active: 'standard' }, error: { kind: 'busy', model: 'standard' } });
    await store.remove('standard');
    expect(store.state()).toMatchObject({ status: { active: null }, error: null });
  });

  it('looks again at what is installed when a command fails', async () => {
    const b = backend(statusOf(['standard', 'advanced'], 'advanced'));
    const store = createAudioStore(b.api);
    store.subscribe(() => {}, { showsErrors: true });
    await store.refresh();
    b.set(statusOf(['advanced']));
    b.api.select.mockRejectedValueOnce({ kind: 'modelRequired', message: 'gone' });
    await store.select('standard');
    expect(store.state()).toMatchObject({ status: statusOf(['advanced']), error: { kind: 'modelRequired' } });
  });

  it('runs commands one after another, so the last choice wins', async () => {
    const b = backend(statusOf(['standard', 'advanced'], 'advanced'));
    const store = createAudioStore(b.api);
    await store.refresh();
    let answerFirst: () => void = () => {};
    b.api.select.mockImplementationOnce(async (model) => {
      await new Promise<void>((r) => (answerFirst = r));
      return statusOf(['standard', 'advanced'], model);
    });
    const first = store.select('standard');
    const second = store.select('advanced');
    await Promise.resolve();
    answerFirst();
    await Promise.all([first, second]);
    expect(b.api.select.mock.calls.map(([model]) => model)).toEqual(['standard', 'advanced']);
    expect(store.state().status?.active).toBe('advanced');
  });

  it('starts no download while an update is being installed', async () => {
    const b = backend();
    const store = createAudioStore(b.api);
    store.setUpdating('0.3.0');
    await store.download('standard');
    expect(b.api.download).not.toHaveBeenCalled();
    expect(store.state().download).toBeNull();
    store.setUpdating(null);
    void store.download('standard');
    expect(b.api.download).toHaveBeenCalledOnce();
  });

  it('shows a failed status check only where errors are shown', async () => {
    const b = backend();
    const unseen = vi.fn();
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const store = createAudioStore(b.api, unseen);
    b.api.status.mockRejectedValue(new Error('no such command'));
    await store.refresh();
    expect(store.state().error).toBeNull();
    expect(unseen).not.toHaveBeenCalled();
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
    store.subscribe(() => {}, { showsErrors: true });
    await store.refresh();
    expect(store.state()).toMatchObject({ status: null, error: { kind: 'unknown', message: 'no such command', model: null } });
  });
});
