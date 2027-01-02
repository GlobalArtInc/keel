import { DOCUMENT } from '@angular/common';
import { Injectable, InjectionToken, inject } from '@angular/core';
import { Router } from '@angular/router';
import {
  AUTH_SU,
  KeelClient,
  KeelDescriptors,
  KeelI18n,
  KeelRestart,
  announcesRestart,
  isTaskRef,
  keyedOptions,
} from '@globalart/keel/client';
import {
  defsOf,
  newIdempotencyKey,
  propertiesOf,
  resolveSchema,
  unreachable,
} from '@globalart/keel/forms';
import {
  entityPrefix,
  type Action,
  type ConfirmOption,
  type ConfirmPreview,
  type Descriptor,
  type Envelope,
} from '@globalart/keel/meta';
import {
  PhxConfirmService,
  PhxModalService,
  PhxToastService,
  type PhxConfirmCheckbox,
  type PhxConfirmOptions,
} from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import {
  CONFIRM_COUNT_KEY,
  CONFIRM_MANY_KEY,
  CONFIRM_NAME_KEY,
  CONFIRM_ONE_KEY,
  TARGET_KEY,
  TOO_MANY_KEY,
  describeError,
} from '../messages';
import { KeelDownloads } from '../tasks/download';
import { KeelTasks } from '../tasks/follow';
import { KeelNotices } from '../tasks/notices';
import { KEEL_WORKSPACE } from '../workspace';
import { confirmKeyOf, doneTextOf, filledText, type Facts } from './facts';
import { KeelRefusalComponent, REFUSAL_WIDTH } from './refusal.component';

export const ROW_PLACEHOLDER = '$id';
export const SCREEN_PARAM_PREFIX = '$screen.params.';
const OPTIONAL_MARK = '?';
export const DEFAULT_KEY = 'id';

export type Row = Record<string, unknown>;

export interface ActionRequest {
  descriptor: Descriptor;
  action: Action;
  rows?: readonly Row[];
  screen?: Record<string, unknown>;
  facts?: Facts;
  named?: string | null;
  sent?: () => void;
}

export type ActionOutcome<T = unknown> = Envelope<T> | null;

export type OpenExternal = (url: string) => void;

export const KEEL_OPEN_EXTERNAL = new InjectionToken<OpenExternal>('KEEL_OPEN_EXTERNAL', {
  providedIn: 'root',
  factory: () => {
    const view = inject(DOCUMENT).defaultView;
    return (url: string) => view?.location.assign(url);
  },
});

export type SessionSwitch = () => Promise<void>;

export const KEEL_SESSION_SWITCH = new InjectionToken<SessionSwitch>('KEEL_SESSION_SWITCH');

const ADDRESS = /^https?:\/\//i;
const PREVIEW_ITEMS_SHOWN = 6;

export function isLocalPath(url: string): boolean {
  return url.startsWith('/') && !url.startsWith('//') && !url.includes('\\');
}

function plain(url: string): boolean {
  return [...url].every((char) => {
    const code = char.charCodeAt(0);
    return code > 0x20 && code !== 0x7f;
  });
}

export function targetOf(data: unknown): string | null {
  if (typeof data !== 'object' || data === null) {
    return null;
  }
  const url = (data as { url?: unknown }).url;
  if (typeof url !== 'string' || !plain(url)) {
    return null;
  }
  return isLocalPath(url) || ADDRESS.test(url) ? url : null;
}

export function keyOf(descriptor: Descriptor): string {
  return descriptor.key ?? DEFAULT_KEY;
}

export function labelKeyOf(descriptor: Descriptor, action: Action): string {
  return action.label ?? `${entityPrefix(descriptor.name)}.action.${action.id}`;
}

export function nameOf(request: ActionRequest): string {
  const value = request.named ?? primaryValueOf(request);
  const name = typeof value === 'string' || typeof value === 'number' ? String(value).trim() : '';
  if (name === '') {
    throw new TypeError(`the row of the action ${request.action.id} has no name to type`);
  }
  return name;
}

function primaryValueOf(request: ActionRequest): unknown {
  const rows = request.rows ?? [];
  const column = request.descriptor.ui?.columns?.find((candidate) => candidate.primary === true);
  if (rows.length !== 1 || column === undefined) {
    throw new TypeError(
      `the action ${request.action.id} asks for a name but has no single row and primary column`,
    );
  }
  return rows[0][column.key];
}

