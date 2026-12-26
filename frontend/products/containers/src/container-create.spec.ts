import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient, type CallOptions } from '@globalart/keel/client';
import type { CallError, Envelope } from '@globalart/keel/meta';
import { KeelNavigation, KeelTasks } from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxConfirmService, PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Observable, Subject } from 'rxjs';
import {
  CONTAINER_CREATE,
  NETWORK_OPTIONS,
  ROWS_MAX,
  TOO_MANY_ERROR,
  VOLUME_LIST,
  pastedPairs,
} from './container-create/create';
import { ContainersCreateComponent } from './container-create/create.component';
import {
  ACCEPTED,
  FORBIDDEN,
  NETWORK_CHOICES,
  VOLUME_PAGE,
} from './container-create/create.fixtures';

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-containers' } };
}

function failed(error: CallError): Envelope {
  return { ok: false, error };
}

class HeldClient extends KeelMockClient {
  readonly held: Subject<Envelope>[] = [];
  holding = false;

  override call<T = unknown>(
    func: string,
    params: unknown = {},
    options: CallOptions = {},
  ): Observable<Envelope<T>> {
    if (func !== CONTAINER_CREATE || !this.holding) {
      return super.call<T>(func, params, options);
    }
    this.calls.push({ func, params, options });
    const answer = new Subject<Envelope>();
    this.held.push(answer);
    return answer as unknown as Observable<Envelope<T>>;
  }
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 4; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(answers: Record<string, Envelope | Envelope[]> = {}) {
  const client = new HeldClient({
    answers: {
      [VOLUME_LIST]: ok(VOLUME_PAGE),
      [NETWORK_OPTIONS]: ok(NETWORK_CHOICES),
      [CONTAINER_CREATE]: ok(ACCEPTED),
      ...answers,
    },
  });
  const leave = jest.fn();
  const follow = jest.fn(() => Promise.resolve(ok({})));
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelTasks, useValue: { follow } },
      { provide: KeelNavigation, useValue: { leave } },
    ],
  });
  const confirm = jest.spyOn(TestBed.inject(PhxConfirmService), 'confirm').mockResolvedValue(true);
  const fixture = TestBed.createComponent(ContainersCreateComponent);
  fixture.detectChanges();
  await settle(fixture);
  const element: HTMLElement = fixture.nativeElement;
  const screen = fixture.componentInstance;
  const click = async (selector: string) => {
    element.querySelector<HTMLElement>(selector)?.click();
    await settle(fixture);
  };
  const named = async () => {
    screen.image.setValue('ghost:6');
    screen.name.setValue('magazine');
    await settle(fixture);
  };
  const rows = (field: string) => [
    ...element.querySelectorAll<HTMLElement>(`[data-field="${field}"] [data-row]`),
  ];
  const sent = () => client.callsOf(CONTAINER_CREATE);
  const strip = () => element.querySelector('.appears')?.textContent ?? '';
  return {
    client,
    confirm,
    follow,
    leave,
    fixture,
    element,
    screen,
    click,
    named,
    rows,
    sent,
    strip,
  };
}

async function paste(
  fixture: ComponentFixture<unknown>,
  target: Element | null | undefined,
  text: string,
): Promise<void> {
  if (!target) {
    throw new Error('nothing to paste into');
  }
  const event = new Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'clipboardData', { value: { getData: () => text } });
  target.dispatchEvent(event);
  await settle(fixture);
}

