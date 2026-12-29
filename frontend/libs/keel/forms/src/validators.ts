import type { AbstractControl, ValidatorFn } from '@angular/forms';
import { validate, type FieldError } from '@globalart/keel/meta';
import type { FieldSchema } from './mapping';
import { isBlankObject, wireObject } from './object';
import type { JsonObject } from './schema';

export const FINDINGS = 'keel';

export const REQUIRED_CODE = 'schema.required';
export const REQUIRED_KEY = 'keel.schema.required';

export interface FieldRule {
  name: string;
  schema: JsonObject;
  defs: JsonObject;
  required: () => boolean;
  siblings?: () => Record<string, unknown>;
  properties?: readonly FieldSchema[];
}

export function isEmptyValue(value: unknown): boolean {
  return (
    value === null || value === undefined || value === '' || (Array.isArray(value) && !value.length)
  );
}

export function isFileList(value: unknown): value is File[] {
  return Array.isArray(value) && value.length > 0 && value.every((entry) => entry instanceof File);
}

export function validateField(rule: FieldRule, value: unknown): FieldError[] {
  const properties = rule.properties;
  const blank = properties === undefined ? isEmptyValue(value) : isBlankObject(value, properties);
  if (blank) {
    return rule.required() ? [requiredFinding(rule.name)] : [];
  }
  if (isFileList(value)) {
    return [];
  }
  const wrapper = {
    type: 'object',
    properties: { [rule.name]: rule.schema },
    $defs: rule.defs,
  };
  const checked = properties === undefined ? value : wireObject(value, properties);
  return validate(wrapper, { ...rule.siblings?.(), [rule.name]: checked });
}

export function fieldValidator(rule: FieldRule): ValidatorFn {
  return (control) => {
    const findings = validateField(rule, control.value);
    return findings.length ? { [FINDINGS]: findings } : null;
  };
}

export function findingsOf(control: AbstractControl | null | undefined): FieldError[] {
  const findings = control?.errors?.[FINDINGS];
  return Array.isArray(findings) ? (findings as FieldError[]) : [];
}

function requiredFinding(name: string): FieldError {
  return { path: name, code: REQUIRED_CODE, key: REQUIRED_KEY, params: { property: name } };
}
