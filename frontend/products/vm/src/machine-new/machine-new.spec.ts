import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { By } from '@angular/platform-browser';
import { provideRouter } from '@angular/router';
import { provideKeelVm } from '@globalart/keel-vm';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import { RECOMPUTE_DEBOUNCE_MS } from '@globalart/keel/forms';
import type { Envelope } from '@globalart/keel/meta';
import { KeelNavigation, KeelScreenComponent } from '@globalart/keel/renderer';
import { KeelMockClient, fixturesOf, readDump } from '@globalart/keel/testing';
import { PhxModalService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { NEVER, Subject, map, type Observable } from 'rxjs';
import {
  NO_ADDRESS,
  addressOptions,
  decodeAddress,
  patchOf,
  placeErrors,
  type FormAnswer,
  type MachineDraft,
} from './machine-new';
import { MachineNewComponent } from './machine-new.component';

type BootAnswer = ReturnType<KeelMockClient['boot']> extends Observable<infer A> ? A : never;

const DUMP = resolve(__dirname, '../../../../../contracts/dump');
const CREATE = 'vm.machine.create';
const FORM = 'vm.machine.form';
const DEBIAN = '01J9ZX0000000000000000DEB1';
const UBUNTU = '01J9ZX0000000000000000UBN1';
const NETWORK = '01J9ZX0000000000000000NET1';
const POOL4 = '01J9ZX00000000000000000P41';
const POOL6 = '01J9ZX00000000000000000P61';
const MACHINE = '01J9ZX0000000000000000VM01';
const NODE = '01J9ZX0000000000000000ND01';
const STORAGE = '01J9ZX0000000000000000ST01';

const ANSWER: FormAnswer = {
  options: { network: [{ value: NETWORK, label: 'public' }] },
  limits: {
    machines: { max: 5, free: 2 },
    vcpu: { max: 16, free: 7 },
    memory: { max: 32768, free: 6144 },
  },
  pools: [
    { id: POOL4, subnet: '203.0.113.0/24', next: '203.0.113.25', reserved: ['203.0.113.9'] },
    { id: POOL6, subnet: '2001:db8:10::/64', reserved: [] },
  ],
  image: { id: DEBIAN, minDiskMib: 4096, login: 'debian' },
};

const FILLED: FormAnswer = {
  ...ANSWER,
  values: { pool4: POOL4, ip4: null, pool6: POOL6, ip6: null },
};

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-vm' } };
}

function refusal(key: string, path: string, params?: Record<string, unknown>): Envelope {
  const fields = path === '' ? [] : [{ path }];
  return { ok: false, error: { code: 'conflict', key, params, fields } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 2; round++) {
    await fixture.whenStable();
    await new Promise((done) => setTimeout(done, RECOMPUTE_DEBOUNCE_MS + 20));
    fixture.detectChanges();
  }
}

function holdNetworkForm(held: Observable<Envelope>) {
  return (client: KeelMockClient): void => {
    const call = client.call.bind(client);
    let forms = 0;
    jest
      .spyOn(client, 'call')
      .mockImplementation(((...args: Parameters<typeof call>) =>
        args[0] === FORM && ++forms === 2 ? held : call(...args)) as typeof call);
  };
}

function holdCreation(held: Observable<Envelope>) {
  return (client: KeelMockClient): void => {
    const call = client.call.bind(client);
    jest
      .spyOn(client, 'call')
      .mockImplementation(((...args: Parameters<typeof call>) =>
        args[0] === CREATE ? held : call(...args)) as typeof call);
  };
}

function inZone(tz: string) {
  return (client: KeelMockClient): void => {
    const boot = client.boot.bind(client);
    const moved = map((answer: BootAnswer) => {
      const person = answer?.body.principal;
      return answer && person
        ? { ...answer, body: { ...answer.body, principal: { ...person, tz } } }
        : answer;
    });
    jest.spyOn(client, 'boot').mockImplementation(() => boot().pipe(moved));
  };
}

