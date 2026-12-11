export type JsonPrimitive = string | number | boolean | null;

export type JsonValue = JsonPrimitive | JsonObject | readonly JsonValue[];

export interface JsonObject {
  readonly [key: string]: JsonValue;
}

const MAX_JSON_DEPTH = 3_072;
const JSON_TOKEN = /\\ud[89ab][\da-f]{2}\\ud[c-f][\da-f]{2}|(\\ud[89a-f][\da-f]{2})|\\.|[["\]{}]/gisu;

export function parseWellFormedJson(text: string): unknown {
  if (!text.isWellFormed()) throw new SyntaxError('JSON contains an unpaired surrogate.');
  let quoted = false;
  let depth = 0;
  for (const [token, loneSurrogate] of text.matchAll(JSON_TOKEN)) {
    if (loneSurrogate !== undefined) throw new SyntaxError('JSON contains an unpaired surrogate.');
    if (token === '"') {
      quoted = !quoted;
    } else if (!quoted) {
      if (token === '[' || token === '{') {
        depth += 1;
        if (depth > MAX_JSON_DEPTH) throw new SyntaxError('JSON recursion limit exceeded.');
      } else if (token === ']' || token === '}') {
        depth = Math.max(0, depth - 1);
      }
    }
  }
  return JSON.parse(text) as unknown;
}

export function stableJsonStringify(value: unknown): string {
  const serialized = JSON.stringify(value);
  if (serialized === undefined) {
    throw new TypeError('Value is not JSON serializable');
  }
  return JSON.stringify(sortJsonValue(JSON.parse(serialized) as JsonValue));
}

function sortJsonValue(value: JsonValue): JsonValue {
  if (Array.isArray(value)) return value.map(sortJsonValue);
  if (!isRecord(value)) return value;
  return Object.fromEntries(
    Object.keys(value)
      .sort()
      .map((key) => [key, sortJsonValue(value[key]!)]),
  );
}

export function isRecord(value: JsonValue | undefined): value is JsonObject;
export function isRecord(value: unknown): value is Record<string, unknown>;
export function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}
