import type { MessageKey } from '../i18n';
import type { UpdateState } from '../updater';
import type { View } from './context';

export interface UpdateNotice {
  textKey: MessageKey;
  version: string;
  /** Label of the install button (the retry label after a failure). */
  buttonKey: MessageKey;
  /** The install button is disabled while the update is being installed. */
  busy: boolean;
}

/**
 * What the footer shows for `update`; `null` hides the notice. Installing restarts the app, so it is
 * not offered while `working` (a conversion or a model download runs).
 */
export function updateNotice(update: UpdateState | null, working = false): UpdateNotice | null {
  if (!update || (working && update.phase !== 'installing')) return null;
  switch (update.phase) {
    case 'available':
      return { textKey: 'update.available', version: update.version, buttonKey: 'update.install', busy: false };
    case 'installing':
      return { textKey: 'update.available', version: update.version, buttonKey: 'update.installing', busy: true };
    case 'failed':
      return { textKey: 'update.failed', version: update.version, buttonKey: 'update.install', busy: false };
  }
}

export function footerNotice(view: View): UpdateNotice | null {
  return updateNotice(view.update, view.queue.running || view.audio.download !== null);
}
