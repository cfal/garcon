import type { Capture } from './capture.js';
import type { StartedServer } from './environment.js';
import type { ScenarioStep } from './scenario.js';
import { isObject, type Json } from './wildcard.js';

// `{{name}}` in a request stands for a value filled in when the step runs:
// a value of the server start (`token`, `projectDir`, ...), a day relative to
// the clock, or a value of an earlier step's response.

// What can stand between the braces. A name of an earlier step's response has
// the step's name in it, and step names use hyphens.
const NAME = String.raw`[\w~.\[\]-]+`;
export const PLACEHOLDER = new RegExp(String.raw`\{\{(${NAME})\}\}`, 'g');
const WHOLE_VALUE = new RegExp(`^\\{\\{(${NAME})\\}\\}$`);

// `{{<step>.body.<path>}}`: the value at `path` in the JSON body of the
// response to the step named `<step>`.
const RESPONSE_BODY = /^([\w~-]+)\.body\.(\w+(?:\[[\w.-]+\])?(?:\.\w+(?:\[[\w.-]+\])?)*)$/;
const RESPONSE_HEADER = /^([\w~-]+)\.headers\.([a-z0-9_.-]+)$/;
const RESPONSE_FRAME = /^([\w~-]+)\.frames(\[\d+\](?:\.\w+(?:\[[\w.-]+\])?)*)$/;
const PATH_TOKEN = /[^\.[\]]+|\[[\w.-]+\]/g;

const DAY_NAME = /^today(?:Plus(?<plus>\d+)|Minus(?<minus>\d+))?$/;
export const DAY_MS = 86_400_000;

// The placeholder of the day that many days from the run's day.
export function dayName(offset: number): string {
  return `{{${offset === 0 ? 'today' : offset > 0 ? `todayPlus${offset}` : `todayMinus${-offset}`}}}`;
}

// A day placeholder names a calendar day, in UTC, as `YYYY-MM-DD`: the form
// `GET /api/v1/usage` takes (common/usage.ts). Returns null for any other name.
export function dayOf(name: string, now: Date): string | null {
  const match = DAY_NAME.exec(name);
  if (!match) return null;
  const offset = Number(match.groups?.plus ?? 0) - Number(match.groups?.minus ?? 0);
  return new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate()) + offset * DAY_MS)
    .toISOString()
    .slice(0, 10);
}

// The days a run can find in a response, each with the placeholder that names
// it. The run's own day is always among them: whatever puts it in a response, a
// golden holding the date would go stale the next day. Every other day is only
// one the scenario's requests name, so a fixed date stays a fixed date.
export function dayPlaceholders(steps: readonly ScenarioStep[], now: Date): Array<[string, string]> {
  const names = new Set(['today']);
  for (const step of steps) {
    for (const name of placeholderNames(step)) {
      if (dayOf(name, now) !== null) names.add(name);
    }
  }
  return [...names].map((name) => [dayOf(name, now)!, `{{${name}}}`]);
}

// A day as a whole token: not the date of a timestamp, and not part of a
// longer number or range.
export function dayPattern(day: string): RegExp {
  return new RegExp(`(?<![\\d-])${day}(?![\\dT\\d-])`, 'g');
}

// Every text of a step in which a placeholder can stand.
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
  // The text each placeholder name stands for.
  values: Record<string, string>;
  // The placeholders that stand for a value which is not a string, for a JSON
  // body field whose whole value is the placeholder.
  typed: Record<string, Json>;
  // `[value, placeholder]`: values taken from earlier responses that later
  // responses must show under the placeholder.
  carried: Array<[string, string]>;
}

export class BlockedPlaceholder extends Error {
  constructor(readonly supplier: string) {
    super(`a required response from "${supplier}" is unported or blocked`);
  }
}

// A shorter value could be part of an unrelated word, so it is not looked for
// in later responses.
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

// Resolves every placeholder of a step. A placeholder that stands for a value
// of an earlier response must resolve in every run, so one that cannot fails
// the step instead of being sent as written.
export function resolvePlaceholders(server: StartedServer, step: ScenarioStep, captures: ReadonlyMap<string, Capture>, now: Date, unavailable?: ReadonlySet<string>): Placeholders {
  const seeded: Record<string, string> = {
    username: server.credentials.username,
    password: server.credentials.password,
    projectDir: server.dirs.projectDir,
    workspaceDir: server.dirs.workspaceDir,
    token: server.token,
  };
  const resolved: Placeholders = { values: {}, typed: {}, carried: [] };
  let blockedBy: string | undefined;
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
      if (unavailable?.has(stepName)) {
        blockedBy ??= stepName;
        continue;
      }
      const value = responseValue(step, name, stepName, reference[2]!, captures, header ? 'headers' : frame ? 'frames' : 'body');
      if (typeof value !== 'string') resolved.typed[name] = value as Json;
      resolved.values[name] = typeof value === 'string' ? value : JSON.stringify(value);
      if (typeof value === 'string' && value.length >= MIN_CARRIED_LENGTH) resolved.carried.push([value, `{{${name}}}`]);
    }
    // Any other `{{word}}` is the request's own text and is sent as written.
  }
  if (blockedBy !== undefined) throw new BlockedPlaceholder(blockedBy);
  return resolved;
}

// A UUID, or a chat ID, which is the time of its creation in microseconds.
const MADE_IDENTIFIER = /^(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|\d{16})$/i;
const PLAIN_KEY = /^\w+$/;

// `[value, placeholder]`: the identifiers a response made itself, each named
// by its step and the first path it appears at, with object keys in sorted
// order: a response's key order is not part of the contract. Wherever the
// server stores one, a recording shows the same placeholder, whether or not a
// later request named it.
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

// Expands the placeholders in a JSON body. A field whose whole value is one
// placeholder takes the value with its own type, so a number stays a number.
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
