import type { PhxChipColor } from '@globalart/phoenix-ui';
import type { Shade } from '../object/object';
import { KEYS, type Translate } from '../workload/workload';

export interface StateChip {
  text: string;
  tone: Shade;
}

export interface ManagerBadge {
  name: string;
  title: string;
}

export function managerBadge(tool: string, t: Translate): ManagerBadge {
  const name = t(`kube.workload.manager.${tool}`);
  return { name, title: t(KEYS.managedBy, { manager: name }) };
}

export function chipColor(tone: Shade): PhxChipColor {
  return tone === 'muted' || tone === 'neutral' ? 'default' : tone;
}
