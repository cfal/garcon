import type { Capture } from './capture.js';
import type { StartedServer } from './environment.js';
import type { ScenarioStep } from './scenario.js';
import { isObject, type Json } from './wildcard.js';

const NAME = String.raw`[\w~.\[\]-]+`;
export const PLACEHOLDER = new RegExp(String.raw`\{\{(${NAME})\}\}`, 'g');
const WHOLE_VALUE = new RegExp(`^\\{\\{(${NAME})\\}\\}$`);

const RESPONSE_BODY = /^([\w~-]+)\.body\.(\w+(?:\[[\w.-]+\])?(?:\.\w+(?:\[[\w.-]+\])?)*)$/;
const RESPONSE_HEADER = /^([\w~-]+)\.headers\.([a-z0-9_.-]+)$/;
const RESPONSE_FRAME = /^([\w~-]+)\.frames(\[\d+\](?:\.\w+(?:\[[\w.-]+\])?)*)$/;
const PATH_TOKEN = /[^\.[\]]+|\[[\w.-]+\]/g;

const DAY_NAME = /^today(?:Plus(?<plus>\d+)|Minus(?<minus>\d+))?$/;
export const DAY_MS = 86_400_000;

export function dayName(offset: number): string {
  return `{{${offset === 0 ? 'today' : offset > 0 ? `todayPlus${offset}` : `todayMinus${-offset}`}}}`;
}

export function dayOf(name: string, now: Date): string | null {
  const match = DAY_NAME.exec(name);
  if (!match) return null;
  const offset = Number(match.groups?.plus ?? 0) - Number(match.groups?.minus ?? 0);
  return new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate()) + offset * DAY_MS)
    .toISOString()
    .slice(0, 10);
}

export function dayPlaceholders(steps: readonly ScenarioStep[], now: Date): Array<[string, string]> {
  const names = new Set(['today']);
  for (const step of steps) {
    for (const name of placeholderNames(step)) {
      if (dayOf(name, now) !== null) names.add(name);
    }
  }
  return [...names].map((name) => [dayOf(name, now)!, `{{${name}}}`]);
}

export function dayPattern(day: string): RegExp {
  return new RegExp(`(?<![\\d-])${day}(?![\\dT\\d-])`, 'g');
}

export function stepTexts(step: ScenarioStep): string[] {
  const http = step.http;
  const ws = step.ws;
  return [
    ...(http ? [
      http.path ?? '',
      http.originPath ?? '',
      http.waitForQueueFailure ?? '',
      ...Object.values(http.headers ?? {}),
      ...(http.rawHeaders?.map(([, value]) => value) ?? []),
      http.body ?? '',
      ...(http.json === undefined ? [] : [JSON.stringify(http.json)]),
    ] : []),
    ...(ws ? [
      ws.path,
      ws.activateChat ?? '',
      ...(ws.protocols ?? []),
      ...(ws.send ?? []).map((message) => JSON.stringify(message)),
    ] : []),
  ];
}

export function placeholderNames(step: ScenarioStep): string[] {
  const names = new Set<string>();
  for (const text of stepTexts(step)) {
    for (const match of text.matchAll(PLACEHOLDER)) names.add(match[1]!);
  }
  return [...names];
}

export interface Placeholders {
  values: Record<string, string>;
  typed: Record<string, Json>;
  carried: Array<[string, string]>;
}

const MIN_CARRIED_LENGTH = 8;