async function render(
  created: Envelope,
  prepare?: (client: KeelMockClient) => void,
  forms: Envelope[] = [ok(ANSWER), ok(FILLED), ok(ANSWER)],
  role: 'admin' | 'user' = 'user',
) {
  const client = new KeelMockClient({
    ...fixturesOf(readDump(DUMP, role)),
    answers: {
      [FORM]: forms,
      'vm.machine.image.options': ok({
        data: [
          { value: DEBIAN, label: 'Debian 13', hint: 'x86_64' },
          { value: UBUNTU, label: 'Ubuntu 26.04', hint: 'x86_64' },
        ],
        more: false,
      }),
      'vm.image.list': ok({
        data: [
          { id: DEBIAN, family: 'debian', version: '2027-01-02' },
          { id: UBUNTU, family: 'ubuntu', version: '2027-01-02' },
        ],
        total: 2,
      }),
      [CREATE]: created,
      'vm.node.get': ok({ name: 'node-1', threads: 32 }),
      'vm.network.get': ok({ bridge: 'br0' }),
    },
  });
  prepare?.(client);
  TestBed.configureTestingModule({
    imports: [KeelScreenComponent],
    providers: [
      providePhoenixIcons(),
      provideKeelVm(),
      provideRouter([{ path: 'f/:func', children: [] }]),
      { provide: KeelClient, useValue: client },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelScreenComponent);
  fixture.componentRef.setInput('func', CREATE);
  fixture.componentRef.setInput('params', {});
  fixture.detectChanges();
  await settle(fixture);
  const element = fixture.nativeElement as HTMLElement;
  const find = <T extends HTMLElement = HTMLElement>(selector: string): T | null =>
    element.querySelector<T>(selector);
  const enter = (field: string, value: string): void => {
    const input = find<HTMLInputElement>(
      `[data-field="${field}"] input, [data-field="${field}"] textarea`,
    );
    if (input === null) {
      throw new Error(`${field} is not on the page`);
    }
    input.value = value;
    input.dispatchEvent(new Event('input'));
    input.dispatchEvent(new Event('blur'));
  };
  const type = async (field: string, value: string): Promise<void> => {
    enter(field, value);
    await settle(fixture);
  };
  const create = async (): Promise<void> => {
    find('button.save')?.click();
    await settle(fixture);
  };
  const i18n = TestBed.inject(KeelI18n);
  return { fixture, client, element, find, enter, type, create, i18n };
}

describe('the screen of a new machine', () => {
  afterEach(() => {
    TestBed.inject(PhxModalService).closeAll();
    TestBed.resetTestingModule();
  });

  it('offers the images as cards, takes the only network, sends no secret to the form and shows the password once', async () => {
    const page = await render(ok({ id: MACHINE, login: 'debian', password: 'shown-once' }));
    const replace = jest.spyOn(TestBed.inject(KeelNavigation), 'replace').mockResolvedValue(true);
    const radios = [...page.element.querySelectorAll<HTMLInputElement>('input[type="radio"]')];
    expect(radios.map((radio) => radio.checked)).toEqual([true, false]);
    expect(page.find('[data-field="node"]')).toBeNull();
    expect(page.find('[data-field="account"]')).toBeNull();
    await page.type('name', 'web-02');
    await page.type('keys', 'ssh-ed25519 AAAA alice@acme');
    const forms = page.client.callsOf(FORM).map((call) => call.params);
    expect(forms.at(1)).toEqual({
      changed: 'network',
      values: expect.objectContaining({ network: NETWORK, memoryMib: 4096, diskMib: 40960 }),
    });
    expect(JSON.stringify(forms)).not.toContain('ssh-ed25519');
    await page.create();
    await page.create();
    expect(page.client.callsOf(CREATE).map((call) => call.params)).toEqual([
      {
        source: { kind: 'image', image: DEBIAN },
        name: 'web-02',
        vcpu: 2,
        memoryMib: 4096,
        diskMib: 40960,
        network: NETWORK,
        pool4: POOL4,
        ip4: null,
        pool6: POOL6,
        ip6: null,
        keys: 'ssh-ed25519 AAAA alice@acme',
        password: true,
        sshPassword: null,
        userData: null,
        start: true,
      },
    ]);
    const dialog = document.body.querySelector('vm-machine-password');
    expect(dialog?.textContent).toContain('shown-once');
    expect(replace).not.toHaveBeenCalled();
    dialog?.querySelector('button[phxbutton="primary"]')?.dispatchEvent(new Event('click'));
    await settle(page.fixture);
    expect(replace).toHaveBeenCalledWith({ screen: 'vm.machine.get', params: { id: MACHINE } });
  });

  it('names the system by the image and not by the day it was downloaded', async () => {
    const page = await render(ok({}));
    const titles = [...page.element.querySelectorAll('.image__title')].map((title) =>
      title.textContent?.trim(),
    );
    expect(titles).toEqual(['Debian 13', 'Ubuntu 26.04']);
    expect(page.find('aside')?.textContent).toContain('Debian 13');
    const size = page.i18n.t('vm.machine.unit.gib', { number: '4' });
    expect(page.find('[data-hint="diskGib"]')?.textContent).toContain(
      page.i18n.t('vm.machine.new.minDisk', { image: 'Debian 13', size }),
    );
    expect(page.element.textContent).not.toContain('2027-01-02');
  });

  it('tells an administrator what is free on the node that would be taken', async () => {
    const placed: FormAnswer = {
      ...ANSWER,
      options: { ...ANSWER.options, storage: [{ value: STORAGE, label: 'local-nvme' }] },
      nodes: [
        {
          id: NODE,
          name: 'node-1',
          freeMemoryMib: 48127,
          storages: [{ id: STORAGE, freeMib: 1536 * 1024 }],
        },
      ],
      place: { node: NODE, storage: STORAGE },
    };
    const page = await render(ok({}), undefined, [ok(placed)], 'admin');
    const size = (unit: string, number: string): string =>
      page.i18n.t(`vm.machine.unit.${unit}`, { number });
    const freeOn = (free: string): string =>
      page.i18n.t('vm.machine.new.freeOn', { node: 'node-1', size: free });
    expect(page.find('[data-hint="memoryGib"]')?.textContent?.trim()).toBe(
      freeOn(size('gib', '46.9')),
    );
    expect(page.find('[data-hint="storage"]')?.textContent?.trim()).toBe(
      freeOn(size('tib', '1.5')),
    );
  });

  it('keeps telling the free memory of the roomiest node when no node would be taken', async () => {
    const unplaced: FormAnswer = {
      ...ANSWER,
      nodes: [
        { id: STORAGE, name: 'node-2', freeMemoryMib: 1024 },
        { id: NODE, name: 'node-1', freeMemoryMib: 48127 },
        { id: MACHINE, name: 'node-3', freeMemoryMib: null },
      ],
      place: null,
    };
    const page = await render(ok({}), undefined, [ok(unplaced)], 'admin');
    const size = page.i18n.t('vm.machine.unit.gib', { number: '46.9' });
    expect(page.find('[data-hint="memoryGib"]')?.textContent?.trim()).toBe(
      page.i18n.t('vm.machine.new.freeOn', { node: 'node-1', size }),
    );
  });

  it('does not create while the addresses of the chosen network are on the way', async () => {
    const page = await render(ok({ id: MACHINE, login: 'debian' }), holdNetworkForm(NEVER));
    await page.type('name', 'web-02');
    expect(page.find<HTMLButtonElement>('button.save')?.disabled).toBe(true);
    await page.create();
    expect(page.client.callsOf(CREATE)).toEqual([]);
  });

  it('drops an answer that arrives while a newer change is waiting', async () => {
    const held = new Subject<Envelope>();
    const page = await render(ok({ id: MACHINE, login: 'debian' }), holdNetworkForm(held));
    expect(held.observed).toBe(true);
    page.enter('vcpu', '3');
    expect(held.observed).toBe(false);
    held.next(ok(FILLED));
    await settle(page.fixture);
    expect(page.client.callsOf(FORM).at(-1)?.params).toEqual(
      expect.objectContaining({ changed: 'network' }),
    );
  });

  it('still asks for the addresses of a network chosen while a refused creation was on its way', async () => {
    const created = new Subject<Envelope>();
    const page = await render(ok(null), holdCreation(created));
    await page.type('name', 'web-02');
    await page.create();
    expect(created.observed).toBe(true);
    const screen = page.fixture.debugElement.query(By.directive(MachineNewComponent));
    const component: MachineNewComponent = screen.componentInstance;
    component['group'].controls.network.setValue('01J9ZX0000000000000000NET2');
    created.next(refusal('vm.machine.error.name_taken', 'name', { name: 'web-02' }));
    await settle(page.fixture);
    expect(page.client.callsOf(FORM).at(-1)?.params).toEqual(
      expect.objectContaining({ changed: 'network' }),
    );
  });

  it('keeps a refusal on its field when the next answer changes that field', async () => {
    const taken = { address: '203.0.113.25' };
    const cleared = { ...ANSWER, values: { pool4: null, ip4: null } };
    const page = await render(refusal('vm.address.error.taken', 'ip4', taken), undefined, [
      ok(ANSWER),
      ok(FILLED),
      ok(cleared),
    ]);
    await page.type('name', 'web-02');
    await page.create();
    expect(page.client.callsOf(FORM)).toHaveLength(3);
    const said = page.i18n.t('vm.address.error.taken', taken);
    expect(page.find('[data-field="address4"]')?.textContent).toContain(said);
  });

  it('keeps a request above the limit from being sent', async () => {
    const page = await render(ok({ id: MACHINE, login: 'debian' }));
    await page.type('name', 'web-02');
    await page.type('vcpu', '8');
    const said = page.i18n.t('vm.machine.error.limit.vcpu', { max: 16, free: 7 });
    expect(page.find('[data-field="vcpu"]')?.textContent).toContain(said);
    await page.create();
    expect(page.client.callsOf(CREATE)).toEqual([]);
  });

  it('says in the time zone of the person when the place of the deleted disks is freed', async () => {
    const until = '2027-01-03T10:00:00Z';
    const limits = { disk: { max: 20480, free: 0, until } };
    const timeZone = 'Pacific/Kiritimati';
    const page = await render(ok({ id: MACHINE, login: 'debian' }), inZone(timeZone), [
      ok({ ...FILLED, limits }),
    ]);
    const format: Intl.DateTimeFormatOptions = { dateStyle: 'medium', timeStyle: 'short' };
    const at = new Date(until);
    const told = new Intl.DateTimeFormat('en', { ...format, timeZone }).format(at);
    expect(told).not.toBe(new Intl.DateTimeFormat('en', format).format(at));
    const said = page.i18n.t('vm.disk.error.trash', { max: 20480, until: told });
    expect(page.find('[data-field="diskGib"]')?.textContent).toContain(said);
    await page.type('name', 'web-02');
    await page.create();
    expect(page.client.callsOf(CREATE)).toEqual([]);
  });

  it('puts a refusal of the server on the field it names', async () => {
    const page = await render(refusal('vm.machine.error.name_taken', 'name', { name: 'web-02' }));
    await page.type('name', 'web-02');
    await page.create();
    const said = page.i18n.t('vm.machine.error.name_taken', { name: 'web-02' });
    expect(page.find('[data-field="name"]')?.textContent).toContain(said);
    await page.type('name', 'web-03');
    expect(page.find('[data-field="name"]')?.textContent).not.toContain(said);
  });
});

describe('the rules of a new machine', () => {
  it('places a refusal without a field by its limit and keeps the rest in the banner', () => {
    const limit = refusal('vm.machine.error.limit.memory', '', { limit: 'vm.memory' });
    const room = refusal('vm.machine.error.no_room', '');
    const gone = refusal('keel.error.not_found', 'network');
    if (limit.ok || room.ok || gone.ok) {
      throw new Error('a refusal was expected');
    }
    expect(Object.keys(placeErrors(limit.error).fields)).toEqual(['memoryGib']);
    expect(placeErrors(room.error).unplaced.map((finding) => finding.key)).toEqual([
      'vm.machine.error.no_room',
    ]);
    expect(Object.keys(placeErrors(gone.error).fields)).toEqual(['network']);
  });

  it('promises the next address of IPv4 alone', () => {
    const words = {
      t: (key: string, params?: Record<string, unknown>) => `${key} ${params?.['ip'] ?? ''}`.trim(),
    };
    expect(addressOptions(words, ANSWER.pools, 4).map((option) => option.label)).toEqual([
      'vm.machine.text.next_address 203.0.113.25',
      '203.0.113.9',
      'vm.machine.new.noAddress',
    ]);
    expect(addressOptions(words, ANSWER.pools, 6).map((option) => option.label)).toEqual([
      'vm.machine.new.firstFree',
      'vm.machine.new.noAddress',
    ]);
    expect(decodeAddress(NO_ADDRESS)).toBeNull();
  });

  it('leaves what was changed while the form answered', () => {
    const sent = { network: NETWORK, address4: null, address6: null } as MachineDraft;
    const held = { ...sent, address4: `ip:${POOL4}:203.0.113.9` };
    expect(patchOf({ network: null, pool4: POOL4, ip4: null }, sent, held)).toEqual({
      network: null,
    });
  });
});
