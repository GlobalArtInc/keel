import { BreakpointObserver } from '@angular/cdk/layout';
import { computed, inject, type Signal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { KeelBoot, KeelI18n } from '@globalart/keel/client';
import { map } from 'rxjs';
import { KEEL_SCREEN_DEPTH } from './depth';
import { pathKeyOf } from './title';

export const PATH_HIDDEN_QUERY = '(max-width: 767px)';
const PATH_SEPARATOR = '›';

export function keelPagePath(
  func: () => string,
  title: () => string | null = () => null,
): Signal<string | null> {
  const boot = inject(KeelBoot);
  const i18n = inject(KeelI18n);
  const depth = inject(KEEL_SCREEN_DEPTH, { optional: true }) ?? 0;
  const phone = toSignal(
    inject(BreakpointObserver)
      .observe(PATH_HIDDEN_QUERY)
      .pipe(map((state) => state.matches)),
    { initialValue: false },
  );
  return computed(() => {
    const key = phone() || depth > 0 ? null : pathKeyOf(boot.menu(), func());
    if (key === null) {
      return null;
    }
    const label = i18n.t(key);
    return label === title() ? null : `${label} ${PATH_SEPARATOR}`;
  });
}
