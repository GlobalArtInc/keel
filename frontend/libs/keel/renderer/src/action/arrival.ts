import { PRIMARY_OUTLET, type Navigation, type Router } from '@angular/router';
import { SCREEN_PATH } from '../navigation';

function pathOf(navigation: Navigation): string[] {
  const url = navigation.finalUrl ?? navigation.extractedUrl;
  return url.root.children[PRIMARY_OUTLET]?.segments.map((segment) => segment.path) ?? [];
}

export function openedFromInside(router: Router): boolean {
  const navigation = router.getCurrentNavigation() ?? router.lastSuccessfulNavigation;
  const before = navigation?.previousNavigation ?? null;
  if (navigation === null || before === null || navigation.trigger !== 'imperative') {
    return false;
  }
  const from = pathOf(before);
  const inside = from.length === 0 || from[0] === SCREEN_PATH;
  return inside && from.join('/') !== pathOf(navigation).join('/');
}
