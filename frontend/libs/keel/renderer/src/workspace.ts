import { InjectionToken } from '@angular/core';
import type { PhxColumnFilter, PhxSort } from '@globalart/phoenix-ui';
import type { Observable } from 'rxjs';

export const TAB_PARAM = '_tab';

export interface WorkspaceListState {
  search: string;
  sort: PhxSort | null;
  filters: PhxColumnFilter[];
  page: number;
}

export interface KeelWorkspaceHost {
  activeId(): string | null;
  expectChild(openerId: string | null, label?: string): void;
  retitle(func: string, title: string, failed?: boolean, replace?: boolean): void;
  leaveChild(): boolean;
  canLeave(): boolean;
  agree?(): void;
  confirmDiscard?(): Promise<boolean>;
  address?(url: string): string;
  replace?(url: string): Promise<boolean>;
  readonly refreshes: Observable<void>;
  listName?(func: string, params: Record<string, unknown>): string;
  listState(tab: string, func: string): WorkspaceListState | null;
  saveListState(tab: string, func: string, state: WorkspaceListState): void;
}

export const KEEL_WORKSPACE = new InjectionToken<KeelWorkspaceHost>('KEEL_WORKSPACE');
