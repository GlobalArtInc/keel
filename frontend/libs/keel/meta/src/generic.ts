import type { Envelope as EnvelopeOfUnknown, Page as PageOfUnknown } from './generated';

type OkEnvelope = Extract<EnvelopeOfUnknown, { ok: true }>;
type ErrorEnvelope = Extract<EnvelopeOfUnknown, { ok: false }>;

export type Envelope<T = unknown> = (Omit<OkEnvelope, 'data'> & { data: T }) | ErrorEnvelope;

export type PageColumnType = 'text' | 'number' | 'boolean';

export interface PageColumn {
  key: string;
  label: string;
  type: PageColumnType;
  hidden: boolean;
}

export interface PageColumns {
  before: string | null;
  items: PageColumn[];
}

export type Page<T = unknown> = Omit<PageOfUnknown, 'data' | 'columns'> & {
  data: T[];
  columns?: PageColumns | null;
};
