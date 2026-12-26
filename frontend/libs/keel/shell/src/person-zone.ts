import { Injectable, inject } from '@angular/core';
import { KeelBoot, KeelClient, KeelDates } from '@globalart/keel/client';
import type { BootPrincipal } from '@globalart/keel/meta';
import { firstValueFrom } from 'rxjs';

const PREF_SET = 'settings.pref.set';
const PREF_TZ = 'tz';

function mayKeepZone(principal: BootPrincipal): boolean {
  return !principal.tz && principal.level !== 'owner' && principal.actor?.via !== 'su';
}

@Injectable({ providedIn: 'root' })
export class KeelPersonZone {
  private readonly boot = inject(KeelBoot);
  private readonly client = inject(KeelClient);
  private readonly dates = inject(KeelDates);
  private readonly asked = new Set<string>();

  async keep(principal: BootPrincipal | null): Promise<void> {
    const zone = this.dates.browserZone;
    if (
      zone === null ||
      principal === null ||
      !mayKeepZone(principal) ||
      this.asked.has(principal.id)
    ) {
      return;
    }
    this.asked.add(principal.id);
    try {
      const answer = await firstValueFrom(
        this.client.call(PREF_SET, { key: PREF_TZ, value: zone }),
      );
      if (answer.ok) {
        this.boot.keepZone(principal.id, zone);
      }
    } catch {
      return;
    }
  }
}
