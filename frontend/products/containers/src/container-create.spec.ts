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
  FILES_MAX,
  FILE_BYTES_MAX,
  FILE_LARGE_ERROR,
  FILE_NAME_ERROR,
  FILE_TOTAL_ERROR,
  NAME_ERROR,
  NETWORK_OPTIONS,
  ROWS_MAX,
  SERVER_DEFAULTS,
  SERVER_OPTIONS,
  TARGET_ERROR,
  TOO_MANY_ERROR,
  VOLUME_LIST,
} from './container-create/create';
import { ContainersCreateComponent } from './container-create/create.component';
import {
  ACCEPTED,
  FAR_NETWORK_CHOICES,
  FORBIDDEN,
  NETWORK_CHOICES,
  ONE_SERVER,
  SERVER_CHOICES,
  SEVERAL_SERVERS,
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
  holding: string | null = null;

  override call<T = unknown>(
    func: string,
    params: unknown = {},
    options: CallOptions = {},
  ): Observable<Envelope<T>> {
    if (func !== this.holding) {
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

async function render(
  answers: Record<string, Envelope | Envelope[]> = {},
  holding: string | null = null,
) {
  const client = new HeldClient({
    answers: {
      [VOLUME_LIST]: ok(VOLUME_PAGE),
      [NETWORK_OPTIONS]: ok(NETWORK_CHOICES),
      [CONTAINER_CREATE]: ok(ACCEPTED),
      [SERVER_DEFAULTS]: ok(ONE_SERVER),
      ...answers,
    },
  });
  client.holding = holding;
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

async function leavePath(
  fixture: ComponentFixture<ContainersCreateComponent>,
  row: HTMLElement,
  at: number,
  path: string,
): Promise<void> {
  fixture.componentInstance.files()[at].target.setValue(path);
  row.querySelector('.held input')?.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
  await settle(fixture);
}

async function paste(
  fixture: ComponentFixture<unknown>,
  target: Element | null | undefined,
  text: string,
): Promise<Event> {
  if (!target) {
    throw new Error('nothing to paste into');
  }
  const event = new Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'clipboardData', { value: { getData: () => text } });
  target.dispatchEvent(event);
  await settle(fixture);
  return event;
}

const PEM = '-----BEGIN CERTIFICATE-----\nMIIEvQIBADANBg\nabc==\n-----END CERTIFICATE-----\n';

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
      files: [],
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
    await paste(fixture, rows('secrets')[0].querySelector('.key input'), 'export API_KEY=abc');
    expect(screen.secrets().map((row) => [row.name.value, row.value.value])).toEqual([
      ['API_KEY', 'abc'],
    ]);
  });

  it('takes a quoted value of several lines as one and keeps it hidden in a secret', async () => {
    const { fixture, screen, click, rows } = await render();
    await click('.add-secret');
    await paste(
      fixture,
      rows('secrets')[0].querySelector('.key input'),
      `KEY="${PEM.replace(/\n/g, '\r\n')}"\r\nB='2'`,
    );
    expect(screen.secrets().map((row) => [row.name.value, row.value.value])).toEqual([
      ['KEY', PEM],
      ['B', '2'],
    ]);
    const held = () => rows('secrets')[0].querySelector<HTMLElement>('.held');
    expect(held()?.querySelector('input, textarea')).toBeNull();
    expect(held()?.textContent).toContain('containers.container.new.several_lines');
    await click('[data-field="secrets"] .reveal');
    expect(held()?.querySelector('textarea')?.value).toBe(PEM);
    await click('[data-field="secrets"] .reveal');
    expect(held()?.querySelector('textarea')).toBeNull();
  });

  it('keeps the line breaks of a value pasted into its own field', async () => {
    const { fixture, screen, click, named, rows, sent } = await render();
    await named();
    await click('.add-variable');
    await click('.add-secret');
    const field = (list: string) => rows(list)[0].querySelector('.held input');
    const single = await paste(fixture, field('variables'), 'one line\n');
    expect(single.defaultPrevented).toBe(false);
    await paste(fixture, field('variables'), PEM);
    await paste(fixture, field('secrets'), PEM);
    screen.variables()[0].name.setValue('CA');
    screen.secrets()[0].name.setValue('KEY');
    await settle(fixture);
    expect(rows('variables')[0].querySelector('textarea')?.value).toBe(PEM);
    expect(rows('secrets')[0].querySelector('.concealed')).not.toBeNull();
    await click('.create');
    expect(sent()[0].params).toMatchObject({
      variables: [{ name: 'CA', value: PEM }],
      secrets: [{ name: 'KEY', value: PEM }],
    });
  });

  it('never lets a piece of a secret leave as a name', async () => {
    const { fixture, screen, click, named, rows, sent } = await render();
    await named();
    await click('.add-secret');
    const name = () => rows('secrets')[0].querySelector('.key input');
    for (const text of [
      PEM,
      'KEY="-----BEGIN CERTIFICATE-----\nMIIEvQIBADANBg',
      'A=1\nbad name=2',
      `KEY=${PEM}`,
      'c2VjcmV0==',
    ]) {
      const event = await paste(fixture, name(), text);
      expect(event.defaultPrevented).toBe(true);
      expect(screen.secrets()).toHaveLength(1);
      expect(screen.secrets()[0].name.value).toBe('');
      expect(screen.errorOf(screen.secrets()[0].name)).toBe('containers.container.new.error.paste');
    }
    screen.secrets()[0].name.setValue('TOKEN=hush');
    await click('.create');
    expect(sent()).toHaveLength(0);
    expect(screen.errorOf(screen.secrets()[0].name)).toBe(NAME_ERROR);
  });

  it('moves the focus to the next row or to the button that adds one after a removal', async () => {
    const { element, click, rows } = await render();
    for (let at = 0; at < 2; at++) {
      await click('.add-variable');
    }
    await click('[data-field="variables"] .remove');
    expect(rows('variables')[0].contains(document.activeElement)).toBe(true);
    await click('[data-field="variables"] .remove');
    expect(document.activeElement).toBe(element.querySelector('.add-variable'));
  });

  it('suggests the volumes there are without taking one over a typed new name', async () => {
    const { fixture, element, screen, click, named, rows, sent, strip } = await render();
    expect(strip()).toBe('');
    await named();
    await click('.add-volume');
    const input = rows('volumes')[0].querySelector<HTMLInputElement>('.key input');
    const list = element.querySelector('[data-field="volumes"] datalist');
    expect(input?.getAttribute('list')).toBe(list?.id);
    expect([...(list?.querySelectorAll('option') ?? [])].map((option) => option.value)).toEqual([
      'magazine-content',
      'shop-uploads',
    ]);
    if (input) {
      input.value = 'magazine';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    }
    screen.volumes()[0].target.setValue('/var/cache');
    screen.volumes()[0].readOnly.setValue(true);
    await settle(fixture);
    expect(screen.volumes()[0].name.value).toBe('magazine');
    expect(strip()).toContain('containers.container.new.item.container');
    expect(strip()).toContain('containers.container.new.item.volume');
    expect(strip()).toContain('containers.container.new.item.network');
    expect(element.querySelector('.appears')?.getAttribute('role')).toBeNull();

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
    expect(element.querySelectorAll('[data-field="volumes"] datalist option')).toHaveLength(0);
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
    client.holding = CONTAINER_CREATE;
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
    const success = jest.spyOn(TestBed.inject(PhxToastService), 'success');
    await named();
    await click('.add-secret');
    const [row] = screen.secrets();
    row.name.setValue('mail__auth__pass');
    row.value.setValue('hush');
    await click('.create');
    expect(leave).toHaveBeenCalledTimes(1);
    expect(follow).toHaveBeenCalledWith(ACCEPTED, {
      title: expect.stringMatching(/: magazine$/),
      func: CONTAINER_CREATE,
    });
    expect(success).not.toHaveBeenCalled();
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

  it('holds unsaved input until the server accepts the container', async () => {
    const { screen, click, named, leave } = await render();
    expect(screen.unsaved()).toBe(false);

    await named();
    expect(screen.unsaved()).toBe(true);
    const unload = new Event('beforeunload', { cancelable: true });
    window.dispatchEvent(unload);
    expect(unload.defaultPrevented).toBe(true);

    await click('.create');
    expect(leave).toHaveBeenCalledTimes(1);
    expect(screen.unsaved()).toBe(false);
  });

  it('sends an open and a secret file and takes a name from the path only when none is typed', async () => {
    const { fixture, screen, click, named, rows, sent } = await render();
    await named();
    await click('.add-file');
    expect(rows('files')[0].contains(document.activeElement)).toBe(true);
    await click('.add-file');
    const [open, secret] = screen.files();
    await leavePath(fixture, rows('files')[0], 0, '/etc/app/my file');
    expect(open.name.value).toBe('');
    await leavePath(fixture, rows('files')[0], 0, '/etc/app/app.conf');
    expect(open.name.value).toBe('app.conf');
    open.content.setValue('listen = 8080\n');
    secret.name.setValue('key');
    secret.secret.setValue(true);
    secret.content.setValue('hush');
    await leavePath(fixture, rows('files')[1], 1, '/etc/app/signing.key');
    await click('.create');
    expect(sent()[0].params).toMatchObject({
      files: [
        {
          name: 'app.conf',
          target: '/etc/app/app.conf',
          secret: false,
          content: 'listen = 8080\n',
        },
        { name: 'key', target: '/etc/app/signing.key', secret: true, content: 'hush' },
      ],
    });
  });

  it('puts the refusal of a file at its field past a row that was not sent', async () => {
    const { screen, click, named, rows } = await render({
      [CONTAINER_CREATE]: failed({
        code: 'validation',
        key: TARGET_ERROR,
        fields: [{ path: 'files[1].target' }],
      }),
    });
    await named();
    for (let at = 0; at < 3; at++) {
      await click('.add-file');
    }
    const [first, , last] = screen.files();
    first.name.setValue('a');
    first.target.setValue('/a');
    last.name.setValue('b');
    last.target.setValue('/a');
    await click('.create');
    expect(screen.errorOf(last.target)).toBe(TARGET_ERROR);
    expect(screen.errorOf(first.target)).toBeNull();
    expect(rows('files')[2].contains(document.activeElement)).toBe(true);
  });

  it('does not send a file without a name, a path or over 256 KiB of UTF-8', async () => {
    const { screen, click, named, sent } = await render();
    await named();
    await click('.add-file');
    const [row] = screen.files();
    row.content.setValue('ü'.repeat(FILE_BYTES_MAX / 2 + 1));
    await click('.create');
    expect(sent()).toHaveLength(0);
    expect(screen.errorOf(row.name)).toBe(FILE_NAME_ERROR);
    expect(screen.errorOf(row.target)).toBe(TARGET_ERROR);
    expect(screen.errorOf(row.content)).toBe(FILE_LARGE_ERROR);

    row.name.setValue('big');
    row.target.setValue('/big');
    row.content.setValue('ü'.repeat(FILE_BYTES_MAX / 2));
    await click('.create');
    expect(sent()).toHaveLength(1);
  });

  it('holds all files and variables together to what can be sent at once', async () => {
    const { screen, click, named, sent } = await render();
    await named();
    for (let at = 0; at < 4; at++) {
      await click('.add-file');
      const row = screen.files()[at];
      row.name.setValue(`part-${at}`);
      row.target.setValue(`/part-${at}`);
      row.content.setValue('a'.repeat(200 * 1024));
    }
    await click('.create');
    expect(sent()).toHaveLength(0);
    expect(screen.errorOf('files')).toBe(FILE_TOTAL_ERROR);

    await click('[data-field="files"] .remove');
    await click('.create');
    expect(sent()).toHaveLength(1);
  });

  it('stops adding files at the limit', async () => {
    const { fixture, element, screen } = await render();
    for (let at = 0; at <= FILES_MAX; at++) {
      screen.addFile();
    }
    await settle(fixture);
    expect(screen.files()).toHaveLength(FILES_MAX);
    expect(element.querySelector<HTMLButtonElement>('.add-file')?.disabled).toBe(true);
  }, 30_000);

  it('has no field of a server and sends none with one server or a refused question', async () => {
    for (const answer of [ok(ONE_SERVER), failed(FORBIDDEN)]) {
      TestBed.resetTestingModule();
      const { client, element, screen, click, named, sent } = await render({
        [SERVER_DEFAULTS]: answer,
      });
      expect(element.querySelector('[data-field="server"]')).toBeNull();
      expect(element.textContent).toContain('containers.container.new.port_local');
      expect(client.callsOf(VOLUME_LIST).map((call) => call.params)).toEqual([
        expect.not.objectContaining({ filters: expect.anything() }),
      ]);
      expect(screen.unsaved()).toBe(false);
      await named();
      await click('.create');
      expect(sent()[0].params).not.toHaveProperty('server');
    }
  });

  it('asks for a server first when there are several and reads its lists anew', async () => {
    const { client, fixture, element, screen, click, named, sent } = await render({
      [SERVER_DEFAULTS]: ok(SEVERAL_SERVERS),
      [SERVER_OPTIONS]: ok(SERVER_CHOICES),
    });
    const fields = [...element.querySelectorAll('[data-field]')];
    expect(fields[0].getAttribute('data-field')).toBe('server');
    expect(screen.server.value).toBe('S1');
    expect(screen.unsaved()).toBe(false);
    expect(client.callsOf(VOLUME_LIST).at(-1)?.params).toMatchObject({
      filters: [{ key: 'serverId', value: 'S1' }],
    });
    expect(element.textContent).toContain('containers.container.new.port_local');

    screen.network.setValue(NETWORK_CHOICES.data[0].value);
    screen.server.setValue('S2');
    await settle(fixture);
    expect(screen.network.value).toBe('');
    expect(client.callsOf(NETWORK_OPTIONS).at(-1)?.params).toMatchObject({
      scope: { server: 'S2' },
    });
    expect(client.callsOf(VOLUME_LIST).at(-1)?.params).toMatchObject({
      filters: [{ key: 'serverId', value: 'S2' }],
    });
    expect(element.textContent).toContain('containers.container.new.port_panel');
    expect(element.textContent).not.toContain('containers.container.new.port_local');

    await named();
    await click('.create');
    expect(sent()[0].params).toMatchObject({ server: 'S2' });
  });

  it('keeps the networks of the chosen server when those of the former one come late', async () => {
    const { client, fixture, screen } = await render({
      [SERVER_DEFAULTS]: ok(SEVERAL_SERVERS),
      [SERVER_OPTIONS]: ok(SERVER_CHOICES),
    });
    client.holding = NETWORK_OPTIONS;
    screen.server.setValue('S2');
    screen.server.setValue('S1');
    client.held[1].next(ok(NETWORK_CHOICES));
    client.held[0].next(ok(FAR_NETWORK_CHOICES));
    await settle(fixture);
    expect(screen.networkOptions().map((option) => option.label)).toEqual([
      'containers.container.new.own_network',
      'backend',
      'shop',
    ]);
  });

  it('counts another server as unsaved and returns to the one of the panel', async () => {
    const { client, fixture, element, screen, click } = await render({
      [SERVER_DEFAULTS]: ok(SEVERAL_SERVERS),
      [SERVER_OPTIONS]: ok(SERVER_CHOICES),
    });
    const listed = () => client.callsOf(NETWORK_OPTIONS).at(-1)?.params;
    screen.server.setValue('S2');
    await settle(fixture);
    expect(screen.unsaved()).toBe(true);
    screen.server.setValue('S1');
    await settle(fixture);
    expect(screen.unsaved()).toBe(false);
    expect(element.textContent).toContain('containers.container.new.port_local');

    screen.server.setValue('S2');
    await click('.cancel');
    expect(screen.server.value).toBe('S1');
    expect(screen.unsaved()).toBe(false);
    expect(listed()).toMatchObject({ scope: { server: 'S1' } });
    expect(client.callsOf(VOLUME_LIST).at(-1)?.params).toMatchObject({
      filters: [{ key: 'serverId', value: 'S1' }],
    });
  });

  it('keeps the volumes of the chosen server when those of the former one come late', async () => {
    const { client, fixture, screen } = await render({
      [SERVER_DEFAULTS]: ok(SEVERAL_SERVERS),
      [SERVER_OPTIONS]: ok(SERVER_CHOICES),
    });
    client.holding = VOLUME_LIST;
    screen.server.setValue('S2');
    screen.server.setValue('S1');
    client.held[1].next(ok(VOLUME_PAGE));
    client.held[0].next(ok({ data: [{ id: 'v9', name: 'edge-cache' }], total: 1 }));
    await settle(fixture);
    expect(screen.knownVolumes()).toEqual(['magazine-content', 'shop-uploads']);
  });

  it('keeps a chosen network when the question of the servers is answered late', async () => {
    const { client, fixture, screen } = await render(
      { [SERVER_OPTIONS]: ok(SERVER_CHOICES) },
      SERVER_DEFAULTS,
    );
    screen.network.setValue(NETWORK_CHOICES.data[0].value);
    client.held[0].next(ok(SEVERAL_SERVERS));
    await settle(fixture);
    expect(screen.server.value).toBe('S1');
    expect(screen.network.value).toBe(NETWORK_CHOICES.data[0].value);
  });

  it('drops what the former server refused once another one is chosen', async () => {
    const { fixture, screen, click, named } = await render({
      [SERVER_DEFAULTS]: ok(SEVERAL_SERVERS),
      [SERVER_OPTIONS]: ok(SERVER_CHOICES),
      [CONTAINER_CREATE]: failed({
        code: 'conflict',
        key: 'containers.publication.error.port_taken',
        fields: [{ path: 'serverPort' }, { path: 'name' }],
      }),
    });
    await named();
    screen.port.setValue(2368);
    await click('.create');
    expect(screen.errorOf(screen.serverPort)).not.toBeNull();
    expect(screen.errorOf(screen.name)).not.toBeNull();

    screen.server.setValue('S2');
    await settle(fixture);
    expect(screen.errorOf(screen.serverPort)).toBeNull();
    expect(screen.errorOf(screen.name)).toBeNull();
  });

  it('puts the refusal of the server at its field', async () => {
    const { screen, click, named } = await render({
      [SERVER_DEFAULTS]: ok(SEVERAL_SERVERS),
      [SERVER_OPTIONS]: ok(SERVER_CHOICES),
      [CONTAINER_CREATE]: failed({
        code: 'validation',
        key: 'containers.container.error.server',
        fields: [{ path: 'server' }],
      }),
    });
    await named();
    await click('.create');
    expect(screen.errorOf(screen.server)).toBe('containers.container.error.server');
    expect(screen.general()).toEqual([]);
  });

  it('erases the content of the files on leaving', async () => {
    const { screen, click, confirm, leave } = await render();
    await click('.add-file');
    const [row] = screen.files();
    row.content.setValue('hush');
    await click('.cancel');
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(leave).toHaveBeenCalledTimes(1);
    expect(row.content.value).toBe('');
    expect(screen.files()).toEqual([]);
  });
});
