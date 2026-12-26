import { ApplicationRef, type Provider } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Descriptor, Envelope } from '@globalart/keel/meta';
import { KeelListComponent, KeelNavigation, type Row } from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const FIXTURES = resolve(__dirname, '../../../../../../contracts/fixtures');
const BOOT = JSON.parse(readFileSync(join(FIXTURES, 'boot.json'), 'utf8')) as Boot;

const POD = 'demo.pod.get';
const NODE = 'demo.node.get';

const PODS: Descriptor = {
  keel: 1,
  name: 'demo.pod.list',
  module: 'demo',
  kind: 'list',
  mode: 'read',
  access: { level: 'user' },
  params: true,
  result: true,
  ui: {
    title: 'demo.pod.list.title',
    columns: [
      { key: 'name', type: 'link', primary: true, to: { screen: POD, params: { id: '$id' } } },
      { key: 'node', type: 'link', to: { screen: NODE, params: { id: '$node' } } },
    ],
  },
};

const ROWS: Row[] = [
  { id: 'p1', name: 'alpha', node: 'n1' },
  { id: 'p2', name: 'beta', node: 'n2' },
];

function page(rows: readonly Row[], total = rows.length): Envelope {
  return { ok: true, data: { data: rows, total, totals: null }, meta: { requestId: 'req' } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
  TestBed.inject(ApplicationRef).tick();
}

async function render(
  descriptor: Descriptor = PODS,
  answers: Envelope | Envelope[] = page(ROWS),
  providers: Provider[] = [],
): Promise<ComponentFixture<KeelListComponent>> {
  TestBed.configureTestingModule({
    imports: [KeelListComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      {
        provide: KeelClient,
        useValue: new KeelMockClient({
          boot: BOOT,
          descriptors: [descriptor],
          catalogue: { lang: 'en', messages: {} },
          answers: { [descriptor.name]: answers },
        }),
      },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
      ...providers,
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelListComponent);
  fixture.componentRef.setInput('descriptor', descriptor);
  fixture.detectChanges();
  await settle(fixture);
  await settle(fixture);
  return fixture;
}

function anchor(fixture: ComponentFixture<unknown>, row: number, key: string): HTMLAnchorElement {
  const cells = (fixture.nativeElement as HTMLElement).querySelectorAll(
    `.body .row [data-column="${key}"] a.link`,
  );
  return cells[row] as HTMLAnchorElement;
}

function click(element: HTMLElement, init: MouseEventInit = {}): boolean {
  let prevented = false;
  element.addEventListener(
    'click',
    (event) => {
      prevented = event.defaultPrevented;
      event.preventDefault();
    },
    { once: true },
  );
  element.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, ...init }));
  return prevented;
}

beforeEach(() => QuietEventSource.reset());

afterEach(() => {
  TestBed.resetTestingModule();
});

describe('the links of a list', () => {
  it('carry the address of their screen and leave a click with a modifier to the browser', async () => {
    const fixture = await render();
    const opened = jest.spyOn(TestBed.inject(KeelNavigation), 'object').mockResolvedValue(true);
    expect(anchor(fixture, 0, 'name').getAttribute('href')).toBe('/f/demo.pod.get?id=p1');
    expect(anchor(fixture, 1, 'node').getAttribute('href')).toBe('/f/demo.node.get?id=n2');

    for (const modifier of ['ctrlKey', 'metaKey', 'shiftKey'] as const) {
      expect(click(anchor(fixture, 0, 'name'), { [modifier]: true })).toBe(false);
    }
    expect(opened).not.toHaveBeenCalled();

    expect(click(anchor(fixture, 0, 'name'))).toBe(true);
    expect(opened).toHaveBeenCalledWith({ screen: POD, params: { id: 'p1' } }, 'alpha');
  });
});
