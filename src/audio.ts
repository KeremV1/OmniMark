import type { AppError, AudioModel, AudioStatus, DownloadEvent, DownloadFailure, ErrorKind } from './api';

/** The backend calls the store needs; injected so it runs without Tauri. */
export interface AudioApi {
  status(): Promise<AudioStatus>;
  download(model: AudioModel, onEvent: (e: DownloadEvent) => void): Promise<void>;
  cancelDownload(): Promise<void>;
  select(model: AudioModel): Promise<AudioStatus>;
  remove(model: AudioModel): Promise<AudioStatus>;
}

export interface AudioDownload {
  model: AudioModel;
  percent: number;
}

/** A failed download or command; `model` is the one it was about. */
export interface AudioError {
  kind: ErrorKind | DownloadFailure | 'unknown';
  message: string;
  model: AudioModel | null;
  /** With `diskSpace`: the free space the download asks for. */
  neededBytes?: number;
}

export interface AudioState {
  /** `null` until the backend answered. */
  status: AudioStatus | null;
  download: AudioDownload | null;
  error: AudioError | null;
  /** A conversion runs, so models cannot be deleted. */
  converting: boolean;
  /** Version of the update being installed. It ends in a restart, so no download may start. */
  updating: string | null;
}

export type AudioListener = (state: AudioState) => void;

export interface AudioStore {
  state(): AudioState;
  /** `showsErrors`: this subscriber displays `state.error` while it is subscribed. */
  subscribe(listener: AudioListener, options?: { showsErrors?: boolean }): () => void;
  refresh(): Promise<void>;
  /** Does nothing while another speech model is downloading or an update is being installed. */
  download(model: AudioModel): Promise<void>;
  stop(): Promise<void>;
  select(model: AudioModel): Promise<void>;
  remove(model: AudioModel): Promise<void>;
  clearError(): void;
  setConverting(converting: boolean): void;
  setUpdating(version: string | null): void;
}

export function initialAudioState(): AudioState {
  return { status: null, download: null, error: null, converting: false, updating: null };
}

export function percentOf(downloaded: number, total: number): number {
  return total > 0 ? Math.min(100, Math.floor((downloaded * 100) / total)) : 0;
}

function toAudioError(err: unknown, model: AudioModel | null): AudioError {
  if (typeof err === 'object' && err !== null && 'kind' in err && 'message' in err) {
    const { kind, message } = err as AppError;
    return { kind, message, model };
  }
  return { kind: 'unknown', message: err instanceof Error ? err.message : String(err), model };
}

function withActive(status: AudioStatus, model: AudioModel): AudioStatus {
  return { active: model, models: status.models.map((m) => (m.model === model ? { ...m, installed: true } : m)) };
}

/**
 * Speech models: what is installed and the running download. The download belongs to the store, so
 * dialogs may close while it goes on. `onUnseenError` gets errors no open dialog can show.
 */
export function createAudioStore(api: AudioApi, onUnseenError: (error: AudioError) => void = () => {}): AudioStore {
  let state = initialAudioState();
  const listeners = new Map<AudioListener, boolean>();
  let statusSeq = 0;
  let downloads = 0;

  function set(change: Partial<AudioState>): void {
    state = { ...state, ...change };
    for (const listener of [...listeners.keys()]) listener(state);
  }

  function setStatus(status: AudioStatus, change: Partial<AudioState> = {}): void {
    statusSeq++;
    set({ ...change, status });
  }

  const errorsAreShown = () => [...listeners.values()].some(Boolean);

  function fail(error: AudioError, change: Partial<AudioState> = {}): void {
    const seen = errorsAreShown();
    set(seen ? { ...change, error } : change);
    if (!seen) onUnseenError(error);
  }

  let lastCommand: Promise<void> = Promise.resolve();

  /** Runs a command that answers with the new status, after the ones before it. */
  function command(model: AudioModel, run: () => Promise<AudioStatus>): Promise<void> {
    lastCommand = lastCommand.then(async () => {
      set({ error: null });
      try {
        setStatus(await run());
      } catch (err) {
        fail(toAudioError(err, model));
        // The refusal may mean that the files changed behind the app's back.
        await refresh();
      }
    });
    return lastCommand;
  }

  async function refresh(): Promise<void> {
    const seq = ++statusSeq;
    try {
      const status = await api.status();
      if (seq === statusSeq) set({ status });
    } catch (err) {
      if (seq !== statusSeq) return;
      if (errorsAreShown()) fail(toAudioError(err, null));
      else console.warn('audio status unavailable', err);
    }
  }

  return {
    state: () => state,
    subscribe(listener, { showsErrors = false } = {}) {
      listeners.set(listener, showsErrors);
      return () => void listeners.delete(listener);
    },
    refresh,
    async download(model) {
      if (state.download || state.updating !== null) return;
      const id = ++downloads;
      set({ download: { model, percent: 0 }, error: null });
      try {
        await api.download(model, (e) => {
          if (id !== downloads) return;
          switch (e.event) {
            case 'progress': {
              const percent = percentOf(e.data.downloaded, e.data.total);
              if (state.download && state.download.percent !== percent) set({ download: { model, percent } });
              break;
            }
            case 'finished':
              if (state.status) setStatus(withActive(state.status, model), { download: null });
              else set({ download: null });
              break;
            case 'failed':
              fail({ ...e.data, model }, { download: null });
              break;
            case 'cancelled':
              set({ download: null });
              break;
          }
        });
      } catch (err) {
        fail(toAudioError(err, model), { download: null });
        return;
      }
      await refresh();
      // The last event may still be on its way when the command answers.
      if (id === downloads && state.download) set({ download: null });
    },
    async stop() {
      if (!state.download) return;
      const { model } = state.download;
      try {
        await api.cancelDownload();
      } catch (err) {
        fail(toAudioError(err, model));
      }
    },
    select: (model) => command(model, () => api.select(model)),
    remove: (model) => command(model, () => api.remove(model)),
    clearError() {
      if (state.error) set({ error: null });
    },
    setConverting(converting) {
      if (state.converting !== converting) set({ converting });
    },
    setUpdating(updating) {
      if (state.updating !== updating) set({ updating });
    },
  };
}