export function idsOf(descriptor: Descriptor, rows: readonly Row[]): string[] {
  const key = keyOf(descriptor);
  return rows.map((row) => String(row[key]));
}

export function substitute(
  params: Record<string, unknown>,
  id: string | undefined,
): Record<string, unknown> {
  const body: Record<string, unknown> = {};
  for (const [name, value] of Object.entries(params)) {
    body[name] = value === ROW_PLACEHOLDER && id !== undefined ? id : value;
  }
  return body;
}

export interface TokenScope {
  row?: Row;
  key: string;
  screen: Record<string, unknown>;
}

export function resolveTokens(
  params: Record<string, unknown>,
  scope: TokenScope,
): Record<string, unknown> {
  const body: Record<string, unknown> = {};
  for (const [name, value] of Object.entries(params)) {
    const resolved = tokenValue(value, scope);
    if (resolved !== undefined) {
      body[name] = resolved;
    }
  }
  return body;
}

export function completeParams(
  params: Record<string, unknown>,
  scope: TokenScope,
): Record<string, unknown> | null {
  const resolved = resolveTokens(params, scope);
  const lacking = Object.entries(params).some(
    ([name, value]) => isToken(value) && !isOptional(value) && isBlank(resolved[name]),
  );
  return lacking ? null : resolved;
}

export function isToken(value: unknown): value is string {
  return typeof value === 'string' && value.startsWith('$');
}

function isOptional(token: string): boolean {
  return token.startsWith(SCREEN_PARAM_PREFIX) && token.endsWith(OPTIONAL_MARK);
}

function tokenValue(value: unknown, scope: TokenScope): unknown {
  if (!isToken(value)) {
    return value;
  }
  if (isOptional(value)) {
    const current = scope.screen[value.slice(SCREEN_PARAM_PREFIX.length, -OPTIONAL_MARK.length)];
    return isBlank(current) ? undefined : current;
  }
  if (value.startsWith(SCREEN_PARAM_PREFIX)) {
    const current = scope.screen[value.slice(SCREEN_PARAM_PREFIX.length)];
    return current === null ? undefined : current;
  }
  const field = value === ROW_PLACEHOLDER ? scope.key : value.slice(1);
  const current = scope.row?.[field];
  return current === null ? undefined : current;
}

function isBlank(value: unknown): boolean {
  return value === undefined || value === null || value === '';
}

export function lacksScreenParams(action: Action, screen: Record<string, unknown>): boolean {
  if (!action.function || action.role === 'delete' || action.role === 'group') {
    return false;
  }
  return Object.values(action.params ?? {}).some(
    (value) =>
      typeof value === 'string' &&
      value.startsWith(SCREEN_PARAM_PREFIX) &&
      isBlank(screen[value.slice(SCREEN_PARAM_PREFIX.length)]),
  );
}

export function bodyOf(request: ActionRequest): Record<string, unknown> {
  const rows = request.rows ?? [];
  const role = request.action.role;
  if (role === 'delete' || role === 'group') {
    return { ids: idsOf(request.descriptor, rows) };
  }
  return resolveTokens(request.action.params ?? {}, {
    row: rows[0],
    key: keyOf(request.descriptor),
    screen: request.screen ?? {},
  });
}

export function idsLimitOf(descriptor: Descriptor | null): number {
  const params = descriptor?.params;
  const limit = resolveSchema(propertiesOf(params)['ids'], defsOf(params)).schema['maxItems'];
  return typeof limit === 'number' ? limit : Infinity;
}

function checkboxOf(option: ConfirmOption): PhxConfirmCheckbox {
  const { content } = option;
  return {
    label: option.label,
    ...(option.hint ? { hint: option.hint } : {}),
    whenChecked: {
      text: content.text ?? '',
      items: content.items,
      banner: content.banner || null,
      bannerStatus: content.banner_status ?? 'info',
    },
  };
}

