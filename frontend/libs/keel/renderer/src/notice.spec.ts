import { ApplicationRef } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter, withComponentInputBinding } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import {
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelDescriptors,
  KeelI18n,
} from '@globalart/keel/client';
import type { Action, Boot, Descriptor, Envelope } from '@globalart/keel/meta';
import { KeelActionRunner, KeelNavigation, KeelScreenComponent } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

const BOOT = JSON.parse(
  readFileSync(resolve(__dirname, '../../../../../contracts/fixtures/boot.json'), 'utf8'),
) as Boot;

const RESULT = {
  type: 'object',
  properties: {
    left: { type: 'array', items: { type: 'string' }, 'x-ui': { notice: true } },
  },
};

const SWEEP: Descriptor = {
  keel: 1,
  name: 'dns.zone.sweep',
  module: 'dns',
  kind: 'form',
  mode: 'write',
  access: { level: 'user' },
  params: { type: 'object', properties: {} },
  result: RESULT,
  ui: { title: 'dns.zone.sweep.title' },
};

const PRUNE: Descriptor = {
  ...SWEEP,
  name: 'dns.zone.prune',
  kind: 'action',
  ui: null,
};

const MESSAGES = {
  keel: {
    action: {
      save: 'Save',
      done: '{action} completed',
      retry: 'Retry',
      note_lost: 'Done, but its note could not be loaded: {reason}',
    },
    error: { function_not_found: 'No function {name}' },
    notice: { more: 'and {count} more' },
  },
  dns: { zone: { sweep: { title: 'Sweep' }, action: { prune: 'Prune' } } },
};

const SIX = ['<b>one</b>', 'two', 'keel.action.done', 'four', 'five', 'six', 'seven'];

function ok(left: readonly string[]): Envelope {
  return { ok: true, data: { left }, meta: { requestId: 'req' } };
}

function client(answer: Envelope): KeelMockClient {
  return new KeelMockClient({
    boot: BOOT,
    descriptors: [SWEEP, PRUNE],
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: { 'dns.zone.sweep': answer, 'dns.zone.prune': answer },
  });
}

async function setup(mock: KeelMockClient): Promise<void> {
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      provideRouter(
        [{ path: 'f/:func', component: KeelScreenComponent }],
        withComponentInputBinding(),
      ),
      { provide: KeelClient, useValue: mock },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
}

function shown(): (string | null | undefined)[] {
  TestBed.inject(ApplicationRef).tick();
  return TestBed.inject(PhxToastService)
    .toasts()
    .map((toast) => toast.text);
}

async function submitSweep(answer: Envelope): Promise<void> {
  await setup(client(answer));
  jest.spyOn(TestBed.inject(KeelNavigation), 'leave').mockImplementation(() => undefined);
  const harness = await RouterTestingHarness.create();
  await harness.navigateByUrl('/f/dns.zone.sweep', KeelScreenComponent);
  await settle(harness);
  await settle(harness);
  const element: HTMLElement = harness.fixture.nativeElement;
  const save = element.querySelector<HTMLButtonElement>('phx-form-footer button.save');
  expect(save).not.toBeNull();
  save?.click();
  await settle(harness);
}

async function settle(harness: RouterTestingHarness): Promise<void> {
  await new Promise((done) => setTimeout(done, 0));
  await harness.fixture.whenStable();
  harness.detectChanges();
}

describe('what a form or an action did not do', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('a form shows one warning that stays, in place of the message of success', async () => {
    await submitSweep(ok(['a was left', 'b was left']));
    expect(shown()).toEqual(['a was left\nb was left']);
    const [toast] = TestBed.inject(PhxToastService).toasts();
    expect([toast.status, toast.timeout, toast.closable]).toEqual(['warning', 0, true]);
  });

  it('a form with nothing to tell keeps the message of success', async () => {
    await submitSweep(ok([]));
    expect(shown()).toEqual(['Sweep completed']);
  });

  it('shows five lines and counts the rest, never reading a line as markup or as a key', async () => {
    await submitSweep(ok(SIX));
    expect(shown()).toEqual(['<b>one</b>\ntwo\nkeel.action.done\nfour\nfive\nand 2 more']);
    const toast = document.querySelector('.cdk-overlay-container phx-toast');
    expect(toast?.querySelector('.text')?.textContent).toContain('<b>one</b>');
    expect(toast?.querySelector('b')).toBeNull();
  });

  it('the screen of an action says what was left instead of saying that it is done', async () => {
    await setup(client(ok(['d was left'])));
    const harness = await RouterTestingHarness.create();
    await harness.navigateByUrl('/f/dns.zone.prune', KeelScreenComponent);
    await settle(harness);
    await settle(harness);
    document.querySelector<HTMLButtonElement>('phx-confirm .buttons button')?.click();
    await settle(harness);
    await settle(harness);
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(element.querySelector('keel-action')?.getAttribute('data-phase')).toBe('done');
    expect(element.querySelector('phx-banner')).toBeNull();
    expect(shown()).toEqual(['d was left']);
  });

  it('an action of a list reads the result of its own function', async () => {
    await setup(client(ok(['c was left'])));
    const prune: Action = { id: 'prune', role: 'button', function: 'dns.zone.prune' };
    await TestBed.inject(KeelActionRunner).run({ descriptor: SWEEP, action: prune, rows: [] });
    expect(shown()).toEqual(['c was left']);
  });

  it('a note that cannot be read after a success is a warning with the reason', async () => {
    await setup(client(ok(['c was left'])));
    const gone = new KeelCallError({
      code: 'not_found',
      key: 'keel.error.function_not_found',
      params: { name: 'dns.zone.prune' },
    });
    jest.spyOn(TestBed.inject(KeelDescriptors), 'get').mockRejectedValue(gone);
    const prune: Action = { id: 'prune', role: 'button', function: 'dns.zone.prune' };
    await TestBed.inject(KeelActionRunner).run({ descriptor: SWEEP, action: prune, rows: [] });
    expect(shown()).toEqual(['Done, but its note could not be loaded: No function dns.zone.prune']);
    const [toast] = TestBed.inject(PhxToastService).toasts();
    expect(toast.status).toBe('warning');
  });
});
