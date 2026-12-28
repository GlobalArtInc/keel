import type { KeelClient } from '@globalart/keel/client';
import type { Choice, Envelope, FieldError } from '@globalart/keel/meta';
import {
  EMPTY,
  Subject,
  Subscription,
  catchError,
  debounceTime,
  defer,
  filter,
  finalize,
  map,
  merge,
  of,
  switchMap,
  type Observable,
} from 'rxjs';
import { applyCallError, applyFieldErrors } from './errors';
import type { FormField, KeelForm } from './model';
import { defsOf, isObject } from './schema';
import { withoutSecrets } from './secrets';
import { bodyOf, unreachable } from './submit';
import { isEmptyValue } from './validators';

export const RECOMPUTE_DEBOUNCE_MS = 300;

export interface RecomputeRequest {
  values: Record<string, unknown>;
  changed: string;
}

export interface RecomputeAnswer {
  values?: Record<string, unknown> | null;
  options?: Record<string, Choice[]> | null;
  more?: Record<string, boolean> | null;
  errors?: FieldError[] | null;
}

interface Asked {
  envelope: Envelope<RecomputeAnswer>;
  sent: Record<string, unknown>;
  turn: number;
  opening: boolean;
}

interface Trigger {
  func: string;
  field: FormField;
  again: Subject<boolean>;
}

export function recomputeFields(form: KeelForm): FormField[] {
  return form.fields.filter((field) => typeof field.conditions.recompute === 'string');
}

export function recomputeBody(form: KeelForm): Record<string, unknown> {
  const { params } = form.descriptor;
  return withoutSecrets(bodyOf(form), isObject(params) ? params : {}, defsOf(params));
}

export function bindRecompute(
  form: KeelForm,
  client: KeelClient,
  debounce = RECOMPUTE_DEBOUNCE_MS,
  refused: Observable<void> = EMPTY,
): Subscription {
  const teardown = new Subscription();
  const settled = new Map<string, number>();
  const triggers: Trigger[] = [];
  const narrowing = new Set<string>();
  const waiting = new Map<string, number>();
  let applying = false;
  let turns = 0;

  const ask = (func: string, changed: string, opening: boolean): Observable<Asked> =>
    defer(() => {
      const turn = ++turns;
      const sent = form.group.getRawValue();
      waiting.set(func, (waiting.get(func) ?? 0) + 1);
      return client
        .call<RecomputeAnswer>(func, {
          values: recomputeBody(form),
          changed,
        } satisfies RecomputeRequest)
        .pipe(
          catchError((error: unknown) =>
            of<Envelope<RecomputeAnswer>>({ ok: false, error: unreachable(error) }),
          ),
          map((envelope) => ({ envelope, sent, turn, opening })),
          finalize(() => waiting.set(func, (waiting.get(func) ?? 1) - 1)),
        );
    });

  const settle = ({ envelope, sent, turn, opening }: Asked, { func, again }: Trigger): void => {
    const told = form.unmapped();
    if (!envelope.ok) {
      applyCallError(form, envelope.error);
      if (opening) {
        keepTold(form, told);
      }
      return;
    }
    const answer = latestOf(envelope.data, turn, settled);
    const narrowed = Object.keys(answer.options ?? {});
    const moved = new Set(
      Object.keys(sent).filter((name) => !Object.is(form.group.controls[name].value, sent[name])),
    );
    if (narrowed.some((name) => form.field(name) !== undefined)) {
      narrowing.add(func);
    }
    const kept = (name: string, value: unknown): boolean =>
      moved.has(name) ||
      (opening &&
        Object.hasOwn(form.group.controls, name) &&
        (!narrowed.includes(name) || unchanged(form.group.controls[name].value, value)));
    applying = true;
    try {
      applyAnswer(form, { ...answer, values: without(answer.values, kept) });
    } finally {
      applying = false;
    }
    if (opening) {
      keepTold(form, told);
    }
    if (narrowed.some((name) => moved.has(name))) {
      again.next(opening);
    }
  };

  for (const field of recomputeFields(form)) {
    const func = field.conditions.recompute;
    if (typeof func !== 'string') {
      continue;
    }
    const trigger: Trigger = { func, field, again: new Subject<boolean>() };
    const changes = field.control.valueChanges.pipe(
      filter(() => !applying),
      debounceTime(debounce),
      map(() => false),
    );
    teardown.add(
      merge(changes, trigger.again)
        .pipe(switchMap((opening) => ask(func, field.name, opening)))
        .subscribe((asked) => settle(asked, trigger)),
    );
    triggers.push(trigger);
  }

  const open = (wanted: (func: string) => boolean): void => {
    const openings = new Map<string, Subject<boolean>>();
    for (const { func, field, again } of triggers) {
      if (
        !openings.has(func) &&
        wanted(func) &&
        field.visible() &&
        !isEmptyValue(field.control.value)
      ) {
        openings.set(func, again);
      }
    }
    for (const opening of openings.values()) {
      opening.next(true);
    }
  };
  teardown.add(
    refused.subscribe(() => open((func) => narrowing.has(func) && (waiting.get(func) ?? 0) === 0)),
  );
  open(() => true);
  return teardown;
}

function unchanged(held: unknown, answered: unknown): boolean {
  return (isEmptyValue(held) && isEmptyValue(answered)) || same(held, answered);
}

function same(left: unknown, right: unknown): boolean {
  if (Array.isArray(left) && Array.isArray(right)) {
    return left.length === right.length && left.every((item, index) => same(item, right[index]));
  }
  if (isObject(left) && isObject(right)) {
    const names = Object.keys(left);
    return (
      names.length === Object.keys(right).length &&
      names.every((name) => Object.hasOwn(right, name) && same(left[name], right[name]))
    );
  }
  return Object.is(left, right);
}

function keepTold(form: KeelForm, told: readonly FieldError[]): void {
  form.unmapped.update((added) => [
    ...told,
    ...added.filter((finding) => !told.some((held) => same(held, finding))),
  ]);
}

function without(
  values: Record<string, unknown> | null | undefined,
  dropped: (name: string, value: unknown) => boolean,
): Record<string, unknown> {
  return Object.fromEntries(
    Object.entries(values ?? {}).filter(([name, value]) => !dropped(name, value)),
  );
}

function latestOf(
  answer: RecomputeAnswer,
  turn: number,
  settled: Map<string, number>,
): RecomputeAnswer {
  const options: Record<string, Choice[]> = {};
  const late = new Set<string>();
  for (const [name, choices] of Object.entries(answer.options ?? {})) {
    if ((settled.get(name) ?? 0) > turn) {
      late.add(name);
    } else {
      settled.set(name, turn);
      options[name] = choices;
    }
  }
  return { ...answer, options, values: without(answer.values, (name) => late.has(name)) };
}

export function applyAnswer(form: KeelForm, answer: RecomputeAnswer): void {
  const patch = answer.values;
  if (patch) {
    form.group.patchValue(patch);
    form.answer.update((held) => ({ ...held, ...patch }));
  }
  for (const [name, choices] of Object.entries(answer.options ?? {})) {
    const field = form.field(name);
    if (field === undefined) {
      continue;
    }
    const remote = field.switched?.current()?.options ?? field.options;
    if (remote !== null) {
      remote.replace(choices);
    } else {
      field.choices.set(choices);
    }
    field.cut.set(answer.more?.[name] === true);
  }
  if (answer.errors && answer.errors.length > 0) {
    applyFieldErrors(form, answer.errors);
  }
}
