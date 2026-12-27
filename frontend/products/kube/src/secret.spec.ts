import { Clipboard } from '@angular/cdk/clipboard';
import { Component, signal, type Provider, type Type } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { provideRouter, Router } from '@angular/router';
import { KeelClient, KeelEvents } from '@globalart/keel/client';
import type { Envelope, Event as KeelEvent } from '@globalart/keel/meta';
import {
  KEEL_VIEW_CONTEXT,
  KEEL_WORKSPACE,
  KeelAside,
  KeelNavigation,
} from '@globalart/keel/renderer';
import { KeelMockClient, errorEnvelope, okEnvelope } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { of, Subject } from 'rxjs';
import { KubeSecretKeysComponent } from './secret/keys.component';
import { KubeSecretPageComponent } from './secret/page.component';
import { REVEAL_MS, SECRET_GET, SECRET_REVEAL, type SecretPage } from './secret/secret';
import {
  FLUX_SECRET,
  NO_REVEAL_SECRET,
  REVEALED,
  SECRET,
  SECRETS_OFF_SECRET,
  SECRET_FUNCTIONS,
} from './secret/secret.fixtures';
import { FakeAside } from './shared/beside.fixtures';

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

interface Stage {
  providers: Provider[];
  arrive: () => Promise<unknown>;
  frame?: Type<unknown>;
}

const standing = signal(true);

@Component({
  imports: [KubeSecretPageComponent],
  template: '@if (standing()) { <keel-kube-secret-page /> }',
})
class PanelContentComponent {
  protected readonly standing = standing;
}

const PLAIN: Stage = { providers: [], arrive: () => Promise.resolve() };

async function render(page: SecretPage, answer: Envelope = okEnvelope(REVEALED), stage = PLAIN) {
  const client = new KeelMockClient({
    answers: { [SECRET_GET]: okEnvelope(page), [SECRET_REVEAL]: answer },
    descriptors: SECRET_FUNCTIONS,
  });
  const screens = jest.fn();
  const events = new Subject<KeelEvent>();
  TestBed.configureTestingModule({
    imports: [KubeSecretPageComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([{ path: '**', children: [] }]),
      { provide: KeelClient, useValue: client },
      { provide: KeelEvents, useValue: { dataInvalidate$: events } },
      { provide: KeelNavigation, useValue: { leave: jest.fn(), screen: screens } },
      {
        provide: KEEL_VIEW_CONTEXT,
        useValue: { params: { id: page.object, cluster: page.cluster.id } },
      },
      ...stage.providers,
    ],
  });
  await stage.arrive();
  const fixture = TestBed.createComponent(
    stage.frame ?? KubeSecretPageComponent,
  ) as ComponentFixture<KubeSecretPageComponent>;
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  const text = (selector: string) =>
    find(selector)?.textContent?.replace(/\s+/g, ' ').trim() ?? null;
  const keys = (): KubeSecretKeysComponent =>
    fixture.debugElement.query(By.directive(KubeSecretKeysComponent)).componentInstance;
  const show = (name: string) => {
    find<HTMLButtonElement>(`[data-row="${name}"] button.show`)?.click();
    fixture.detectChanges();
  };
  const values = () => [...element.querySelectorAll('textarea')].map((field) => field.value);
  const changed = (object: string) => {
    events.next({ type: 'kube.object.changed', data: { objects: [object] } } as KeelEvent);
    fixture.detectChanges();
  };
  return { client, screens, fixture, element, find, text, keys, show, values, changed };
}

function hideWindow(): void {
  jest.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
  document.dispatchEvent(new Event('visibilitychange'));
}

