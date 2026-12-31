import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { TestBed } from '@angular/core/testing';
import { VM_BRAND, VM_ICON, VM_ID, VM_VIEWS, provideKeelVm } from '@globalart/keel-vm';
import { isIconName } from '@globalart/keel/forms';
import { lookup } from '@globalart/keel/meta';
import { injectKeelViews } from '@globalart/keel/renderer';
import { readDump } from '@globalart/keel/testing';

const VIEWS = resolve(__dirname, '../views.json');
const DUMP = resolve(__dirname, '../../../../contracts/dump');
const LOGO = `/brand/${VM_ID}/logo.svg`;

describe('@globalart/keel-vm', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('carries the vm id and replaces the screen of a new machine', () => {
    const listed = JSON.parse(readFileSync(VIEWS, 'utf8')) as string[];
    expect(VM_VIEWS.map((view) => view.func)).toEqual(listed);
    TestBed.configureTestingModule({ providers: [provideKeelVm()] });
    const views = TestBed.runInInjectionContext(injectKeelViews);
    expect(views.map((view) => view.func)).toEqual(['vm.machine.create']);
    expect(VM_ID).toBe('vm');
  });

  it('carries the brand and the group icon the server answers in /boot', () => {
    const dump = readDump(DUMP, 'user');
    const product = dump.boot.products.find((entry) => entry.id === VM_ID);
    expect(product?.brand.logo).toBe(LOGO);
    const name = product?.brand.name ?? '';
    expect(lookup(dump.catalogues['en']?.messages ?? {}, name)).toBe(VM_BRAND);
    const group = dump.boot.menu.find((entry) => entry.product === VM_ID);
    expect(group?.id).toBe(VM_ID);
    expect(group?.icon).toBe(VM_ICON);
    expect(isIconName(VM_ICON)).toBe(true);
  });
});
