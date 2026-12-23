import { InjectionToken } from '@angular/core';
import type { PhxColumnFilter, PhxSort } from '@globalart/phoenix-ui';
import type { Observable } from 'rxjs';

export interface WorkspaceListState {
  search: string;
  sort: PhxSort | null;
  filters: PhxColumnFilter[];
  page: number;
}

export interface KeelWorkspaceHost {
  activeId(): string | null;
  visible(): boolean;
  expectChild(openerId: string | null, label?: string): void;
  retitle(func: string, title: string): void;
  leaveChild(): boolean;
  canLeave(): boolean;
  readonly refreshes: Observable<void>;
  listState(tab: string, func: string): WorkspaceListState | null;
  saveListState(tab: string, func: string, state: WorkspaceListState): void;
}

export const KEEL_WORKSPACE = new InjectionToken<KeelWorkspaceHost>('KEEL_WORKSPACE');
