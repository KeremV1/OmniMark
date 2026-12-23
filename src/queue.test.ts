import { describe, expect, it } from 'vitest';
import {
  hasDetails,
  addEntries,
  applyEvent,
  beginBatch,
  convertiblePaths,
  counts,
  emptyQueue,
  endBatch,
  failBatch,
  isReconvert,
  removablePaths,
  removePaths,
  selectionState,
  needsModel,
  setAllSelected,
  setAudioReady,
  setFilter,
  previewable,
  setSelected,
  startablePaths,
  visibleItems,
  type QueueState,
} from './queue';
import type { FileEntry, Warning } from './api';

const entry = (path: string, supported = true): FileEntry => ({ path, name: path.split('/').pop()!, kind: supported ? 'pdf' : 'image', size: 10, supported });

describe('queue', () => {
  it('adds entries once, unsupported ones unselected', () => {
    let s = addEntries(emptyQueue(), [entry('/a.pdf'), entry('/b.jpg', false)]);
    s = addEntries(s, [entry('/a.pdf')]);
    expect(s.items.map((i) => [i.path, i.status, i.selected])).toEqual([
      ['/a.pdf', 'pending', true],
      ['/b.jpg', 'unsupported', false],
    ]);
    expect(convertiblePaths(s)).toEqual(['/a.pdf']);
  });

  it('follows conversion events', () => {
    let s = addEntries(emptyQueue(), [entry('/a.pdf'), entry('/c.pdf')]);
    s = beginBatch(s, ['/a.pdf', '/c.pdf']);
    expect(s.running).toBe(true);
    s = applyEvent(s, { event: 'fileStarted', data: { path: '/a.pdf' } });
    s = applyEvent(s, { event: 'progress', data: { path: '/a.pdf', fraction: 0.5 } });
    expect(s.items[0]).toMatchObject({ status: 'converting', progress: 0.5 });
    s = applyEvent(s, { event: 'fileFinished', data: { path: '/a.pdf', output: '/out/a.md', warnings: [{ kind: 'noSpeech' }] } });
    s = applyEvent(s, { event: 'fileFailed', data: { path: '/c.pdf', kind: 'corrupt', message: 'bad' } });
    s = applyEvent(s, { event: 'finished', data: { ok: 1, failed: 1, cancelled: 0 } });
    expect(s.running).toBe(false);
    expect(s.items[0]).toMatchObject({ status: 'done', output: '/out/a.md', warnings: [{ kind: 'noSpeech' }], progress: 1 });
    expect(s.items[1]).toMatchObject({ status: 'failed', error: { kind: 'corrupt', message: 'bad' } });
    expect(counts(s)).toEqual({ all: 2, done: 1, failed: 1, pending: 0 });
    expect(visibleItems(setFilter(s, 'failed')).map((i) => i.path)).toEqual(['/c.pdf']);
  });

  it('cannot remove items while they convert', () => {
    let s = beginBatch(addEntries(emptyQueue(), [entry('/a.pdf')]), ['/a.pdf']);
    s = applyEvent(s, { event: 'fileStarted', data: { path: '/a.pdf' } });
    expect(removePaths(s, ['/a.pdf']).items).toHaveLength(1);
  });

  it('ignores late progress and fileStarted events for finished items', () => {
    let s = beginBatch(addEntries(emptyQueue(), [entry('/a.pdf'), entry('/b.pdf'), entry('/c.pdf')]), ['/a.pdf', '/b.pdf', '/c.pdf']);
    s = applyEvent(s, { event: 'fileFinished', data: { path: '/a.pdf', output: '/out/a.md', warnings: [] } });
    s = applyEvent(s, { event: 'fileFailed', data: { path: '/b.pdf', kind: 'corrupt', message: 'bad' } });
    s = applyEvent(s, { event: 'fileCancelled', data: { path: '/c.pdf' } });
    for (const path of ['/a.pdf', '/b.pdf', '/c.pdf']) {
      s = applyEvent(s, { event: 'progress', data: { path, fraction: 0.4 } });
      s = applyEvent(s, { event: 'fileStarted', data: { path } });
    }
    expect(s.items.map((i) => [i.status, i.progress])).toEqual([
      ['done', 1],
      ['failed', 0],
      ['cancelled', 0],
    ]);
  });

  it('a retried item converts again after beginBatch', () => {
    let s = beginBatch(addEntries(emptyQueue(), [entry('/a.pdf')]), ['/a.pdf']);
    s = applyEvent(s, { event: 'fileFailed', data: { path: '/a.pdf', kind: 'io', message: 'x' } });
    s = beginBatch(s, ['/a.pdf']);
    s = applyEvent(s, { event: 'progress', data: { path: '/a.pdf', fraction: 0.3 } });
    expect(s.items[0]).toMatchObject({ status: 'converting', progress: 0.3, error: undefined });
  });

  it('endBatch stops the run without touching waiting items', () => {
    let s = beginBatch(addEntries(emptyQueue(), [entry('/a.pdf')]), ['/a.pdf']);
    s = endBatch(s);
    expect(s.running).toBe(false);
    expect(s.items[0].status).toBe('pending');
  });

  it('endBatch leaves no item converting, but a late result still counts', () => {
    let s = beginBatch(addEntries(emptyQueue(), [entry('/a.pdf')]), ['/a.pdf']);
    s = endBatch(applyEvent(s, { event: 'fileStarted', data: { path: '/a.pdf' } }));
    expect(s.items[0]).toMatchObject({ status: 'failed', error: { kind: 'interrupted' } });
    s = applyEvent(s, { event: 'fileFinished', data: { path: '/a.pdf', output: '/a.md', warnings: [] } });
    expect(s.items[0]).toMatchObject({ status: 'done', error: undefined });
  });

  it('failBatch stops the run and fails items that were mid-conversion', () => {
    let s = beginBatch(addEntries(emptyQueue(), [entry('/a.pdf'), entry('/b.pdf')]), ['/a.pdf', '/b.pdf']);
    s = applyEvent(s, { event: 'fileStarted', data: { path: '/a.pdf' } });
    s = failBatch(s, { kind: 'busy', message: 'a conversion is already running' });
    expect(s.running).toBe(false);
    expect(s.items[0]).toMatchObject({ status: 'failed', error: { kind: 'busy' } });
    expect(s.items[1].status).toBe('pending');
    expect(convertiblePaths(s)).toEqual(['/a.pdf', '/b.pdf']);
  });

  it('converts finished files again only when nothing else is selected', () => {
    let s = beginBatch(addEntries(emptyQueue(), [entry('/a.pdf'), entry('/b.pdf'), entry('/c.pdf')]), ['/a.pdf', '/b.pdf']);
    s = applyEvent(s, { event: 'fileFinished', data: { path: '/a.pdf', output: '/a.md', warnings: [] } });
    s = applyEvent(s, { event: 'fileFailed', data: { path: '/b.pdf', kind: 'io', message: 'x' } });
    s = endBatch(s);
    expect(convertiblePaths(s)).toEqual(['/b.pdf', '/c.pdf']);
    expect(isReconvert(s)).toBe(false);
    s = setSelected(setSelected(s, '/b.pdf', false), '/c.pdf', false);
    expect(convertiblePaths(s)).toEqual(['/a.pdf']);
    expect(isReconvert(s)).toBe(true);
    expect(isReconvert(setAllSelected(s, false))).toBe(false);
  });

  it('reports selection state and removable paths', () => {
    let s = addEntries(emptyQueue(), [entry('/a.pdf'), entry('/b.pdf'), entry('/c.jpg', false)]);
    expect(selectionState(s)).toBe('all');
    s = setSelected(s, '/b.pdf', false);
    expect(selectionState(s)).toBe('some');
    s = setAllSelected(s, false);
    expect(selectionState(s)).toBe('none');
    expect(selectionState(emptyQueue())).toBe('none');
    s = setSelected(beginBatch(setAllSelected(s, true), ['/a.pdf']), '/a.pdf', true);
    s = applyEvent(s, { event: 'fileStarted', data: { path: '/a.pdf' } });
    expect(removablePaths(s)).toEqual(['/b.pdf']);
  });
});

