import type { KeelClient } from '@globalart/keel/client';
import type { Choice, Envelope, FieldError } from '@globalart/keel/meta';
import {
  Subject,
  Subscription,
  catchError,
  debounceTime,
  defer,
  filter,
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
): Subscription {
  const teardown = new Subscription();
  const settled = new Map<string, number>();
  const openings = new Map<string, Subject<boolean>>();
  let applying = false;
  let turns = 0;

  const ask = (func: string, changed: string, opening: boolean): Observable<Asked> =>
    defer(() => {
      const turn = ++turns;
      const sent = form.group.getRawValue();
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
        );
    });

  const settle = ({ envelope, sent, turn, opening }: Asked, again: Subject<boolean>): void => {
    if (!envelope.ok) {
      applyCallError(form, envelope.error);
      return;
    }
    const answer = latestOf(envelope.data, turn, settled);
    const narrowed = Object.keys(answer.options ?? {});
    const moved = new Set(
      Object.keys(sent).filter((name) => !Object.is(form.group.controls[name].value, sent[name])),
    );
    const kept = (name: string): boolean =>
      moved.has(name) ||
      (opening && Object.hasOwn(form.group.controls, name) && !narrowed.includes(name));
    applying = true;
    try {
      applyAnswer(form, { ...answer, values: without(answer.values, kept) });
    } finally {
      applying = false;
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
    const again = new Subject<boolean>();
    const changes = field.control.valueChanges.pipe(
      filter(() => !applying),
      debounceTime(debounce),
      map(() => false),
    );
    teardown.add(
      merge(changes, again)
        .pipe(switchMap((opening) => ask(func, field.name, opening)))
        .subscribe((asked) => settle(asked, again)),
    );
    if (!openings.has(func) && field.visible() && !isEmptyValue(field.control.value)) {
      openings.set(func, again);
    }
  }
  for (const opening of openings.values()) {
    opening.next(true);
  }
  return teardown;
}

function without(
  values: Record<string, unknown> | null | undefined,
  dropped: (name: string) => boolean,
): Record<string, unknown> {
  return Object.fromEntries(Object.entries(values ?? {}).filter(([name]) => !dropped(name)));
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
    if (field.options !== null) {
      field.options.replace(choices);
    } else {
      field.choices.set(choices);
    }
    field.cut.set(answer.more?.[name] === true);
  }
  if (answer.errors && answer.errors.length > 0) {
    applyFieldErrors(form, answer.errors);
  }
}
