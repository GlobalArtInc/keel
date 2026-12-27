import type { KeelI18n } from '@globalart/keel/client';
import type { PhxConfirmService } from '@globalart/phoenix-ui';

export interface LeaveWords {
  discardTitle: string;
  discardText: string;
  discard: string;
  leaveTitle: string;
  leaveText: string;
  leave: string;
}

export function confirmLeaving(
  confirms: PhxConfirmService,
  i18n: KeelI18n,
  words: LeaveWords,
  sent: boolean,
): Promise<boolean> {
  return confirms.confirm({
    title: i18n.t(sent ? words.leaveTitle : words.discardTitle),
    text: i18n.t(sent ? words.leaveText : words.discardText),
    confirmLabel: i18n.t(sent ? words.leave : words.discard),
    destructive: !sent,
  });
}
