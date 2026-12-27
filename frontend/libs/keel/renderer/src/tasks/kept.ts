import { DOCUMENT } from '@angular/common';
import { Injectable, inject } from '@angular/core';
import { isObject } from '@globalart/keel/forms';
import type { Id } from '@globalart/keel/meta';

const KEPT_PREFIX = 'keel.tasks.';

export interface KeptTask {
  id: Id;
  func: string;
  title: string;
}

function isKept(value: unknown): value is KeptTask {
  return (
    isObject(value) &&
    typeof value['id'] === 'string' &&
    typeof value['func'] === 'string' &&
    typeof value['title'] === 'string'
  );
}

@Injectable({ providedIn: 'root' })
export class KeelKeptTasks {
  private readonly document = inject(DOCUMENT);

  list(principal: Id): KeptTask[] {
    try {
      const stored = this.document.defaultView?.sessionStorage.getItem(KEPT_PREFIX + principal);
      const value: unknown = JSON.parse(stored ?? '[]');
      return Array.isArray(value) ? value.filter(isKept) : [];
    } catch {
      return [];
    }
  }

  keep(principal: Id, task: KeptTask): void {
    this.write(principal, [...this.list(principal).filter((kept) => kept.id !== task.id), task]);
  }

  forget(principal: Id, id: Id): void {
    this.write(
      principal,
      this.list(principal).filter((kept) => kept.id !== id),
    );
  }

  private write(principal: Id, tasks: readonly KeptTask[]): void {
    try {
      const storage = this.document.defaultView?.sessionStorage;
      if (tasks.length === 0) {
        storage?.removeItem(KEPT_PREFIX + principal);
      } else {
        storage?.setItem(KEPT_PREFIX + principal, JSON.stringify(tasks));
      }
    } catch {
      return;
    }
  }
}