describe('the page of a secret', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  it('names its tab after the secret of the address and no other', async () => {
    const retitle = jest.fn();
    const address = (object: string) =>
      TestBed.inject(Router).navigate(['f', SECRET_GET], {
        queryParams: { id: object, cluster: SECRET.cluster.id },
      });
    const workspace = { retitle, refreshes: new Subject<void>() };
    const { client, fixture } = await render(SECRET, undefined, {
      providers: [{ provide: KEEL_WORKSPACE, useValue: workspace }],
      arrive: () => address(SECRET.object),
    });

    expect(retitle).toHaveBeenLastCalledWith(SECRET_GET, 'checkout-env · Secret', false, true);
    retitle.mockClear();
    await address(`${SECRET.object}-other`);
    jest.spyOn(client, 'call').mockReturnValue(of(okEnvelope({ ...SECRET })));
    fixture.componentInstance.load();
    await settle(fixture);

    expect(retitle).not.toHaveBeenCalled();
  });

  it('lists the keys and the facts and asks for no value', async () => {
    const { client, element, find, text } = await render(FLUX_SECRET);

    expect(client.callsOf(SECRET_GET)[0].params).toEqual({
      id: SECRET.object,
      cluster: SECRET.cluster.id,
    });
    expect(text('.place')).toBe('production · shop · Secret');
    expect(
      [...element.querySelectorAll('[data-section]')].map((card) =>
        card.getAttribute('data-section'),
      ),
    ).toEqual(['keys', 'facts', 'labels']);
    expect(text('[data-row="managed"]')).toContain('flux-system/apps');
    expect(text('[data-row="keystore.p12"] .binary')).toBe('kube.object.view.binary');
    expect(find('[data-row="keystore.p12"] button')).toBeNull();
    expect(find('textarea')).toBeNull();
    expect(client.callsOf(SECRET_REVEAL)).toHaveLength(0);
  });

  it('shows one value on demand and drops it after a minute', async () => {
    const { client, fixture, find, keys, show, values } = await render(SECRET);
    jest.useFakeTimers();

    show('DATABASE_URL');

    expect(client.callsOf(SECRET_REVEAL)).toEqual([
      { func: SECRET_REVEAL, params: { id: SECRET.id, key: 'DATABASE_URL' }, options: {} },
    ]);
    expect(values()).toEqual([REVEALED.value]);
    expect(TestBed.inject(Router).url).toBe('/');
    jest.advanceTimersByTime(REVEAL_MS - 1);
    fixture.detectChanges();
    expect(values()).toHaveLength(1);
    jest.advanceTimersByTime(1);
    fixture.detectChanges();
    expect(find('textarea')).toBeNull();
    expect(keys().shown()).toBeNull();
  });

  it('hides the first value when a second key is asked for', async () => {
    const { element, show } = await render(SECRET);

    show('DATABASE_URL');
    show('app.yaml');

    expect(element.querySelectorAll('textarea')).toHaveLength(1);
    expect(element.querySelector('textarea')?.getAttribute('aria-label')).toBe(
      'kube.secret.view.valueOf',
    );
    expect(element.querySelector('[data-row="app.yaml"] + tr.revealed')).not.toBeNull();
  });

  it('copies the value and hides it on the button', async () => {
    const { fixture, find, keys, show } = await render(SECRET);
    const copy = jest.spyOn(TestBed.inject(Clipboard), 'copy').mockReturnValue(true);

    show('DATABASE_URL');
    find<HTMLButtonElement>('button.copy')?.click();
    expect(copy).toHaveBeenCalledWith(REVEALED.value);
    find<HTMLButtonElement>('button.hide')?.click();
    fixture.detectChanges();

    expect(find('textarea')).toBeNull();
    expect(keys().shown()).toBeNull();
  });

  it('shows and hides with the one button of the row and leaves the focus on it', async () => {
    const { client, fixture, element, find } = await render(SECRET);
    const sent = new Subject<Envelope>();
    jest.spyOn(client, 'call').mockImplementation(() => sent);
    const button = find<HTMLButtonElement>('[data-row="DATABASE_URL"] button')!;

    expect(button.getAttribute('aria-expanded')).toBe('false');
    button.focus();
    button.click();
    button.blur();
    fixture.detectChanges();
    expect(document.activeElement).not.toBe(button);
    sent.next(okEnvelope(REVEALED));
    await settle(fixture);

    expect(document.activeElement).toBe(button);
    expect(button.getAttribute('aria-expanded')).toBe('true');
    expect(button.textContent?.trim()).toBe('kube.secret.view.hide');
    expect(element.querySelectorAll('button.hide')).toHaveLength(1);
    expect(find('.revealed button.copy')).not.toBeNull();
    button.click();
    fixture.detectChanges();

    expect(find('textarea')).toBeNull();
    expect(button.getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(button);
  });

  it('hides an opened value that turns out not to be text with the same button', async () => {
    const answer = okEnvelope({ ...REVEALED, value: null, binary: true });
    const { fixture, find, keys, show } = await render(SECRET, answer);

    show('DATABASE_URL');
    expect(find('.revealed .binary')).not.toBeNull();
    expect(find('.revealed button')).toBeNull();
    find<HTMLButtonElement>('[data-row="DATABASE_URL"] button.hide')?.click();
    fixture.detectChanges();

    expect(find('.revealed')).toBeNull();
    expect(keys().shown()).toBeNull();
  });

  it('keeps the value over a plain reread and drops it when another secret took the name', async () => {
    const { client, fixture, show, values } = await render(SECRET);
    show('DATABASE_URL');
    const reread = async (page: SecretPage) => {
      jest.spyOn(client, 'call').mockReturnValue(of(okEnvelope(page)));
      fixture.componentInstance.load();
      await settle(fixture);
    };

    await reread({ ...SECRET, keys: SECRET.keys.map((key) => ({ ...key })) });
    expect(values()).toEqual([REVEALED.value]);
    await reread({ ...SECRET, id: `${SECRET.object}/uid-recreated` });

    expect(values()).toEqual([]);
  });

  it('drops the value when the window is hidden, the tab is changed and the page is left', async () => {
    const { fixture, keys, show, find } = await render(SECRET);

    show('DATABASE_URL');
    hideWindow();
    fixture.detectChanges();
    expect(find('textarea')).toBeNull();
    jest.restoreAllMocks();

    show('DATABASE_URL');
    const onTab = keys();
    fixture.componentInstance.selectTab(1);
    await settle(fixture);
    expect(onTab.shown()).toBeNull();

    fixture.componentInstance.selectTab(0);
    await settle(fixture);
    expect(find('textarea')).toBeNull();
    show('DATABASE_URL');
    const onScreen = keys();
    fixture.destroy();
    expect(onScreen.shown()).toBeNull();
  });

  it.each(['on the screen', 'on its way'])(
    'takes a value %s along when the panel drops its content',
    async (where) => {
      standing.set(true);
      const { client, fixture, element, find, keys, show } = await render(SECRET, undefined, {
        providers: [{ provide: KeelAside, useValue: new FakeAside() }],
        arrive: () => Promise.resolve(),
        frame: PanelContentComponent,
      });
      expect(find('button.leading')).toBeNull();
      const late = new Subject<Envelope>();
      if (where === 'on its way') {
        jest.spyOn(client, 'call').mockReturnValue(late);
      }
      show('DATABASE_URL');
      const held = keys();
      expect(element.querySelectorAll('textarea')).toHaveLength(where === 'on its way' ? 0 : 1);

      standing.set(false);
      fixture.detectChanges();
      late.next(okEnvelope(REVEALED));
      fixture.detectChanges();

      expect(late.observed).toBe(false);
      expect(held.shown()).toBeNull();
      expect(element.querySelector('textarea')).toBeNull();
    },
  );

  it('drops the value when the card of the keys is folded', async () => {
    const { fixture, find, keys, show } = await render(SECRET);

    show('DATABASE_URL');
    find<HTMLButtonElement>('[data-section="keys"] button.header')?.click();
    fixture.detectChanges();

    expect(find('textarea')).toBeNull();
    expect(keys().shown()).toBeNull();
  });

  it('drops the value when its secret is changed and keeps it for another object', async () => {
    const { find, keys, show, values, changed } = await render(SECRET);

    show('DATABASE_URL');
    changed(`${SECRET.object}-other`);
    expect(values()).toEqual([REVEALED.value]);
    changed(SECRET.object);

    expect(find('textarea')).toBeNull();
    expect(keys().shown()).toBeNull();
  });

  it('reads the page again when its secret is changed and not for another object', async () => {
    const { client, fixture, changed } = await render(SECRET);

    changed(`${SECRET.object}-other`);
    await settle(fixture);
    expect(client.callsOf(SECRET_GET)).toHaveLength(1);
    changed(SECRET.object);
    await settle(fixture);
    expect(client.callsOf(SECRET_GET)).toHaveLength(2);
  });

  it('takes no answer that comes after the window was hidden', async () => {
    const { client, fixture, find, keys, show } = await render(SECRET);
    const sent = new Subject<Envelope>();
    jest.spyOn(client, 'call').mockImplementation(() => sent);

    show('DATABASE_URL');
    expect(find('[data-row="DATABASE_URL"] button')?.getAttribute('aria-busy')).toBe('true');
    hideWindow();
    sent.next(okEnvelope(REVEALED));
    fixture.detectChanges();

    expect(find('textarea')).toBeNull();
    expect(keys().shown()).toBeNull();
    expect(find('[data-row="DATABASE_URL"] button')?.getAttribute('aria-busy')).toBeNull();
  });

  it('tells a refusal to show in the words of the server', async () => {
    const refused = errorEnvelope({
      code: 'conflict',
      key: 'kube.object.error.gone',
      requestId: null,
    });
    const { find, text, show } = await render(SECRET, refused);

    show('DATABASE_URL');

    expect(text('.reveal-failed')).toContain('kube.object.error.gone');
    expect(find('textarea')).toBeNull();
  });

  it('keeps the button closed with the reason where there is no right', async () => {
    const { client, find, text, show } = await render(NO_REVEAL_SECRET);

    expect(find<HTMLButtonElement>('button.show')?.disabled).toBe(true);
    expect(text('.closed')).toBe('kube.object.action.right');
    show('DATABASE_URL');
    expect(client.callsOf(SECRET_REVEAL)).toHaveLength(0);
  });

  it('replaces the page with the refusal and leads to the cluster', async () => {
    const { find, screens } = await render(SECRETS_OFF_SECRET);

    expect(find('.refusal')?.getAttribute('data-reason')).toBe('secrets_off');
    expect(find('phx-tab-group')).toBeNull();
    find<HTMLButtonElement>('button.edit-cluster')?.click();
    expect(screens).toHaveBeenCalledWith({
      screen: 'kube.cluster.edit',
      params: { id: SECRETS_OFF_SECRET.cluster.id },
    });
  });
});
