import { Injectable, inject } from '@angular/core';
import {
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelDescriptors,
  KeelI18n,
} from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type {
  CallError,
  Descriptor,
  Envelope,
  HomeBody,
  HomeCard,
  HomeOffer,
  HomePayload,
  HomeQuery,
} from '@globalart/keel/meta';
import { PREF_SET, describeError, type CompactData } from '@globalart/keel/renderer';
import { PhxToastService } from '@globalart/phoenix-ui';
import { firstValueFrom, switchMap, type Observable } from 'rxjs';
import { readingOf, type ChartReading } from './chart';
import { layoutOf, type HomeLayout } from './layout';

export const DASHBOARD_LAYOUT = 'dashboard.layout';

export interface StatReading {
  value: number;
  unit: string;
  points: number[];
  note: string | null;
}

export type WidgetBody =
  | { kind: 'stat'; stat: StatReading }
  | { kind: 'props'; data: unknown }
  | { kind: 'chart'; chart: ChartReading }
  | { kind: 'list'; list: CompactData }
  | { kind: 'offer'; offer: HomeOffer };

export interface LoadingState {
  phase: 'loading';
}

export interface ReadyState {
  phase: 'ready';
  descriptor: Descriptor;
  body: WidgetBody;
}

export interface FailedState {
  phase: 'failed';
  error: CallError;
}

export interface HiddenState {
  phase: 'hidden';
}

export interface LateState {
  phase: 'late';
}

export type WidgetState = LoadingState | ReadyState | FailedState;

export interface CardNames {
  title: string;
  target: string;
}

export interface CardReading extends CardNames {
  state: ReadyState | FailedState | HiddenState | LateState;
}

export interface HomeReading {
  cards: ReadonlyMap<string, CardReading>;
  badges: ReadonlyMap<string, string>;
}

export function errorOf(error: unknown): CallError {
  return error instanceof KeelCallError ? error.error : unreachable(error);
}

@Injectable({ providedIn: 'root' })
export class KeelDashboard {
  private readonly boot = inject(KeelBoot);
  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);

  read(query: HomeQuery): Observable<HomeReading> {
    return this.client.home(query).pipe(switchMap((payload) => this.readingOf(payload)));
  }

  async save(layout: HomeLayout): Promise<boolean> {
    let envelope: Envelope;
    try {
      envelope = await firstValueFrom(
        this.client.call(PREF_SET, { key: DASHBOARD_LAYOUT, value: layoutOf(layout) }),
      );
    } catch (error: unknown) {
      envelope = { ok: false, error: unreachable(error) };
    }
    if (!envelope.ok) {
      this.toasts.danger(describeError(this.i18n, envelope.error));
      return false;
    }
    void this.boot.refresh().catch(() => undefined);
    return true;
  }

  private async readingOf(payload: HomePayload): Promise<HomeReading> {
    this.descriptors.take(payload.descriptors);
    const cards = await Promise.all(
      payload.cards.map(async (card) => [card.func, await this.cardOf(card)] as const),
    );
    return { cards: new Map(cards), badges: new Map(Object.entries(payload.badges)) };
  }

  private async cardOf(card: HomeCard): Promise<CardReading> {
    const names: CardNames = { title: card.title, target: card.target };
    const { state } = card;
    if (state.phase !== 'ready') {
      return { ...names, state };
    }
    try {
      const descriptor = await this.descriptors.get(card.func);
      return { ...names, state: { phase: 'ready', descriptor, body: bodyOf(state.body) } };
    } catch (error: unknown) {
      return { ...names, state: { phase: 'failed', error: errorOf(error) } };
    }
  }
}

function bodyOf(body: HomeBody): WidgetBody {
  switch (body.kind) {
    case 'stat': {
      const note = body.stat.note ?? '';
      return {
        kind: 'stat',
        stat: {
          value: body.stat.value,
          unit: body.stat.unit,
          points: body.points,
          note: note === '' ? null : note,
        },
      };
    }
    case 'props':
      return { kind: 'props', data: body.data };
    case 'list':
      return { kind: 'list', list: { page: body.page, labels: body.labels } };
    case 'chart':
      return { kind: 'chart', chart: readingOf(body.range, body.lines) };
    case 'offer':
      return { kind: 'offer', offer: body.offer };
  }
}
