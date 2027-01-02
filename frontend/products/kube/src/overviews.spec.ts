import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import type { Type } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient, KeelEvents, KeelI18n, KeelRestart } from '@globalart/keel/client';
import type { Descriptor, Envelope, Event as KeelEvent, Messages } from '@globalart/keel/meta';
import {
  KEEL_VIEW_CONTEXT,
  KeelNavigation,
  KeelTasks,
  type ScreenTarget,
} from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import { AUTOSCALING_OVERVIEW, PENDING_POD_LIST } from './autoscaling/autoscaling';
import { KubeAutoscalingComponent } from './autoscaling/autoscaling.component';
import * as scaling from './autoscaling/autoscaling.fixtures';
import { FLUX_OVERVIEW } from './flux/flux';
import { KubeFluxComponent } from './flux/flux.component';
import * as flux from './flux/flux.fixtures';

const EN = resolve(__dirname, '../../../../products/kube/crates/kube-clusters/i18n/en.json');

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-kube' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render<T>(
  component: Type<T>,
  func: string,
  answer: Envelope | Envelope[],
  descriptors: Descriptor[],
  namespaces?: string,
) {
  const messages = JSON.parse(readFileSync(EN, 'utf8')) as Messages;
  const client = new KeelMockClient({
    answers: { [func]: answer },
    descriptors,
    catalogue: { lang: 'en', messages },
  });
  const events = new Subject<KeelEvent>();
  const screen = jest.fn().mockResolvedValue(true);
  TestBed.configureTestingModule({
    imports: [component],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelEvents, useValue: { dataInvalidate$: events } },
      { provide: KeelRestart, useValue: { expect: jest.fn() } },
      { provide: KeelTasks, useValue: {} },
      {
        provide: KeelNavigation,
        useValue: {
          screen,
          leave: jest.fn(),
          url: (target: ScreenTarget) =>
            `/s/${target.screen}?cluster=${target.params?.['cluster']}`,
        },
      },
      { provide: KEEL_VIEW_CONTEXT, useValue: { params: { cluster: 'kc_1', namespaces } } },
    ],
  });
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(component);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const find = <E extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<E>(selector);
  const text = (selector: string) => find(selector)?.textContent?.replace(/\s+/g, ' ').trim();
  const press = (selector: string) => find<HTMLButtonElement>(selector)?.click();
  const tile = (kind: string) =>
    [
      ...element.querySelectorAll(
        ['.label', '.value__number', '.note'].map((part) => `[data-tile="${kind}"] ${part}`).join(),
      ),
    ].map((line) => line.textContent?.trim());
  return { client, events, screen, fixture, element, find, text, press, tile };
}

const autoscaling = (answer: Envelope | Envelope[], descriptors = scaling.FUNCTIONS) =>
  render(KubeAutoscalingComponent, AUTOSCALING_OVERVIEW, answer, descriptors);

const fluxOverview = (answer: Envelope | Envelope[], descriptors = flux.FUNCTIONS) =>
  render(KubeFluxComponent, FLUX_OVERVIEW, answer, descriptors);

