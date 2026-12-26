import type { Router } from '@angular/router';
import type { KeelNavigation, KeelWorkspaceHost } from '@globalart/keel/renderer';
import type { Opening } from '../object/object';

export function replaceScreen(
  target: Opening,
  navigation: KeelNavigation,
  router: Router,
  workspace: KeelWorkspaceHost | null,
): void {
  const url = navigation.url(target);
  void router.navigateByUrl(workspace?.address?.(url) ?? url, { replaceUrl: true });
}
