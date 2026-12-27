import type { Translate } from '../workload/workload';

export interface ObjectRisk {
  code: string;
  container?: string | null;
}

const RISK = 'kube.object.create.risk';

const NAMED_RISKS: ReadonlySet<string> = new Set([
  'privileged',
  'all_capabilities',
  'sys_admin',
  'host_process',
]);

export function riskText({ code, container }: ObjectRisk, t: Translate): string {
  const key = `${RISK}.${code}`;
  return NAMED_RISKS.has(code) && !container ? t(`${key}_unnamed`) : t(key, { container });
}
