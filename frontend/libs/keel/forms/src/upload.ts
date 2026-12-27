import { computed, signal, type Signal } from '@angular/core';
import type { FormControl } from '@angular/forms';
import { keyedOptions, type KeelClient } from '@globalart/keel/client';
import type { CallError, Descriptor, KeelAttrs } from '@globalart/keel/meta';
import { firstValueFrom, type Subscription } from 'rxjs';
import type { RemoteOptions } from './options';
import { defsOf, isObject, propertiesOf, requiredOf, resolveSchema } from './schema';
import { newIdempotencyKey, unreachable } from './submit';

export const FILE_TOO_LARGE_KEY = 'keel.error.file_too_large';

export interface UploadShape {
  readonly fileField: string;
  readonly nameField: string;
  readonly types: readonly string[];
  readonly maxBytes: number | null;
}

export interface UploadFailure {
  readonly key: string;
  readonly params?: Record<string, unknown>;
}

export type UploadState = 'idle' | 'loading' | 'ready' | 'running';

export interface UploadNotice {
  readonly state: 'uploading' | 'uploaded';
  readonly name: string;
}

export function uploadShapeOf(descriptor: Descriptor): UploadShape | null {
  const params = isObject(descriptor.params) ? descriptor.params : {};
  const properties = propertiesOf(params);
  const defs = defsOf(params);
  const required = new Set(requiredOf(params));
  const files: { name: string; types: readonly string[]; maxBytes: number | null }[] = [];
  const others: string[] = [];
  for (const [name, property] of Object.entries(properties)) {
    const attrs = resolveSchema(property, defs).schema['x-keel'];
    const file = isObject(attrs) ? (attrs as KeelAttrs).file : undefined;
    if (file !== undefined && file !== null) {
      files.push({ name, types: file.types, maxBytes: file.maxBytes });
    } else if (required.has(name)) {
      others.push(name);
    }
  }
  if (files.length !== 1 || others.length !== 1) {
    return null;
  }
  return {
    fileField: files[0].name,
    nameField: others[0],
    types: files[0].types,
    maxBytes: files[0].maxBytes,
  };
}

function failureOf(error: CallError): UploadFailure {
  const entry = error.fields?.find((field) => field.key);
  if (entry?.key) {
    return entry.params === undefined
      ? { key: entry.key }
      : { key: entry.key, params: entry.params };
  }
  return error.params === undefined ? { key: error.key } : { key: error.key, params: error.params };
}

export class RemoteUpload {
  private readonly shape = signal<UploadShape | null>(null);
  private readonly phase = signal<UploadState>('idle');
  private readonly refused = signal<UploadFailure | null>(null);
  private readonly announced = signal<UploadNotice | null>(null);
  private pending: Subscription | null = null;
  private readonly watch: Subscription;
  private descriptor: Descriptor | null = null;
  private destroyed = false;

  readonly state: Signal<UploadState> = this.phase.asReadonly();
  readonly busy = computed(() => this.phase() === 'running');
  readonly ready = computed(() => this.phase() === 'ready');
  readonly accept = computed(() => {
    const types = this.shape()?.types ?? [];
    return types.length === 0 ? null : types.join(',');
  });
  readonly failure = this.refused.asReadonly();
  readonly notice = this.announced.asReadonly();

  constructor(
    private readonly client: KeelClient,
    readonly func: string,
    private readonly control: FormControl<unknown>,
    private readonly options: RemoteOptions | null,
  ) {
    this.watch = control.valueChanges.subscribe(() => {
      if (!this.busy()) {
        this.refused.set(null);
      }
    });
    void this.load();
  }

  choose(file: File): void {
    const shape = this.shape();
    if (shape === null || this.busy()) {
      return;
    }
    if (shape.maxBytes !== null && file.size > shape.maxBytes) {
      this.refused.set({ key: FILE_TOO_LARGE_KEY, params: { limit: shape.maxBytes } });
      this.announced.set(null);
      return;
    }
    this.refused.set(null);
    this.announced.set({ state: 'uploading', name: file.name });
    this.phase.set('running');
    this.pending = this.client
      .upload<Record<string, unknown>>(
        this.func,
        { [shape.nameField]: file.name },
        { [shape.fileField]: [file] },
        keyedOptions(this.descriptor, newIdempotencyKey()),
      )
      .subscribe({
        next: (envelope) => {
          if (!envelope.ok) {
            this.fail(failureOf(envelope.error));
            return;
          }
          const value = envelope.data[shape.nameField];
          if (typeof value !== 'string') {
            this.fail(
              failureOf(
                unreachable(
                  new Error(`the answer of ${this.func} has no string ${shape.nameField}`),
                ),
              ),
            );
            return;
          }
          this.take(value);
        },
        error: (error: unknown) => this.fail(failureOf(unreachable(error))),
        complete: () => this.settle(),
      });
  }

  destroy(): void {
    this.destroyed = true;
    this.pending?.unsubscribe();
    this.pending = null;
    this.watch.unsubscribe();
  }

  private take(value: string): void {
    this.refused.set(null);
    this.announced.set({ state: 'uploaded', name: value });
    this.options?.refresh();
    this.options?.resolve(value);
    this.control.markAsDirty();
    this.control.markAsTouched();
    this.control.setValue(value);
  }

  private fail(failure: UploadFailure): void {
    this.refused.set(failure);
    this.announced.set(null);
    this.settle();
  }

  private settle(): void {
    this.pending = null;
    if (this.phase() === 'running') {
      this.phase.set('ready');
    }
  }

  private async load(): Promise<void> {
    this.phase.set('loading');
    try {
      const descriptor = await firstValueFrom(this.client.descriptor(this.func));
      if (this.destroyed) {
        return;
      }
      const shape = uploadShapeOf(descriptor);
      if (shape === null) {
        this.refused.set(
          failureOf(
            unreachable(new Error(`the function ${this.func} is not an upload of one file`)),
          ),
        );
        this.phase.set('idle');
        return;
      }
      this.descriptor = descriptor;
      this.shape.set(shape);
      this.phase.set('ready');
    } catch (error: unknown) {
      if (!this.destroyed) {
        this.refused.set(failureOf(unreachable(error)));
        this.phase.set('idle');
      }
    }
  }
}