describe('zip rows', () => {
  const zipEntry: FileEntry = { path: '/p.zip', name: 'p.zip', kind: 'zip', size: 10, supported: true };

  it('keeps the zip result and previews only the combined file', () => {
    for (const [mode, preview] of [['single', true], ['folder', false], ['zip', false]] as const) {
      let s = beginBatch(addEntries(emptyQueue(), [zipEntry]), ['/p.zip']);
      s = applyEvent(s, {
        event: 'fileFinished',
        data: { path: '/p.zip', output: '/out/p', warnings: [], zip: { mode, converted: 3, skipped: 1 } },
      });
      expect(s.items[0]).toMatchObject({ status: 'done', zip: { mode, converted: 3, skipped: 1 } });
      expect(previewable(s.items[0]!)).toBe(preview);
      // Converting again forgets the old result.
      expect(beginBatch(s, ['/p.zip']).items[0]!.zip).toBeUndefined();
    }
  });

  it('previews ordinary files and never unfinished ones', () => {
    let s = beginBatch(addEntries(emptyQueue(), [entry('/a.pdf')]), ['/a.pdf']);
    expect(previewable(s.items[0]!)).toBe(false);
    s = applyEvent(s, { event: 'fileFinished', data: { path: '/a.pdf', output: '/out/a.md', warnings: [], zip: null } });
    expect(previewable(s.items[0]!)).toBe(true);
    expect(s.items[0]!.zip).toBeUndefined();
  });
});