@Injectable({ providedIn: 'root' })
export class KeelActionRunner {
  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly i18n = inject(KeelI18n);
  private readonly confirms = inject(PhxConfirmService);
  private readonly modals = inject(PhxModalService);
  private readonly toasts = inject(PhxToastService);
  private readonly tasks = inject(KeelTasks);
  private readonly notices = inject(KeelNotices);
  private readonly downloads = inject(KeelDownloads);
  private readonly router = inject(Router);
  private readonly restart = inject(KeelRestart);
  private readonly openExternal = inject(KEEL_OPEN_EXTERNAL);
  private readonly switchSession = inject(KEEL_SESSION_SWITCH, { optional: true });
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private preparing = false;

  label(request: ActionRequest): string {
    return this.i18n.t(labelKeyOf(request.descriptor, request.action));
  }

  async run<T = unknown>(request: ActionRequest): Promise<ActionOutcome<T>> {
    const func = request.action.function;
    if (func === null || func === undefined) {
      throw new TypeError(`the action ${request.action.id} names no function`);
    }
    if (lacksScreenParams(request.action, request.screen ?? {})) {
      return null;
    }
    const confirm = request.action.confirm ?? false;
    if (confirm !== false && this.preparing) {
      return null;
    }
    const label = this.label(request);
    const source = typeof confirm === 'object' ? (confirm.from ?? null) : null;
    const role = request.action.role;
    const count = request.rows?.length ?? 0;
    if ((role === 'delete' || role === 'group') && count > 1) {
      const functions = source === null ? [func] : [func, source];
      const limit = await this.idsLimit(request.descriptor, functions, confirm !== false);
      if (this.refusesCount(count, limit, label)) {
        return null;
      }
    }
    let preview: ConfirmPreview | null = null;
    if (source !== null) {
      const answer = await this.preview(source, bodyOf(request));
      if (!answer.ok) {
        this.toasts.danger(describeError(this.i18n, answer.error), { title: label });
        return answer;
      }
      preview = answer.data;
      if (preview.refused === true) {
        this.modals.open(KeelRefusalComponent, {
          title: preview.title ?? label,
          width: REFUSAL_WIDTH,
          data: preview,
        });
        return null;
      }
    }
    const chosen = await this.confirmed(request, label, preview);
    if (chosen === null) {
      return null;
    }
    const body = { ...bodyOf(request), ...chosen };
    if (request.action.role === 'download') {
      await this.downloads.save({ function: func, params: body }, label);
      return null;
    }
    const callee = await this.callee(request.descriptor, func);
    request.sent?.();
    const envelope = await firstValueFrom(
      this.client.call<T>(func, body, keyedOptions(callee, newIdempotencyKey())),
    ).catch((error: unknown): Envelope<T> => ({ ok: false, error: unreachable(error) }));
    if (!envelope.ok) {
      this.toasts.danger(describeError(this.i18n, envelope.error), { title: label });
      return envelope;
    }
    if (isTaskRef(envelope.data)) {
      void this.tasks.follow(envelope.data, { title: this.taskTitle(request, label), func });
      return envelope;
    }
    this.expectRestart(envelope);
    const told = await this.notices.tell(func, envelope.data, label, request.descriptor);
    if (!told) {
      this.tellDone(request, envelope.data);
    }
    if (func === AUTH_SU && this.switchSession !== null) {
      await this.switchSession();
    }
    if (request.action.role === 'external') {
      await this.open(envelope.data, label);
    }
    return envelope;
  }

  refusesCount(chosen: number, max: number, title: string): boolean {
    if (chosen <= max) {
      return false;
    }
    this.toasts.danger(this.i18n.t(TOO_MANY_KEY, { chosen, max }), { title });
    return true;
  }

  private async idsLimit(
    screen: Descriptor,
    functions: readonly string[],
    guarded: boolean,
  ): Promise<number> {
    if (guarded) {
      this.preparing = true;
    }
    try {
      const callees = await Promise.all(functions.map((func) => this.callee(screen, func)));
      return Math.min(...callees.map(idsLimitOf));
    } finally {
      if (guarded) {
        this.preparing = false;
      }
    }
  }

  private callee(screen: Descriptor, func: string): Promise<Descriptor | null> {
    if (func === screen.name) {
      return Promise.resolve(screen);
    }
    return this.descriptors.get(func).catch(() => null);
  }