describe('the overview of autoscaling', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('counts the autoscalers, lists the troubled ones and the waiting pods', async () => {
    const { client, element, find, text, press, screen, tile } = await autoscaling(
      ok(scaling.FULL),
    );

    expect(client.callsOf(AUTOSCALING_OVERVIEW)[0].params).toEqual({ cluster: 'kc_1' });
    expect(tile('horizontal')).toEqual([
      'Horizontal Pod Autoscalers',
      '12',
      'At the limit: 1',
      'Not working: 1',
    ]);
    expect(tile('vertical')).toEqual(['Vertical Pod Autoscalers', '3']);
    expect(find('[data-tile="vertical"] a')).toBeNull();
    expect(text('.attention tbody tr')).toContain('HorizontalPodAutoscaler · shop');
    expect(text('.attention tbody tr')).toContain('2 of 5');
    expect(element.querySelectorAll('[data-attention] button.name')).toHaveLength(2);
    expect(text('.pending .summary')).toBe('Waiting: 2. Without a node: 1');
    expect(text('.pending tbody tr')).toContain('0.5 cores');
    expect(text('.pending tbody tr')).toContain('8 GiB');

    press('[data-tile="horizontal"] a');
    expect(screen).toHaveBeenLastCalledWith({
      screen: scaling.HPA_LIST,
      params: { cluster: 'kc_1' },
    });
    press('.attention button.name');
    expect(screen).toHaveBeenLastCalledWith({
      screen: 'kube.object.get',
      params: { id: scaling.FULL.attention[0].object, cluster: 'kc_1' },
    });
    press('button.all-pending');
    expect(screen).toHaveBeenLastCalledWith({
      screen: PENDING_POD_LIST,
      params: { cluster: 'kc_1' },
    });
  });

  it.each([{ ctrlKey: true }, { metaKey: true }, { shiftKey: true }, { button: 1 }])(
    'leaves a count pressed with %o to the browser',
    async (held) => {
      const { find, screen } = await autoscaling(ok(scaling.FULL));
      const link = find<HTMLAnchorElement>('[data-tile="horizontal"] a');
      let taken: boolean | undefined;
      const stay = (event: Event) => {
        taken = event.defaultPrevented;
        event.preventDefault();
      };
      window.addEventListener('click', stay);

      link?.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, ...held }));
      window.removeEventListener('click', stay);

      expect(link?.getAttribute('href')).toContain(`/s/${scaling.HPA_LIST}?cluster=kc_1`);
      expect(taken).toBe(false);
      expect(screen).not.toHaveBeenCalled();
    },
  );

  it('says how many namespaces are counted and what waits in the others', async () => {
    const { client, text } = await render(
      KubeAutoscalingComponent,
      AUTOSCALING_OVERVIEW,
      ok(scaling.NARROWED),
      scaling.FUNCTIONS,
      'shop',
    );

    expect(client.callsOf(AUTOSCALING_OVERVIEW)[0].params).toEqual({
      cluster: 'kc_1',
      namespaces: 'shop',
    });
    expect(text('.attention .description')).toBe('Showing 1 chosen namespace');
    expect(text('.attention .elsewhere')).toBe('2 more in other namespaces');
    expect(text('.pending .elsewhere')).toBe('1 more in other namespaces');
    expect(text('.attention .good')).toBe('No problems in the chosen namespaces');
    expect(text('.pending .good')).toBe('No problems in the chosen namespaces');
  });

  it('offers only what the panel has', async () => {
    const { find } = await autoscaling(ok(scaling.FULL), []);

    expect(find('button.name')).toBeNull();
    expect(find('[data-tile] a')).toBeNull();
    expect(find('button.all-pending')).toBeNull();
  });

  it('tells good news in one line instead of empty tables', async () => {
    const { text, find } = await autoscaling(ok(scaling.HEALTHY));

    expect(text('.attention .good')).toBe('Nothing needs attention');
    expect(text('.pending .good')).toBe('No pods are waiting');
    expect(find('table')).toBeNull();
  });

  it('claims no good news about what was not read', async () => {
    const { text, find } = await autoscaling(ok(scaling.PARTIAL));

    expect(text('.attention [data-why="unread"]')).toBe(
      'Could not be read just now: Scaled Objects',
    );
    expect(find('.attention .good')).toBeNull();
    expect(text('.pending [data-why="denied"]')).toBe(
      'The account of Keel has no right to read this',
    );
    expect(find('.pending .good')).toBeNull();
    expect(find('button.all-pending')).toBeNull();
  });

  it('shows the refusal instead of the page', async () => {
    const { text, find } = await autoscaling(ok(scaling.ABSENT));

    expect(text('.refusal')).toContain('Nothing to scale with');
    expect(find('keel-kube-card')).toBeNull();
    expect(find('phx-stat-tiles')).toBeNull();
  });

  it.each([
    ['outdated', 'button.update-rights'],
    ['foreign', 'button.open-rights'],
  ] as const)('leads from the refusal %s to the rights of the cluster', async (reason, button) => {
    const refusal = { reason, title: 'Keel may not look here', text: 'A right is missing' };
    const { find, press, screen } = await autoscaling(ok({ ...scaling.ABSENT, refusal }));

    expect(find('.refusal')?.getAttribute('data-reason')).toBe(reason);
    press(button);

    expect(screen).toHaveBeenLastCalledWith({
      screen: 'kube.cluster.rights',
      params: { cluster: 'kc_1' },
    });
  });

  it('reads again on an event of the cluster and on the button', async () => {
    const { client, events, fixture, press } = await autoscaling(ok(scaling.FULL));
    const reads = () => client.callsOf(AUTOSCALING_OVERVIEW).length;

    events.next({ type: 'kube.object.changed' } as KeelEvent);
    await new Promise((done) => setTimeout(done, 300));
    await settle(fixture);
    expect(reads()).toBe(2);

    press('button.refresh');
    await settle(fixture);
    expect(reads()).toBe(3);
  });

  it('offers a retry when the page cannot be read', async () => {
    const { fixture, press, text } = await autoscaling([
      { ok: false, error: { code: 'unavailable', key: 'kube.cluster.error.timeout' } },
      ok(scaling.FULL),
    ]);

    press('phx-error button');
    await settle(fixture);

    expect(text('.attention tbody tr')).toContain('checkout');
  });
});