describe('the screen of a new container', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    jest.restoreAllMocks();
  });

  it('keeps the order of the rows, focuses a new one and does not send an empty one', async () => {
    const { screen, click, named, rows, sent } = await render();
    await named();
    await click('.add-variable');
    expect(rows('variables')[0].contains(document.activeElement)).toBe(true);
    await click('.add-variable');
    await click('.add-variable');
    expect(rows('variables')[2].contains(document.activeElement)).toBe(true);
    screen.variables()[0].name.setValue('url');
    screen.variables()[2].name.setValue('NODE_ENV');
    screen.variables()[2].value.setValue('production');
    await click('.create');
    expect(sent()[0].params).toEqual({
      image: 'ghost:6',
      name: 'magazine',
      variables: [
        { name: 'url', value: '' },
        { name: 'NODE_ENV', value: 'production' },
      ],
      secrets: [],
      volumes: [],
      restart: 'always',
    });
  });

  it('removes a row and refuses a value without a name at its row', async () => {
    const { screen, click, named, rows, sent } = await render();
    await named();
    await click('.add-secret');
    await click('.add-secret');
    screen.secrets()[0].name.setValue('gone');
    screen.secrets()[1].value.setValue('hush');
    await click('[data-field="secrets"] .remove');
    expect(rows('secrets')).toHaveLength(1);
    await click('.create');
    expect(sent()).toHaveLength(0);
    expect(rows('secrets')[0].querySelector('[data-invalid]')?.textContent).toContain(
      'containers.container.new.error.nameless',
    );
  });

  it('holds variables and secrets to the limit together without dropping a pasted line', async () => {
    const { fixture, element, screen, click, rows } = await render();
    await click('.add-secret');
    await click('.add-variable');
    const lines = (count: number) =>
      Array.from({ length: count }, (_, at) => `N${at}=1`).join('\n');
    await paste(fixture, rows('variables')[0].querySelector('.key input'), lines(ROWS_MAX));
    expect(screen.variables()).toHaveLength(1);
    expect(element.querySelector('[data-field="variables"]')?.textContent).toContain(
      TOO_MANY_ERROR,
    );
    await paste(fixture, rows('variables')[0].querySelector('.key input'), lines(ROWS_MAX - 1));
    expect(screen.variables()).toHaveLength(ROWS_MAX - 1);
    expect(element.querySelector<HTMLButtonElement>('.add-secret')?.disabled).toBe(true);
  }, 30_000);

  it('hides a secret, keeps the browser from storing it and shows one row at a time', async () => {
    const { click, rows } = await render();
    await click('.add-secret');
    await click('.add-secret');
    const inputs = () =>
      rows('secrets').map((row) => row.querySelector<HTMLInputElement>('phx-password input'));
    expect(inputs().map((input) => input?.type)).toEqual(['password', 'password']);
    expect(inputs().map((input) => input?.getAttribute('autocomplete'))).toEqual([
      'new-password',
      'new-password',
    ]);
    await click('[data-field="secrets"] [data-row] phx-password button');
    expect(inputs().map((input) => input?.type)).toEqual(['text', 'password']);
  });

  it('spreads pasted lines over the rows of variables and of secrets', async () => {
    const { fixture, screen, click, rows } = await render();
    await click('.add-variable');
    await paste(
      fixture,
      rows('variables')[0].querySelector('.key input'),
      '# mail\r\n\r\nurl="https://magazine.example.com"\nTOKEN=a=b\nEMPTY=\n',
    );
    expect(screen.variables().map((row) => [row.name.value, row.value.value])).toEqual([
      ['url', 'https://magazine.example.com'],
      ['TOKEN', 'a=b'],
      ['EMPTY', ''],
    ]);
    await click('.add-secret');
    await paste(fixture, rows('secrets')[0].querySelector('.key input'), "A='1'\nB=2");
    expect(screen.secrets().map((row) => [row.name.value, row.value.value])).toEqual([
      ['A', '1'],
      ['B', '2'],
    ]);
    expect(pastedPairs('A=1')).toBeNull();
  });

  it('offers the volumes there are and a typed one, and names what appears on the server', async () => {
    const { fixture, screen, click, named, sent, strip } = await render();
    expect(strip()).toBe('');
    await named();
    await click('.add-volume');
    screen.typed.set('magazine-cache');
    expect(
      screen
        .volumes()[0]
        .options()
        .map((option) => option.value),
    ).toEqual(['magazine-content', 'shop-uploads', 'magazine-cache']);
    screen.volumes()[0].name.setValue('magazine-cache');
    screen.volumes()[0].target.setValue('/var/cache');
    screen.volumes()[0].readOnly.setValue(true);
    await settle(fixture);
    expect(strip()).toContain('containers.container.new.item.container');
    expect(strip()).toContain('containers.container.new.item.volume');
    expect(strip()).toContain('containers.container.new.item.network');

    screen.volumes()[0].name.setValue('shop-uploads');
    screen.network.setValue(NETWORK_CHOICES.data[0].value);
    await settle(fixture);
    expect(strip()).not.toContain('containers.container.new.item.volume');
    expect(strip()).not.toContain('containers.container.new.item.network');
    await click('.create');
    expect(sent()[0].params).toMatchObject({
      network: NETWORK_CHOICES.data[0].value,
      volumes: [{ name: 'shop-uploads', target: '/var/cache', readOnly: true }],
    });
  });

  it('stays usable when the lists are refused', async () => {
    const { element, screen, click, named, sent } = await render({
      [VOLUME_LIST]: failed(FORBIDDEN),
      [NETWORK_OPTIONS]: failed(FORBIDDEN),
    });
    await named();
    await click('.add-volume');
    expect(element.querySelector('[data-field="volumes"] phx-select')).toBeNull();
    expect(element.querySelectorAll('.unlisted')).toHaveLength(2);
    screen.volumes()[0].name.setValue('data');
    screen.volumes()[0].target.setValue('/data');
    await click('.create');
    expect(sent()).toHaveLength(1);
  });

  it('puts the refusals of the server at their rows, opens the section and focuses the first', async () => {
    const { screen, click, named, rows } = await render({
      [CONTAINER_CREATE]: failed({
        code: 'validation',
        key: 'containers.container.error.repeated',
        params: { name: 'A' },
        fields: [{ path: 'variables[1].name' }, { path: 'volumes[0].target' }],
      }),
    });
    await named();
    for (let at = 0; at < 3; at++) {
      await click('.add-variable');
    }
    screen.variables()[0].name.setValue('A');
    screen.variables()[2].name.setValue('A');
    await click('.add-volume');
    screen.volumes()[0].name.setValue('data');
    screen.volumes()[0].target.setValue('/data');
    screen.setOpen('settings', false);
    await click('.create');

    expect(screen.isOpen('settings')).toBe(true);
    expect(screen.errorOf(screen.variables()[2].name)).toBe('containers.container.error.repeated');
    expect(screen.errorOf(screen.variables()[1].name)).toBeNull();
    expect(screen.errorOf(screen.volumes()[0].target)).not.toBeNull();
    expect(rows('variables')[2].contains(document.activeElement)).toBe(true);

    screen.variables()[2].name.setValue('B');
    expect(screen.errorOf(screen.variables()[2].name)).toBeNull();
  });

  it('sends once, repeats a lost request only when asked and under the same key', async () => {
    const { client, fixture, screen, click, named, sent, leave } = await render();
    client.holding = true;
    await named();
    await click('.create');
    await click('.create');
    void screen.create();
    expect(sent()).toHaveLength(1);

    client.held[0].error(new Error('gone'));
    await settle(fixture);
    expect(sent()).toHaveLength(1);
    expect(screen.general().map((finding) => finding.key)).toEqual(['keel.error.unavailable']);
    expect(leave).not.toHaveBeenCalled();

    await click('.create');
    expect(sent()).toHaveLength(2);
    expect(sent()[1].options?.idempotencyKey).toBe(sent()[0].options?.idempotencyKey);
  });

  it('forgets what was typed and goes to the list once the server accepts', async () => {
    const { screen, click, named, follow, leave } = await render();
    await named();
    await click('.add-secret');
    const [row] = screen.secrets();
    row.name.setValue('mail__auth__pass');
    row.value.setValue('hush');
    await click('.create');
    expect(leave).toHaveBeenCalledTimes(1);
    expect(follow).toHaveBeenCalledWith(ACCEPTED, expect.anything());
    expect(screen.secrets()).toEqual([]);
    expect(row.value.value).toBe('');
    expect(screen.image.value).toBe('');
  });

  it('asks before leaving a filled form and only then', async () => {
    const empty = await render();
    await empty.click('.cancel');
    expect(empty.confirm).not.toHaveBeenCalled();
    expect(empty.leave).toHaveBeenCalledTimes(1);

    TestBed.resetTestingModule();
    const filled = await render();
    filled.confirm.mockResolvedValue(false);
    await filled.named();
    await filled.click('.cancel');
    expect(filled.confirm).toHaveBeenCalledTimes(1);
    expect(filled.leave).not.toHaveBeenCalled();
    expect(filled.screen.name.value).toBe('magazine');

    filled.confirm.mockResolvedValue(true);
    await filled.click('.cancel');
    expect(filled.leave).toHaveBeenCalledTimes(1);
  });
});