function responseValue(step: ScenarioStep, name: string, stepName: string, path: string, captures: ReadonlyMap<string, Capture>, source: 'headers' | 'body' | 'frames'): unknown {
  const missing = (what: string) => new Error(`${step.name}: {{${name}}} has no value: ${what}.`);
  const capture = captures.get(stepName);
  if (!capture) throw missing(`no step named "${stepName}" ran before it`);
  if (source === 'headers') {
    const value = 'body' in capture ? capture.rawHeaders?.get(path) : null;
    if (value == null) throw missing(`the response of "${stepName}" has no header ${path}`);
    return value;
  }
  let value: unknown;
  if (source === 'frames') {
    if (!('frames' in capture)) throw missing(`the response of "${stepName}" has no WebSocket frames`);
    value = capture.frames;
  } else {
    if (!('body' in capture) || capture.body.kind !== 'json') throw missing(`the response of "${stepName}" has no JSON body`);
    value = capture.body.value;
  }
  for (const token of path.match(PATH_TOKEN) ?? []) {
    const bracketed = token.startsWith('[');
    const key = bracketed ? token.slice(1, -1) : token;
    if (Array.isArray(value) && bracketed && /^\d+$/.test(key) && Number(key) < value.length) {
      value = value[Number(key)];
    } else if (isObject(value as Json) && Object.hasOwn(value as object, key)) {
      value = (value as Record<string, unknown>)[key];
    } else {
      throw missing(`the response of "${stepName}" has no ${path}`);
    }
  }
  return value;
}

export function resolvePlaceholders(server: StartedServer, step: ScenarioStep, captures: ReadonlyMap<string, Capture>, now: Date): Placeholders {
  const seeded: Record<string, string> = {
    username: server.credentials.username,
    password: server.credentials.password,
    projectDir: server.dirs.projectDir,
    workspaceDir: server.dirs.workspaceDir,
    token: server.token,
  };
  const resolved: Placeholders = { values: {}, typed: {}, carried: [] };
  for (const name of placeholderNames(step)) {
    const day = dayOf(name, now);
    const header = RESPONSE_HEADER.exec(name);
    const frame = RESPONSE_FRAME.exec(name);
    const reference = header ?? frame ?? RESPONSE_BODY.exec(name);
    if (day !== null) {
      resolved.values[name] = day;
    } else if (name in seeded) {
      resolved.values[name] = seeded[name];
    } else if (reference) {
      const stepName = reference[1]!;
      const value = responseValue(step, name, stepName, reference[2]!, captures, header ? 'headers' : frame ? 'frames' : 'body');
      if (typeof value !== 'string') resolved.typed[name] = value as Json;
      resolved.values[name] = typeof value === 'string' ? value : JSON.stringify(value);
      if (typeof value === 'string' && value.length >= MIN_CARRIED_LENGTH) resolved.carried.push([value, `{{${name}}}`]);
    }
  }
  return resolved;
}

const MADE_IDENTIFIER = /^(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|\d{16})$/i;
const PLAIN_KEY = /^\w+$/;

export function responseIdentifiers(stepName: string, body: Json): Array<[string, string]> {
  const found = new Map<string, string>();
  const visit = (value: Json, path: string): void => {
    if (typeof value === 'string') {
      if (MADE_IDENTIFIER.test(value) && !found.has(value)) found.set(value, `{{${stepName}.body${path}}}`);
      return;
    }
    if (Array.isArray(value)) {
      value.forEach((item, index) => visit(item, `${path}[${index}]`));
    } else if (isObject(value)) {
      for (const key of Object.keys(value).sort()) {
        if (PLAIN_KEY.test(key)) visit(value[key]!, `${path}.${key}`);
      }
    }
  };
  visit(body, '');
  return [...found];
}

export function expandPlaceholders(text: string, values: Record<string, string>): string {
  return text.replace(PLACEHOLDER, (match, name: string) => values[name] ?? match);
}

export function expandJson(value: Json, placeholders: Placeholders): Json {
  if (Array.isArray(value)) return value.map((item) => expandJson(item, placeholders));
  if (isObject(value)) {
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, expandJson(item, placeholders)]));
  }
  if (typeof value !== 'string') return value;
  const whole = WHOLE_VALUE.exec(value);
  if (whole && whole[1]! in placeholders.typed) return placeholders.typed[whole[1]!];
  return expandPlaceholders(value, placeholders.values);
}
