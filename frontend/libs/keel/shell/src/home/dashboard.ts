import { Injectable, inject } from '@angular/core';
import {
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelDescriptors,
  KeelI18n,
} from '@globalart/keel/client';
import { isObject, unreachable } from '@globalart/keel/forms';
import type {
  BootWidget,
  CallError,
  Descriptor,
  Envelope,
  StatValue,
  WidgetSeries,
} from '@globalart/keel/meta';
import { PREF_SET, describeError } from '@globalart/keel/renderer';
import { PhxToastService } from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import {
  DEFAULT_RANGE,
  RANGES,
  pointsOf,
  unitOf,
  type ChartLine,
  type ChartRange,
  type ChartReading,
} from './chart';
import { layoutOf, type HomeLayout } from './layout';

export const DASHBOARD_LAYOUT = 'dashboard.layout';
export const STATS_SERIES = 'stats.series';
export const SPARKLINE_DAYS = 7;
const SPARKLINE_RESOLUTION = 'hour';
const DAY_MS = 86_400_000;

export interface StatReading {
  value: number;
  unit: string;
  points: number[];
  note: string | null;
}

export interface LoadOptions {
  range: ChartRange;
  data: boolean;
}

export type WidgetBody =
  | { kind: 'idle' }
  | { kind: 'stat'; stat: StatReading }
  | { kind: 'props'; data: unknown }
  | { kind: 'chart'; chart: ChartReading }
  | { kind: 'list' };

export type WidgetState =
  | { phase: 'loading'; widget: BootWidget }
  | {
      phase: 'ready';
      widget: BootWidget;
      descriptor: Descriptor;
      target: string;
      body: WidgetBody;
    }
  | { phase: 'failed'; widget: BootWidget; error: CallError };

export const DEFAULT_LOAD: LoadOptions = { range: DEFAULT_RANGE, data: true };

@Injectable({ providedIn: 'root' })
export class KeelDashboard {
  private readonly boot = inject(KeelBoot);
  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly i18n = inject(KeelI18n);
  private readonly toasts = inject(PhxToastService);

  async load(widget: BootWidget, options: LoadOptions = DEFAULT_LOAD): Promise<WidgetState> {
    try {
      const descriptor = await this.descriptors.get(widget.func);
      const body = options.data ? await this.read(widget, options.range) : IDLE;
      const target = await this.targetOf(widget, descriptor);
      return { phase: 'ready', widget, descriptor, target, body };
    } catch (error: unknown) {
      return {
        phase: 'failed',
        widget,
        error: error instanceof KeelCallError ? error.error : unreachable(error),
      };
    }
  }

  async badgeOf(func: string): Promise<string | null> {
    try {
      const envelope = await this.call<unknown>(func, {});
      if (!envelope.ok || !isObject(envelope.data)) {
        return null;
      }
      const text = envelope.data['text'];
      return typeof text === 'string' && text !== '' ? text : null;
    } catch {
      return null;
    }
  }

  private async targetOf(widget: BootWidget, own: Descriptor): Promise<string> {
    const screen = widget.screen ?? null;
    const descriptor = screen === null ? own : await this.descriptors.get(screen).catch(() => own);
    return descriptor.ui?.title ?? descriptor.name;
  }

  async save(layout: HomeLayout): Promise<void> {
    const envelope = await this.call(PREF_SET, {
      key: DASHBOARD_LAYOUT,
      value: layoutOf(layout),
    });
    if (!envelope.ok) {
      this.toasts.danger(describeError(this.i18n, envelope.error));
      return;
    }
    await this.boot.refresh().catch(() => undefined);
  }

  private async read(widget: BootWidget, range: ChartRange): Promise<WidgetBody> {
    switch (widget.kind) {
      case 'stat':
        return { kind: 'stat', stat: await this.stat(widget.func) };
      case 'props':
        return { kind: 'props', data: await this.data(widget.func) };
      case 'chart':
        return { kind: 'chart', chart: await this.chart(widget, range) };
      case 'list':
        return { kind: 'list' };
    }
  }

  private async data(func: string): Promise<unknown> {
    const envelope = await this.call<unknown>(func, {});
    if (!envelope.ok) {
      throw new KeelCallError(envelope.error);
    }
    return envelope.data;
  }

  private async stat(func: string): Promise<StatReading> {
    const stat = (await this.data(func)) as StatValue;
    const note = stat.note ?? '';
    return {
      value: stat.value,
      unit: stat.unit,
      points: await this.sparkline(stat),
      note: note === '' ? null : note,
    };
  }

  private async sparkline(stat: StatValue): Promise<number[]> {
    const series = stat.series ?? null;
    if (series === null) {
      return [];
    }
    const to = new Date();
    const from = new Date(to.getTime() - SPARKLINE_DAYS * DAY_MS);
    const subject = stat.subject ?? null;
    const envelope = await this.call(STATS_SERIES, {
      key: series,
      ...(subject === null ? {} : { subject }),
      from: from.toISOString(),
      to: to.toISOString(),
      resolution: SPARKLINE_RESOLUTION,
    });
    return envelope.ok ? pointsOf(envelope.data).map((point) => point.value) : [];
  }

  private async chart(widget: BootWidget, range: ChartRange): Promise<ChartReading> {
    const spec = RANGES[range];
    const series: readonly WidgetSeries[] = widget.query?.series ?? [];
    const to = new Date();
    const from = new Date(to.getTime() - spec.spanMs);
    const lines = await Promise.all(
      series.map(async (item): Promise<ChartLine> => {
        const envelope = await this.call(widget.func, {
          key: item.key,
          from: from.toISOString(),
          to: to.toISOString(),
          resolution: spec.resolution,
        });
        if (!envelope.ok) {
          throw new KeelCallError(envelope.error);
        }
        return {
          key: item.key,
          label: item.label,
          unit: unitOf(envelope.data),
          points: pointsOf(envelope.data),
        };
      }),
    );
    return { range, lines };
  }

  private async call<T>(func: string, params: unknown): Promise<Envelope<T>> {
    try {
      return await firstValueFrom(this.client.call<T>(func, params));
    } catch (error: unknown) {
      return { ok: false, error: unreachable(error) };
    }
  }
}

const IDLE: WidgetBody = { kind: 'idle' };
