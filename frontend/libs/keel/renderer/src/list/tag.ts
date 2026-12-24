import type { Column } from '@globalart/keel/meta';

export const TAG_SLOTS = 10;
export const NEUTRAL_SLOT = 10;
export const TAG_MIN_WIDTH = 62;
export const TAG_PADDING = 20;
export const TAG_HEIGHT = 22;
export const TAG_CONTRAST = 4.5;

export interface Oklch {
  l: number;
  c: number;
  h: number;
}

export interface TagPair {
  bg: Oklch;
  fg: Oklch;
}

export interface TagToken {
  slot: number;
  light: TagPair;
  dark: TagPair;
}

interface Slot {
  hue: number;
  chroma?: number;
}

const SLOTS: readonly Slot[] = [
  { hue: 250 },
  { hue: 290 },
  { hue: 100 },
  { hue: 60 },
  { hue: 230, chroma: 0.02 },
  { hue: 145 },
  { hue: 330 },
  { hue: 25 },
  { hue: 210 },
  { hue: 250, chroma: 0.01 },
];

const LIGHT_BG = { l: 94, c: 0.04 };
const LIGHT_FG = { l: 40, c: 0.12 };
const DARK_BG = { l: 38, c: 0.085 };
const DARK_FG = { l: 90, c: 0.07 };

function tone(base: { l: number; c: number }, slot: Slot): Oklch {
  return { l: base.l, c: Math.min(base.c, slot.chroma ?? base.c), h: slot.hue };
}

export const TAG_TOKENS: readonly TagToken[] = SLOTS.map((slot, index) => ({
  slot: index + 1,
  light: { bg: tone(LIGHT_BG, slot), fg: tone(LIGHT_FG, slot) },
  dark: { bg: tone(DARK_BG, slot), fg: tone(DARK_FG, slot) },
}));

export function tagSlotOf(column: Column, value: unknown): number {
  const hues = column.hues ?? null;
  if (hues === null || typeof value !== 'string' || !Object.hasOwn(hues, value)) {
    return NEUTRAL_SLOT;
  }
  const slot = hues[value];
  return Number.isInteger(slot) && slot >= 1 && slot <= TAG_SLOTS ? slot : NEUTRAL_SLOT;
}

export function tagTextOf(value: unknown): string {
  return value === null || value === undefined ? '' : String(value);
}

function css(color: Oklch): string {
  return `oklch(${color.l}% ${color.c} ${color.h})`;
}

function pair(light: Oklch, dark: Oklch): string {
  return `light-dark(${css(light)}, ${css(dark)})`;
}

export function tagTokensCss(): string {
  return TAG_TOKENS.map(
    (token) =>
      `--keel-tag-${token.slot}-bg: ${pair(token.light.bg, token.dark.bg)};` +
      ` --keel-tag-${token.slot}-fg: ${pair(token.light.fg, token.dark.fg)};`,
  ).join(' ');
}
