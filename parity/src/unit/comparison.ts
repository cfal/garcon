import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { childPath, firstDifference, isObject, WILDCARD, type Difference, type Json } from '../wildcard.js';
import type { RecordedCase } from './cases.js';

const fields = ['orderedResults', 'exactErrorText', 'legacyReturnedErrors'] as const;
export type ComparisonPolicy = Partial<Record<typeof fields[number], ReadonlySet<string>>> & {
  unorderedResultFields?: ReadonlyMap<string, ReadonlySet<string>>;
};

const marker = (value: Json) => isObject(value) ? value.$ : undefined;
const selects = (names: ReadonlySet<string> | undefined, fn: string) =>
  names?.has('*') || names?.has(fn);

function hasOrderedKeys(value: Json): boolean {
  if (Array.isArray(value)) return value.some(hasOrderedKeys);
  return isObject(value) && (Object.keys(value).length > 1 || Object.values(value).some(hasOrderedKeys));
}

export async function readComparisonPolicy(directory: string, cases: readonly RecordedCase[]): Promise<ComparisonPolicy> {
  const path = join(directory, 'comparison.json');
  try {
    const value = JSON.parse(await readFile(path, 'utf8')) as Json;
    if (!isObject(value)) throw new Error('expected a comparison object');
    const policy: ComparisonPolicy = {};
    for (const [key, names] of Object.entries(value)) {
      if (key === 'unorderedResultFields') continue;
      const field = fields.find((field) => field === key);
      if (!field) throw new Error(`unknown comparison field: ${key}`);
      if (!Array.isArray(names) || names.length === 0) throw new Error(`${field} needs a nonempty function list`);
      const selectors = new Set<string>();
      for (const fn of names) {
        if (typeof fn !== 'string' || !fn.trim()) throw new Error(`${field} needs nonempty function names`);
        if (selectors.has(fn)) throw new Error(`${field}: duplicate selector ${fn}`);
        selectors.add(fn);
        if (fn === '*' && (names.length !== 1 || field === 'legacyReturnedErrors')) {
          throw new Error(`${field}: unexpected wildcard selector`);
        }
        const applies = (result: Json) => {
          if (field === 'orderedResults') return hasOrderedKeys(result);
          const kind = marker(result);
          return kind === 'error' || kind === (field === 'exactErrorText' ? 'rejection' : 'returned-error');
        };
        if (!cases.some((entry) => (fn === '*' || entry.fn === fn) && applies(entry.result))) {
          throw new Error(`${field}: no applicable result for ${fn}`);
        }
      }
      policy[field] = selectors;
    }
    if (Object.hasOwn(value, 'unorderedResultFields')) {
      const exceptions = value.unorderedResultFields;
      if (!isObject(exceptions) || !Object.keys(exceptions).length) {
        throw new Error('unorderedResultFields needs a nonempty function map');
      }
      const unordered = new Map<string, ReadonlySet<string>>();
      for (const [fn, names] of Object.entries(exceptions)) {
        if (!selects(policy.orderedResults, fn)) {
          throw new Error(`unorderedResultFields: ${fn} is not ordered`);
        }
        if (!Array.isArray(names) || !names.length) throw new Error('unorderedResultFields needs a nonempty field list');
        const excluded = new Set<string>();
        for (const name of names) {
          if (typeof name !== 'string') throw new Error('unorderedResultFields needs field names');
          if (excluded.has(name)) throw new Error(`unorderedResultFields: duplicate field ${fn}.${name}`);
          if (!cases.some(({ fn: candidate, result }) =>
            candidate === fn && isObject(result) && Object.hasOwn(result, name) && hasOrderedKeys(result[name]!))) {
            throw new Error(`unorderedResultFields: no applicable field ${fn}.${name}`);
          }
          excluded.add(name);
        }
        unordered.set(fn, excluded);
      }
      policy.unorderedResultFields = unordered;
    }
    return policy;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return {};
    throw new Error(`${path}: ${error instanceof Error ? error.message : String(error)}`);
  }
}

function orderDifference(expected: Json, actual: Json, unorderedFields?: ReadonlySet<string>, path = '$'): Difference | null {
  if (Array.isArray(expected) && Array.isArray(actual)) {
    for (const [index, item] of expected.entries()) {
      const difference = orderDifference(item, actual[index]!, undefined, childPath(path, index));
      if (difference) return difference;
    }
  } else if (isObject(expected) && isObject(actual)) {
    const keys = Object.keys(expected).filter((key) => Object.hasOwn(actual, key));
    const actualKeys = Object.keys(actual);
    if (keys.some((key, index) => key !== actualKeys[index])) {
      return { path, kind: 'order', expected: JSON.stringify(keys), actual: JSON.stringify(actualKeys) };
    }
    for (const key of keys) {
      if (unorderedFields?.has(key)) continue;
      const difference = orderDifference(expected[key]!, actual[key]!, undefined, childPath(path, key));
      if (difference) return difference;
    }
  }
  return null;
}

function outcome(value: Json, legacyReturn: boolean, keepMessage: boolean): { rejected: boolean; value: Json } {
  if (!isObject(value)) return { rejected: false, value };
  if (value.$ === 'throw') return { rejected: true, value };
  if (value.$ === 'returned-error') return { rejected: false, value: { ...value, $: 'error' } };
  if (value.$ !== 'rejection' && (value.$ !== 'error' || legacyReturn)) return { rejected: false, value };
  const fields = { ...value, $: 'error' } as Record<string, Json>;
  delete fields.name;
  if (!keepMessage) delete fields.message;
  return { rejected: true, value: fields };
}

export function compareUnitOutcome(entry: RecordedCase, result: Json, policy: ComparisonPolicy): Difference | null {
  if (entry.result === WILDCARD) return null;
  const keepMessage = selects(policy.exactErrorText, entry.fn) ?? false;
  const expected = outcome(entry.result, policy.legacyReturnedErrors?.has(entry.fn) ?? false, keepMessage);
  const actual = outcome(result, false, keepMessage);
  if (expected.rejected !== actual.rejected) {
    return { path: '$', kind: 'type', expected: expected.rejected ? 'rejected' : 'accepted', actual: actual.rejected ? 'rejected' : 'accepted' };
  }
  return firstDifference(expected.value, actual.value)
    ?? (selects(policy.orderedResults, entry.fn)
      ? orderDifference(expected.value, actual.value, policy.unorderedResultFields?.get(entry.fn))
      : null);
}
