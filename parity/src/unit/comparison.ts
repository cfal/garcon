import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { visit } from 'jsonc-parser';
import { childPath, firstDifference, isObject, WILDCARD, type Difference, type Json } from '../wildcard.js';
import type { RecordedCase } from './cases.js';

type Relaxation = {
  unordered?: ReadonlySet<string>;
  errorName?: true;
  errorMessage?: true;
};

export type ComparisonPolicy = {
  relax?: ReadonlyMap<string, Relaxation>;
  legacyReturnedErrors?: ReadonlySet<string>;
  legacyEncodedRejections?: ReadonlySet<string>;
};

const marker = (value: Json) => isObject(value) ? value.$ : undefined;

function hasOrderableKeys(value: Json, wrappedObject = false): boolean {
  if (Array.isArray(value)) return value.some(item => hasOrderableKeys(item));
  if (!isObject(value)) return false;
  if (!wrappedObject && typeof value.$ === 'string') {
    return value.$ === 'object' && isObject(value.value) && hasOrderableKeys(value.value, true);
  }
  return Object.keys(value).length > 1 || Object.values(value).some(item => hasOrderableKeys(item));
}

function hasOrderableSubtree(value: Json, wanted: string, path = '$', wrappedObject = false): boolean {
  if (path === wanted) return hasOrderableKeys(value, wrappedObject);
  if (!wanted.startsWith(path)) return false;
  if (Array.isArray(value)) return value.some(item => hasOrderableSubtree(item, wanted, `${path}[*]`));
  return isObject(value) && Object.entries(value)
    .some(([name, item]) => hasOrderableSubtree(item, wanted, childPath(path, name),
      !wrappedObject && name === 'value' && value.$ === 'object'));
}

function strings(value: Json, field: string): ReadonlySet<string> {
  if (!Array.isArray(value) || value.length === 0) throw new Error(`${field} needs a nonempty list`);
  const names = new Set<string>();
  for (const name of value) {
    if (typeof name !== 'string' || !name.trim() || name === '*') {
      throw new Error(`${field} needs an explicit, nonempty name`);
    }
    if (names.has(name)) throw new Error(`${field}: duplicate ${name}`);
    names.add(name);
  }
  return names;
}

function relaxation(fn: string, value: Json, cases: readonly RecordedCase[]): Relaxation {
  if (!fn.trim() || fn === '*') throw new Error('relax needs an explicit function name');
  if (!isObject(value)) throw new Error(`relax: expected an object for ${fn}`);
  if (typeof value.reason !== 'string' || !value.reason.trim()) throw new Error(`relax: missing reason for ${fn}`);
  const rule: Relaxation = {};
  for (const [field, selector] of Object.entries(value)) {
    if (field === 'reason') continue;
    if (field === 'unordered') {
      rule.unordered = strings(selector, field);
      for (const path of rule.unordered) {
        if (!cases.some(entry => entry.fn === fn && hasOrderableSubtree(entry.result, path))) {
          throw new Error(`relax: no orderable result for ${fn} at ${path}`);
        }
      }
    } else if ((field === 'errorName' || field === 'errorMessage') && selector === true) {
      rule[field] = true;
    } else throw new Error(`relax: invalid ${field} for ${fn}`);
  }
  if (!Object.keys(rule).length) throw new Error(`relax: no relaxation for ${fn}`);
  return rule;
}

function parsePolicy(text: string): Json {
  const value = JSON.parse(text) as Json;
  const objects: Set<string>[] = [];
  visit(text, {
    onObjectBegin: () => { objects.push(new Set()); },
    onObjectProperty: key => {
      const keys = objects.at(-1)!;
      if (keys.has(key)) throw new Error(`duplicate policy key ${key}`);
      keys.add(key);
    },
    onObjectEnd: () => { objects.pop(); },
  });
  return value;
}

