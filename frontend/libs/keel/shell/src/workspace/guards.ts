import { inject } from '@angular/core';
import type { CanActivateFn, CanDeactivateFn } from '@angular/router';
import type { KeelScreenComponent } from '@globalart/keel/renderer';
import { KeelWorkspace } from './workspace';

export const keelEnterScreen: CanActivateFn = (_route, state) =>
  inject(KeelWorkspace).allowsEntering(state.url);

export const keelLeaveScreen: CanDeactivateFn<KeelScreenComponent> = (
  screen,
  _route,
  _state,
  next,
) => inject(KeelWorkspace).allowsLeaving(screen, next.url);
