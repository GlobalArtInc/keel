import { TestBed } from '@angular/core/testing';
import { Router, provideRouter, withComponentInputBinding } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Descriptor, Envelope } from '@globalart/keel/meta';
import { KeelScreenComponent } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const CONTRACTS = resolve(__dirname, '../../../../../contracts');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(CONTRACTS, name), 'utf8')) as T;
}

const BOOT = load<Boot>('fixtures/boot.json');
const APPLY = load<Descriptor>('dump/admin/functions/update.apply.json');

const MESSAGES = {
  keel: {
    action: { done: '{action} completed' },
    confirm: { one: 'Continue with {action}?' },
  },
  update: {
    action: { apply: 'Update' },
    confirm: { apply_known: 'Update from {running} to {available}?' },
    done: { apply: 'Updating to {to}' },
  },
};

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req' } };
}

async function settle(harness: RouterTestingHarness): Promise<void> {
  await new Promise((done) => setTimeout(done, 0));
  await harness.fixture.whenStable();
  harness.detectChanges();
}

async function setup(
  result: Record<string, unknown> = { restart: false },
): Promise<{ client: KeelMockClient; harness: RouterTestingHarness }> {
  const client = new KeelMockClient({
    boot: BOOT,
    descriptors: [APPLY],
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: { 'update.apply': ok(result) },
  });
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      provideRouter(
        [
          { path: '', pathMatch: 'full', children: [] },
          { path: 'f/:func', component: KeelScreenComponent },
        ],
        withComponentInputBinding(),
      ),
      { provide: KeelClient, useValue: client },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  return { client, harness: await RouterTestingHarness.create() };
}

async function press(harness: RouterTestingHarness, button: number): Promise<void> {
  await harness.navigateByUrl('/');
  await harness.navigateByUrl('/f/update.apply');
  await settle(harness);
  await settle(harness);
  document.querySelectorAll<HTMLButtonElement>('phx-confirm .buttons button')[button]?.click();
  await settle(harness);
  await settle(harness);
}

function applied(client: KeelMockClient): number {
  return client.callsOf('update.apply').length;
}

function toasts(): (string | null | undefined)[] {
  return TestBed.inject(PhxToastService)
    .toasts()
    .map((toast) => toast.text);
}

describe('the screen of an action that names the screen after it', () => {
  afterEach(() => {
    TestBed.inject(PhxConfirmService).closeAll();
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('goes there in place of its own address once the action has succeeded', async () => {
    const { client, harness } = await setup();
    const navigated = jest.spyOn(TestBed.inject(Router), 'navigateByUrl');
    await press(harness, 0);
    expect(applied(client)).toBe(1);
    expect(toasts()).toContain('Update completed');
    expect(navigated).toHaveBeenLastCalledWith('/f/update.check', { replaceUrl: true });
    expect(TestBed.inject(Router).url).toBe('/f/update.check');
  });

  it('words the success with the members of the result', async () => {
    const { harness } = await setup({ to: '0.2.0' });
    await press(harness, 0);
    expect(toasts()).toContain('Updating to 0.2.0');
  });

  it('asks with what the screen that opened it handed over', async () => {
    const { harness } = await setup();
    const facts = { running: '0.1.0', available: '0.2.0' };
    await harness.navigateByUrl('/');
    await TestBed.inject(Router).navigateByUrl('/f/update.apply', {
      state: { keelFacts: { screen: 'update.apply', facts } },
    });
    await settle(harness);
    await settle(harness);
    expect(document.querySelector('phx-confirm')?.textContent).toContain(
      'Update from 0.1.0 to 0.2.0?',
    );
  });

  it('neither asks nor runs when the address is the first one loaded', async () => {
    const { client, harness } = await setup();
    await harness.navigateByUrl('/f/update.apply');
    await settle(harness);
    await settle(harness);
    expect(document.querySelector('phx-confirm')).toBeNull();
    expect(applied(client)).toBe(0);
    expect(TestBed.inject(Router).url).toBe('/f/update.check');
  });

  it('stays at its address when the question is refused', async () => {
    const { client, harness } = await setup();
    await press(harness, 1);
    expect(applied(client)).toBe(0);
    expect(TestBed.inject(Router).url).toBe('/f/update.apply');
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(element.querySelector('keel-action')?.getAttribute('data-phase')).toBe('refused');
  });
});
