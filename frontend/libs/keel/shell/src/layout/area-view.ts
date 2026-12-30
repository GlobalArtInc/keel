import type { PhxIconName } from '@globalart/phoenix-ui';

export interface AreaLink {
  id: string;
  label: string;
  icon: PhxIconName | null;
  url: string;
  badge: number | null;
  current: boolean;
  shown: boolean;
  divided: boolean;
}

export interface HitPart {
  text: string;
  match: boolean;
}

export interface MenuHit {
  area: string;
  key: string;
  func: string;
  url: string;
  icon: PhxIconName | null;
  parts: HitPart[];
  place: string;
}
