import type { DownloadedFile } from '@globalart/keel/client';

export const REVOKE_AFTER_MS = 1000;

export function saveFile(file: DownloadedFile, doc: Document): void {
  const url = URL.createObjectURL(file.blob);
  const anchor = doc.createElement('a');
  anchor.href = url;
  anchor.download = file.filename ?? '';
  anchor.rel = 'noopener';
  anchor.hidden = true;
  doc.body.append(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), REVOKE_AFTER_MS);
}
