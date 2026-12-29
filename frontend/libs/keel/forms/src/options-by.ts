import { signal } from '@angular/core';
import type { KeelClient } from '@globalart/keel/client';
import type { Check, OptionsBy } from '@globalart/keel/meta';
import type { ControlMapping } from './mapping';
import { RemoteOptions, type OptionsScope } from './options';

export interface SwitchedSelect {
  readonly mapping: ControlMapping;
  readonly options: RemoteOptions;
}

export class OptionsSwitch {
  private readonly held = signal<SwitchedSelect | null>(null);
  private active: SwitchedSelect | null = null;

  readonly current = this.held.asReadonly();

  constructor(
    private readonly client: KeelClient,
    private readonly by: OptionsBy,
    private readonly scope: OptionsScope,
    private readonly preset: Check | null,
    private readonly typed = false,
  ) {}

  follow(values: Record<string, unknown>, value: unknown): void {
    const func = funcOf(this.by, values[this.by.field]);
    if (func !== (this.active?.options.func ?? null)) {
      this.destroy();
      this.active = func === null ? null : this.open(func);
      this.held.set(this.active);
    }
    if (!this.typed && typeof value === 'string' && value !== '') {
      this.active?.options.keep(value);
    }
  }

  destroy(): void {
    this.active?.options.destroy();
    this.active = null;
  }

  private open(func: string): SwitchedSelect {
    return {
      mapping: {
        component: 'phx-select',
        choices: [],
        remote: func,
        preset: this.preset,
      },
      options: new RemoteOptions(this.client, func, this.scope),
    };
  }
}

function funcOf(by: OptionsBy, selector: unknown): string | null {
  return typeof selector === 'string' && Object.hasOwn(by.cases, selector)
    ? by.cases[selector]
    : null;
}
