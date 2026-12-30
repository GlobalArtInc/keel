import { expect } from '@globalart/keel/testing/playwright';
import type { Locator, Page } from '@playwright/test';

export type SystemView = 'list' | 'tree' | 'stream' | 'object';

export interface SystemScreen {
  area: 'monitor' | 'system';
  branch?: string;
  title: string;
  func: string;
  view: SystemView;
}

export const SYSTEM_SCREENS: readonly SystemScreen[] = [
  {
    area: 'system',
    branch: 'access/users',
    title: 'Accounts',
    func: 'keel.account.list',
    view: 'tree',
  },
  {
    area: 'system',
    branch: 'access/users',
    title: 'Users',
    func: 'keel.principal.list',
    view: 'list',
  },
  {
    area: 'system',
    branch: 'access/users',
    title: 'API tokens',
    func: 'auth.token.list',
    view: 'list',
  },
  {
    area: 'system',
    branch: 'access/users',
    title: 'Assistant access',
    func: 'auth.assistant.list',
    view: 'list',
  },
  {
    area: 'system',
    branch: 'access/users',
    title: 'Sessions',
    func: 'auth.session.list',
    view: 'list',
  },
  {
    area: 'system',
    branch: 'access/users',
    title: 'IP rules',
    func: 'auth.ip_rule.list',
    view: 'list',
  },
  {
    area: 'system',
    branch: 'access/users',
    title: 'Permission grants',
    func: 'auth.grant.list',
    view: 'list',
  },
  {
    area: 'monitor',
    title: 'Problems',
    func: 'notify.problem.list',
    view: 'list',
  },
  {
    area: 'monitor',
    title: 'Tasks',
    func: 'task.list',
    view: 'list',
  },
  {
    area: 'monitor',
    title: 'Scheduled jobs',
    func: 'cron.job.list',
    view: 'list',
  },
  {
    area: 'monitor',
    title: 'Audit log',
    func: 'audit.list',
    view: 'list',
  },
  {
    area: 'monitor',
    title: 'Log',
    func: 'keel.logs.stream',
    view: 'stream',
  },
  { area: 'monitor', title: 'Health', func: 'keel.doctor.run', view: 'list' },
  {
    area: 'system',
    branch: 'system/settings',
    title: 'Settings',
    func: 'settings.list',
    view: 'list',
  },
  {
    area: 'system',
    branch: 'system/settings',
    title: 'White-label by host name',
    func: 'settings.brand.list',
    view: 'list',
  },
  {
    area: 'system',
    branch: 'system/settings',
    title: 'Delivery channels',
    func: 'notify.channel.list',
    view: 'list',
  },
  {
    area: 'system',
    branch: 'system/settings',
    title: 'Webhooks',
    func: 'webhook.subscription.list',
    view: 'list',
  },
  {
    area: 'system',
    branch: 'system/settings',
    title: 'Peers',
    func: 'peer.list',
    view: 'list',
  },
  {
    area: 'system',
    title: 'Panel backups',
    func: 'backup.list',
    view: 'list',
  },
  {
    area: 'system',
    branch: 'system/install',
    title: 'Products',
    func: 'keel.product.list',
    view: 'list',
  },
  {
    area: 'system',
    branch: 'system/install',
    title: 'Updates',
    func: 'update.check',
    view: 'object',
  },
];

export function systemScreen(func: string): SystemScreen {
  const screen = SYSTEM_SCREENS.find((item) => item.func === func);
  if (screen === undefined) {
    throw new Error(`${func} is not a platform screen of the menu`);
  }
  return screen;
}

export function screenView(page: Page, screen: SystemScreen): Locator {
  return page.locator(`keel-${screen.view}[data-${screen.view}="${screen.func}"]`);
}

export function areaLink(page: Page, id: string): Locator {
  return page.locator(`keel-areas a[data-area="${id}"]`);
}

export function menuItem(page: Page, func: string): Locator {
  return page.locator(`phx-sidebar-item[data-func="${func}"] a`);
}

export function branchHeader(page: Page, branch: string): Locator {
  return page.locator(`phx-sidebar-item[data-branch="${branch}"] > .row > button.item`);
}

export async function openArea(area: Locator): Promise<void> {
  await area.click();
  const id = await area.getAttribute('data-area');
  await expect(area.page().locator('phx-sidebar')).toHaveAttribute('data-menu', id ?? '');
}

export async function openMenuItem(page: Page, func: string, branch?: string): Promise<void> {
  const item = menuItem(page, func);
  await expect(item).toBeAttached();
  if (branch !== undefined) {
    const header = branchHeader(page, branch);
    if ((await header.count()) > 0 && (await header.getAttribute('aria-expanded')) === 'false') {
      await header.click();
    }
  }
  await item.click();
}

export async function openSystemScreen(page: Page, screen: SystemScreen): Promise<void> {
  await openArea(areaLink(page, screen.area).or(areaLink(page, 'account')));
  await openMenuItem(page, screen.func, screen.branch);
  await expect(page).toHaveURL(new RegExp(`/f/${screen.func.replaceAll('.', '\\.')}$`));
}
