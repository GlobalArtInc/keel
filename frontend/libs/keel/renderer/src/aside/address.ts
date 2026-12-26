import type { Link } from '@globalart/keel/meta';
import { ROW_PLACEHOLDER, SCREEN_PARAM_PREFIX, isToken } from '../action/runner';
import { AT_PARAM, SELECTED_PARAM } from '../master-detail/selection';
import type { ScreenTarget } from '../navigation';
import { TAB_PARAM } from '../workspace';

export const AT_LIMIT = 2048;

const SCREEN_NAME = /^[a-z][a-z0-9_-]*(\.[a-z][a-z0-9_-]*)+$/;
const RESERVED: readonly string[] = [SELECTED_PARAM, AT_PARAM, TAB_PARAM];

export function encodeAt(target: ScreenTarget): string {
  const query = new URLSearchParams();
  for (const name of Object.keys(target.params).sort()) {
    for (const value of [target.params[name]].flat()) {
      if (value !== undefined && value !== null) {
        query.append(name, String(value));
      }
    }
  }
  const text = query.toString();
  return text === '' ? target.screen : `${target.screen}?${text}`;
}

export function parseAt(value: unknown): ScreenTarget | null {
  if (typeof value !== 'string' || value.length > AT_LIMIT) {
    return null;
  }
  const mark = value.indexOf('?');
  const screen = mark < 0 ? value : value.slice(0, mark);
  if (!SCREEN_NAME.test(screen)) {
    return null;
  }
  const given = new Map<string, string[]>();
  new URLSearchParams(mark < 0 ? '' : value.slice(mark + 1)).forEach((text, name) => {
    const values = given.get(name);
    if (values === undefined) {
      given.set(name, [text]);
    } else {
      values.push(text);
    }
  });
  if ([...given.keys()].some((name) => name === '' || RESERVED.includes(name))) {
    return null;
  }
  return {
    screen,
    params: Object.fromEntries(
      [...given].map(([name, values]) => [name, values.length === 1 ? values[0] : values]),
    ),
  };
}

function rowParams(detail: Link): [string, string][] {
  return Object.entries(detail.params ?? {}).flatMap(([name, value]) =>
    isToken(value) && !value.startsWith(SCREEN_PARAM_PREFIX)
      ? [[name, value] as [string, string]]
      : [],
  );
}

export function hasRowField(detail: Link, key: string): boolean {
  return rowParams(detail).some(([, value]) => value !== ROW_PLACEHOLDER && value.slice(1) !== key);
}

export function holdsRowParams(detail: Link | null, target: ScreenTarget): boolean {
  if (detail === null || detail.screen !== target.screen) {
    return true;
  }
  return rowParams(detail).every(([name]) => {
    const value = target.params[name];
    return value !== undefined && value !== null && value !== '';
  });
}