describe('audio rows', () => {
  const audio: FileEntry = { path: '/talk.mp3', name: 'talk.mp3', kind: 'audio', size: 10, supported: true };
  const mixed = () => addEntries(emptyQueue(), [audio, entry('/a.pdf')]);

  it('wait for a model while other files convert', () => {
    const s = mixed();
    expect(needsModel(s, s.items[0]!)).toBe(true);
    expect(needsModel(s, s.items[1]!)).toBe(false);
    expect(convertiblePaths(s)).toEqual(['/a.pdf']);
    expect(startablePaths(s, ['/talk.mp3', '/a.pdf'])).toEqual(['/a.pdf']);
    expect(counts(s)).toEqual({ all: 2, done: 0, failed: 0, pending: 2 });
  });

  it('become ordinary pending rows when a model arrives, without starting', () => {
    const s = setAudioReady(mixed(), true);
    expect(needsModel(s, s.items[0]!)).toBe(false);
    expect(s.items[0]).toMatchObject({ status: 'pending', selected: true });
    expect(s.running).toBe(false);
    expect(convertiblePaths(s)).toEqual(['/talk.mp3', '/a.pdf']);
  });

  it('go back to waiting when the backend finds no model', () => {
    let s = beginBatch(setAudioReady(mixed(), true), ['/talk.mp3', '/a.pdf']);
    s = applyEvent(s, { event: 'fileStarted', data: { path: '/talk.mp3' } });
    s = applyEvent(s, { event: 'fileFailed', data: { path: '/talk.mp3', kind: 'modelRequired', message: 'x' } });
    expect(s.items[0]).toMatchObject({ status: 'pending', progress: 0, selected: true, error: undefined });
    expect(needsModel(s, s.items[0]!)).toBe(true);
    expect(counts(s).failed).toBe(0);
    s = applyEvent(s, { event: 'finished', data: { ok: 1, failed: 1, cancelled: 0 } });
    expect(convertiblePaths(s)).toEqual(['/a.pdf']);
  });

  it('keep other failures, which cannot be retried without a model', () => {
    let s = beginBatch(setAudioReady(mixed(), true), ['/talk.mp3']);
    s = applyEvent(s, { event: 'fileFailed', data: { path: '/talk.mp3', kind: 'modelUnusable', message: 'x' } });
    expect(s.items[0]!.status).toBe('failed');
    expect(startablePaths(s, ['/talk.mp3'])).toEqual(['/talk.mp3']);
    s = setAudioReady(s, false);
    expect(needsModel(s, s.items[0]!)).toBe(false);
    expect(startablePaths(s, ['/talk.mp3'])).toEqual([]);
  });

  it('ask for a model again when a cancelled one lost it', () => {
    let s = beginBatch(setAudioReady(mixed(), true), ['/talk.mp3']);
    s = setAudioReady(applyEvent(s, { event: 'fileCancelled', data: { path: '/talk.mp3' } }), false);
    expect(needsModel(s, s.items[0]!)).toBe(true);
  });

  it('that are unsupported keep the reason for the details', () => {
    const error = { kind: 'unsupportedAudio' as const, message: 'this audio format is not supported' };
    const s = addEntries(emptyQueue(), [
      { ...audio, supported: false, error },
      { ...audio, path: '/x.xyz', supported: false, error: null },
    ]);
    expect(s.items.map((i) => [i.status, i.error, hasDetails(i)])).toEqual([
      ['unsupported', error, true],
      ['unsupported', undefined, false],
    ]);
  });

  it('has details for every finished item with warnings', () => {
    const run = beginBatch(addEntries(emptyQueue(), [audio, { ...audio, path: '/a.pdf', kind: 'pdf' }]), ['/talk.mp3', '/a.pdf']);
    const finish = (path: string, warnings: Warning[]) => (s: QueueState) =>
      applyEvent(s, { event: 'fileFinished', data: { path, output: '/o.md', warnings, zip: null } });
    const clean = finish('/a.pdf', [])(finish('/talk.mp3', [])(run));
    expect(clean.items.map(hasDetails)).toEqual([false, false]);
    const warned = finish('/a.pdf', [{ kind: 'pageWithoutText', page: 4 }])(finish('/talk.mp3', [{ kind: 'noSpeech' }])(run));
    expect(warned.items.map(hasDetails)).toEqual([true, true]);
  });

  it('that are unsupported never ask for a model', () => {
    const s = addEntries(emptyQueue(), [{ ...audio, supported: false }]);
    expect(needsModel(s, s.items[0]!)).toBe(false);
  });
});
