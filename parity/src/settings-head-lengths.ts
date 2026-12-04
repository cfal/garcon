import type { Scenario } from './scenario.js';
import { expandTraps } from './traps.js';
import { isObject, wildcardPaths, type Json } from './wildcard.js';

const selector = { method: 'HEAD', path: '/api/v1/app/settings', status: 200, encoding: 'identity', body: 'empty' } as const;
const siblings = [
  ['~dot-segment', '/api/v1/app/settings/../settings'],
  ['~double-slash', '//api/v1/app/settings'],
] as const;
const lengthHeader = 'content-length';
const leaf = 'uiEffective';
export const headLengthKey = (scenario: Json | undefined, name: Json | undefined) => JSON.stringify([scenario, name]);
export const decimalLength = (value: unknown): value is string =>
  typeof value === 'string' && /^[1-9]\d*$/.test(value) && Number.isSafeInteger(Number(value));

export interface SettingsHeadLengths {
  method: typeof selector.method;
  path: typeof selector.path;
  status: typeof selector.status;
  encoding: typeof selector.encoding;
  body: typeof selector.body;
  cases: { scenario: string; case: string; oldLength: string }[];
}

export function parseSettingsHeadLengths(value: Json): SettingsHeadLengths {
  if (!isObject(value) || Object.keys(value).length !== 6 || !Array.isArray(value.cases) || !value.cases.length
    || Object.entries(selector).some(([key, expected]) => value[key] !== expected)) {
    throw new Error('Invalid removal shape: headLengths must pin the identity settings HEAD response');
  }
  const seen = new Set<string>();
  const cases = value.cases.map(entry => {
    if (!isObject(entry) || Object.keys(entry).length !== 3 || typeof entry.scenario !== 'string' || !entry.scenario
      || typeof entry.case !== 'string' || !entry.case.endsWith('~head') || !decimalLength(entry.oldLength)) {
      throw new Error('Invalid removal shape: headLengths case must pin scenario, case and old decimal length');
    }
    const key = headLengthKey(entry.scenario, entry.case);
    if (seen.has(key)) throw new Error(`Invalid removal shape: duplicate headLengths case ${key}`);
    seen.add(key);
    return { scenario: entry.scenario, case: entry.case, oldLength: entry.oldLength };
  });
  return { ...selector, cases };
}

export function settingsHeadResponse(value: Json | undefined) {
  if (!isObject(value) || value.status !== selector.status || !isObject(value.request)
    || value.request.method !== selector.method || value.request.path !== selector.path
    || !isObject(value.body) || value.body.kind !== selector.body || Object.keys(value.body).length !== 1
    || !isObject(value.headers) || Object.hasOwn(value.headers, 'content-encoding')
    || !decimalLength(value.headers[lengthHeader])) return;
  return { request: value.request, headers: value.headers, length: value.headers[lengthHeader] };
}

export function derivesFromSettingsField(responses: readonly { method: string; path: string; status: number; field: string[]; unrecorded?: true }[]) {
  return siblings.every(([, path]) => responses.some(response => response.method === 'GET' && response.path === path
    && response.status === 200 && response.field.length === 1 && response.field[0] === leaf && !response.unrecorded));
}

export function hasEffectiveSettings(value: Json): boolean {
  return isObject(value) && Object.hasOwn(value, leaf);
}

export function deriveSettingsHeadLengths(definition: Scenario, document: Json, shape: SettingsHeadLengths | undefined) {
  const pins = shape?.cases.filter(entry => entry.scenario === definition.name) ?? [];
  if (!pins.length) return [];
  const steps = expandTraps(definition);
  const cases = isObject(document) && Array.isArray(document.cases) ? document.cases : [];
  return pins.map(pin => {
    const fail = (reason: string): never => {
      throw new Error(`${pin.case} at $.expected.headers['content-length']: ${reason}`);
    };
    const join = (name: string, method: string, path: string) => {
      const requests = steps.filter(step => step.name === name);
      const records = cases.flatMap((row, index) => isObject(row) && row.name === name ? [{ row, index }] : []);
      if (requests.length !== 1 || records.length !== 1 || definition.steps.some(step => step.name === name)) {
        return fail(`${name}: missing or ambiguous expanded trap sibling or capture`);
      }
      const http = requests[0]!.http;
      const { row, index } = records[0]!;
      const value = row.expected;
      if (!http || http.method !== method || (http.originPath ?? http.path ?? '/') !== path
        || !isObject(value) || value.status !== 200 || !isObject(value.request)
        || value.request.method !== method || value.request.path !== path) {
        return fail(`${name}: request or response does not match the pinned trap`);
      }
      return { index, value };
    };
    const { index, value } = join(pin.case, selector.method, selector.path);
    const head = settingsHeadResponse(value);
    if (!head || head.length !== pin.oldLength) return fail('base HEAD is not the pinned identity response with an empty body and old length');
    const stem = pin.case.slice(0, -'~head'.length);
    const [a, b] = siblings.map(([suffix, path]) => {
      const name = stem + suffix;
      const { value: response } = join(name, 'GET', path);
      const body = response.body;
      if (!isObject(body) || body.kind !== 'json' || !isObject(body.value) || !Object.hasOwn(body.value, leaf)) {
        return fail(`${name}: missing ${leaf} in GET sibling`);
      }
      const { [leaf]: removed, ...rest } = body.value;
      const literal = JSON.stringify(removed);
      if (wildcardPaths(removed!).length || literal.includes('{{')) return fail(`${name}: ${leaf} is not literal`);
      // Subtract only the compact member's byte contribution, not the normalized body's length.
      return { literal, bytes: Buffer.byteLength(JSON.stringify(body.value)) - Buffer.byteLength(JSON.stringify(rest)) };
    });
    if (a!.literal !== b!.literal || a!.bytes !== b!.bytes) return fail('GET siblings disagree on the removed member or its byte contribution');
    const length = String(Number(pin.oldLength) - a!.bytes);
    if (!decimalLength(length) || a!.bytes <= 0) return fail('invalid derived length');
    return { ...pin, length, removedBytes: a!.bytes, parts: ['cases', index, 'expected', 'headers', lengthHeader],
      path: `$.cases[${index}].expected.headers["content-length"]`, headers: head.headers };
  });
}
