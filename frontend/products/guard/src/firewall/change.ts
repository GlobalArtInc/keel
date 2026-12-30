import type { KeelClient, KeelI18n } from '@globalart/keel/client';
import { newIdempotencyKey } from '@globalart/keel/forms';
import type { PhxModalService, PhxToastService } from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import { GuardConsentComponent, type ConsentData } from './consent.component';
import { CHANGE_MS, KEYS, ask, lossesOf, type Answered, type Entry, type Party } from './firewall';

const CONSENT_WIDTH = 560;

export interface ChangeRequest {
  func: string;
  params: object;
  entry: Entry;
  isWanted: () => boolean;
}

export interface Changer {
  client: KeelClient;
  modals: PhxModalService;
  i18n: KeelI18n;
}

export async function change(changer: Changer, request: ChangeRequest): Promise<Answered | null> {
  let accept: Party[] = [];
  for (;;) {
    const params = { ...request.params, accept };
    const options = { idempotencyKey: newIdempotencyKey() };
    const answered = await ask(changer.client, request.func, params, options, CHANGE_MS);
    if (answered.envelope.ok) {
      return answered;
    }
    const losses = lossesOf(answered.envelope.error);
    if (losses.every((loss) => accept.includes(loss.who))) {
      return answered;
    }
    if (!request.isWanted()) {
      return null;
    }
    const ref = changer.modals.open<GuardConsentComponent, ConsentData, Party[]>(
      GuardConsentComponent,
      {
        title: changer.i18n.t(KEYS.loseTitle),
        width: CONSENT_WIDTH,
        data: { losses, entry: request.entry },
      },
    );
    const agreed = await firstValueFrom(ref.afterClosed, { defaultValue: undefined });
    if (agreed === undefined) {
      return null;
    }
    accept = [...new Set([...accept, ...agreed])];
  }
}

export function tellUnanswered(toasts: PhxToastService, i18n: KeelI18n, action: string): void {
  toasts.warning(i18n.t(KEYS.unanswered), {
    title: i18n.t(action),
    timeout: 0,
    closable: true,
  });
}