export async function readComparisonPolicy(directory: string, cases: readonly RecordedCase[]): Promise<ComparisonPolicy> {
  const path = join(directory, 'comparison.json');
  try {
    const value = parsePolicy(await readFile(path, 'utf8'));
    if (!isObject(value)) throw new Error('expected a comparison object');
    const policy: ComparisonPolicy = {};
    for (const [field, selectors] of Object.entries(value)) {
      if (field === 'relax') {
        if (!isObject(selectors) || !Object.keys(selectors).length) throw new Error('relax needs a nonempty function map');
        policy.relax = new Map(Object.entries(selectors).map(([fn, rule]) => [fn, relaxation(fn, rule, cases)]));
      } else if (field === 'legacyReturnedErrors' || field === 'legacyEncodedRejections') {
        const names = strings(selectors, field);
        for (const fn of names) {
          if (!cases.some(entry => entry.fn === fn && marker(entry.result) === 'error')) {
            throw new Error(`${field}: no applicable result for ${fn}`);
          }
        }
        policy[field] = names;
      } else throw new Error(`unknown comparison field: ${field}`);
    }
    for (const fn of policy.legacyReturnedErrors ?? []) {
      if (policy.legacyEncodedRejections?.has(fn)) throw new Error('legacy Error returns and encoded rejections must select different functions');
    }
    for (const [fn, rule] of policy.relax ?? []) {
      if ((rule.errorName || rule.errorMessage) && !cases.some(entry => entry.fn === fn
        && (marker(entry.result) === 'rejection' || (marker(entry.result) === 'error' && !policy.legacyReturnedErrors?.has(fn))))) {
        throw new Error(`relax: no rejection for ${fn}`);
      }
    }
    return policy;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return {};
    throw new Error(`${path}: ${error instanceof Error ? error.message : String(error)}`);
  }
}

function orderDifference(expected: Json, actual: Json, unordered?: ReadonlySet<string>, path = '$', pattern = '$'): Difference | null {
  if (unordered?.has(pattern)) return null;
  if (Array.isArray(expected) && Array.isArray(actual)) {
    for (const [index, item] of expected.entries()) {
      const difference = orderDifference(item, actual[index]!, unordered, childPath(path, index), `${pattern}[*]`);
      if (difference) return difference;
    }
  } else if (isObject(expected) && isObject(actual)) {
    const keys = Object.keys(expected);
    const actualKeys = Object.keys(actual);
    if (keys.length !== actualKeys.length || keys.some((key, index) => key !== actualKeys[index])) {
      return { path, kind: 'key-order', expected: JSON.stringify(keys), actual: JSON.stringify(actualKeys) };
    }
    for (const key of keys) {
      const difference = orderDifference(expected[key]!, actual[key]!, unordered, childPath(path, key), childPath(pattern, key));
      if (difference) return difference;
    }
  }
  return null;
}

function outcome(value: Json, legacyReturn: boolean, rule?: Relaxation): { rejected: boolean; value: Json } {
  if (!isObject(value)) return { rejected: false, value };
  if (value.$ === 'throw') return { rejected: true, value };
  if (value.$ === 'returned-error') return { rejected: false, value: { ...value, $: 'error' } };
  if (value.$ !== 'rejection' && (value.$ !== 'error' || legacyReturn)) return { rejected: false, value };
  const fields = { ...value, $: 'error' } as Record<string, Json>;
  if (rule?.errorName) delete fields.name;
  if (rule?.errorMessage) delete fields.message;
  return { rejected: true, value: fields };
}

export function compareUnitOutcome(entry: RecordedCase, result: Json, policy: ComparisonPolicy): Difference | null {
  if (entry.result === WILDCARD) return null;
  const rule = policy.relax?.get(entry.fn);
  const expected = outcome(entry.result, policy.legacyReturnedErrors?.has(entry.fn) ?? false, rule);
  const actual = outcome(result, false, rule);
  if (expected.rejected !== actual.rejected) {
    return { path: '$', kind: 'type', expected: expected.rejected ? 'rejected' : 'accepted', actual: actual.rejected ? 'rejected' : 'accepted' };
  }
  return firstDifference(expected.value, actual.value)
    ?? orderDifference(expected.value, actual.value, rule?.unordered);
}