describe('the overview of Flux', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('counts the objects and lists failures, suspended and latest changes', async () => {
    const { text, find, press, screen, element, tile } = await fluxOverview(ok(flux.FULL));

    expect(tile('kustomization')).toEqual([
      'Kustomizations',
      '12 of 14 ready',
      'Failing: 1',
      'Suspended: 1',
    ]);
    expect(text('.failures tbody tr')).toContain('Kustomization · flux-system');
    expect(text('.failures .message')).toBe(flux.FULL.failures[0].message);
    expect(element.querySelectorAll('[data-failure] button.name')).toHaveLength(1);
    expect(text('.suspended tbody tr')).toContain('staging');
    expect(text('.latest .revision')).toBe('main@sha1:1f4c9d2');
    expect(find('.failures .shown')).toBeNull();

    press('[data-tile="kustomization"] a');
    expect(screen).toHaveBeenLastCalledWith({
      screen: flux.KUSTOMIZATION_LIST,
      params: { cluster: 'kc_1' },
    });
    press('.latest button.name');
    expect(screen).toHaveBeenLastCalledWith({
      screen: 'kube.object.get',
      params: { id: flux.FULL.latest[0].object, cluster: 'kc_1' },
    });
  });

  it('labels the narrowed cards and counts the failures elsewhere', async () => {
    const { text } = await fluxOverview(ok(flux.NARROWED));

    expect(text('.failures .description')).toBe('Showing 3 chosen namespaces');
    expect(text('.latest .description')).toBe('Showing 3 chosen namespaces');
    expect(text('.failures .elsewhere')).toBe('2 more in other namespaces');
    TestBed.resetTestingModule();

    const none = await fluxOverview(ok({ ...flux.HEALTHY, elsewhere: 2 }));
    expect(none.text('.failures .good')).toBe('No problems in the chosen namespaces');
  });

  it('tells good news in one line', async () => {
    const { text } = await fluxOverview(ok(flux.HEALTHY));

    expect(text('.failures .good')).toBe('Nothing is failing');
    expect(text('.suspended .good')).toBe('Nothing is suspended');
  });

  it('names what was not read and claims no good news', async () => {
    const { text, find, press, screen } = await fluxOverview(ok(flux.PARTIAL));

    expect(text('.failures [data-why="denied"]')).toBe('No right to see: HelmChart');
    expect(text('.failures [data-why="unread"]')).toBe('Could not be read just now: Alert');
    expect(find('.good')).toBeNull();
    press('.failures button.cluster-rights');
    expect(screen).toHaveBeenLastCalledWith({
      screen: 'kube.cluster.rights',
      params: { cluster: 'kc_1' },
    });
  });

  it('offers no way to the rights where the panel has none', async () => {
    const { find } = await fluxOverview(ok(flux.PARTIAL), []);

    expect(find('.failures [data-why="denied"]')).not.toBeNull();
    expect(find('button.cluster-rights')).toBeNull();
  });

  it('tells that Flux does not keep when changes were applied, with a list and without', async () => {
    const unknown = 'Flux has not kept when some Kustomizations changed';
    const listed = await fluxOverview(ok({ ...flux.FULL, appliedUnknown: true }));

    expect(listed.find('.latest keel-kube-flux-latest')).not.toBeNull();
    expect(listed.text('.latest .unknown')).toBe(unknown);
    TestBed.resetTestingModule();

    const empty = await fluxOverview(ok({ ...flux.FULL, latest: [], appliedUnknown: true }));
    expect(empty.text('.latest .unknown')).toBe(unknown);
    expect(empty.find('.latest .good')).toBeNull();
  });

  it('says how many of the failures are shown', async () => {
    const { text } = await fluxOverview(ok(flux.HUGE));

    expect(text('.failures .shown')).toBe('Shown: 2 of 144,633');
  });

  it('counts the failures it lists, with those the tiles leave out', async () => {
    const { text } = await fluxOverview(ok({ ...flux.FULL, failed: 60 }));

    expect(text('.failures .shown')).toBe('Shown: 2 of 60');
  });

  it('shows the refusal instead of the page', async () => {
    const { text, find } = await fluxOverview(ok(flux.ABSENT));

    expect(text('.refusal')).toContain('Flux is not here');
    expect(find('keel-kube-card')).toBeNull();
  });
});