  private taskTitle(request: ActionRequest, label: string): string {
    const rows = request.rows ?? [];
    if (rows.length > 1) {
      return `${label}: ${rows.length}`;
    }
    const column = request.descriptor.ui?.columns?.find(
      (candidate) => candidate.primary === true && candidate.type !== 'datetime',
    );
    if (rows.length === 0 || column === undefined) {
      return label;
    }
    const value = rows[0][column.key];
    const name = typeof value === 'string' || typeof value === 'number' ? String(value).trim() : '';
    return name === '' ? label : `${label}: ${name}`;
  }

  private tellDone(request: ActionRequest, data: unknown): void {
    const { descriptor, action } = request;
    if (descriptor.kind !== 'list') {
      return;
    }
    const text = doneTextOf(this.i18n, descriptor.name, action.id, data);
    if (text !== null) {
      this.toasts.success(text);
    }
  }

  private expectRestart(outcome: ActionOutcome): void {
    if (outcome?.ok && announcesRestart(outcome.data)) {
      this.restart.expect();
    }
  }

  private async open(data: unknown, label: string): Promise<void> {
    const target = targetOf(data);
    if (target === null) {
      this.toasts.danger(this.i18n.t(TARGET_KEY), { title: label });
      return;
    }
    if (isLocalPath(target)) {
      await this.router.navigateByUrl(this.workspace?.address?.(target) ?? target);
      return;
    }
    this.openExternal(target);
  }

  private async preview(
    func: string,
    params: Record<string, unknown>,
  ): Promise<Envelope<ConfirmPreview>> {
    this.preparing = true;
    try {
      return await firstValueFrom(this.client.call<ConfirmPreview>(func, params));
    } catch (error: unknown) {
      return { ok: false, error: unreachable(error) };
    } finally {
      this.preparing = false;
    }
  }

  private async confirmed(
    request: ActionRequest,
    label: string,
    preview: ConfirmPreview | null,
  ): Promise<Record<string, unknown> | null> {
    const confirm = request.action.confirm ?? false;
    if (confirm === false) {
      return {};
    }
    const rows = request.rows ?? [];
    const count = rows.length;
    const options: PhxConfirmOptions = {
      title: label,
      text: this.confirmText(request, label, count),
      confirmLabel: label,
      confirmAppearance: 'primary',
    };
    if (confirm !== true) {
      options.destructive = confirm.destructive ?? false;
      const items = confirm.items ?? null;
      if (items !== null) {
        options.items = rows.map((row) => String(row[items] ?? ''));
      }
      const byCount =
        confirm.input === 'count' ||
        (confirm.input === 'name' && request.action.role === 'delete' && count !== 1);
      if (byCount) {
        options.input = {
          label: this.i18n.t(CONFIRM_COUNT_KEY, { count }),
          expected: String(count),
        };
      } else if (confirm.input === 'name') {
        const name = nameOf(request);
        options.input = {
          label: this.i18n.t(CONFIRM_NAME_KEY, { name }),
          expected: name,
        };
      }
    }
    if (preview !== null) {
      options.title = preview.title ?? label;
      options.text = preview.text ?? '';
      options.items = preview.items ?? [];
      options.itemsWrap = true;
      options.itemsShown = PREVIEW_ITEMS_SHOWN;
      if (preview.banner) {
        options.banner = preview.banner;
        options.bannerStatus = preview.banner_status ?? 'info';
      }
    }
    const option = preview?.option ?? null;
    const always = option?.always === true;
    if (option !== null && !always) {
      options.checkbox = checkboxOf(option);
    }
    const result = await this.confirms.open(options).afterClosed;
    if (!result.confirmed) {
      return null;
    }
    return option !== null && (always || result.checked) ? { [option.param]: true } : {};
  }

  private confirmText(request: ActionRequest, label: string, count: number): string {
    const own = confirmKeyOf(request.descriptor.name, request.action.id);
    const id = idsOf(request.descriptor, request.rows ?? []).join(', ');
    const params = { action: label, count, id };
    const known = filledText(this.i18n, `${own}_known`, {
      ...params,
      ...request.facts,
      action: label,
    });
    if (known !== null) {
      return known;
    }
    if (this.i18n.has(own)) {
      return this.i18n.t(own, params);
    }
    return count > 1
      ? this.i18n.t(CONFIRM_MANY_KEY, { action: label, count })
      : this.i18n.t(CONFIRM_ONE_KEY, { action: label });
  }
}
