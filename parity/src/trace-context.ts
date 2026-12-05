import { AsyncLocalStorage } from 'node:async_hooks';
import { relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { FixtureTraceAlias } from './trace-literals.js';

export interface TraceTest {
  suite: string;
  name: string;
  occurrence: number;
  next: number;
  ids: Map<string, string>;
  sockets: Map<symbol, number>;
  fixtureAliases: Map<string, FixtureTraceAlias>;
  readlineMarkers: Set<string>;
  pending: Promise<void>[];
  writes: Array<() => void>;
  finished: boolean;
}

const tests = new AsyncLocalStorage<TraceTest>();
const occurrences = new Map<string, Map<string, number>>();
let describePath: ReadonlyArray<{ label: string; suite: string }> = [];
const repoRoot = fileURLToPath(new URL('../..', import.meta.url));
let installed = false;

export function currentTraceTest(): TraceTest | undefined {
  return tests.getStore();
}

function registrationFile(): string {
  const path = new Error().stack?.match(/(?:\(|\bat )([^()\n]+\.(?:test|suite)\.[cm]?[jt]sx?):\d+(?::\d+)?/)?.[1];
  if (!path) {
    // Bun can invoke a conditional or parameterized describe from a native frame.
    const parent = describePath.at(-1);
    if (parent) return parent.suite;
    throw new Error('Cannot identify the suite registering a traced test');
  }
  const suite = relative(repoRoot, path.startsWith('file:') ? fileURLToPath(path) : path);
  if (suite.startsWith('../')) throw new Error('Traced suites must be inside the repository');
  return suite;
}

type Call = (...args: any[]) => any;

function parameterizedName(label: string, index: number, args: unknown[]): string {
  // Bun formats placeholders in one pass and doesn't append unconsumed arguments.
  let next = 0;
  return label.replace(/\$([\w$]+(?:\.[\w$]+)*)|%([sidfjop#%])/g, (token, path?: string, specifier?: string) => {
    if (path !== undefined) {
      if (/^\d/.test(path) || args[0] === null || typeof args[0] !== 'object') return token;
      let value: unknown = args[0];
      for (const key of path.split('.')) {
        if (value === null || typeof value !== 'object' || !Object.hasOwn(value, key)) return token;
        value = Reflect.get(value, key);
      }
      return value == null ? token : typeof value === 'string' ? value : Bun.inspect(value);
    }
    if (next >= args.length) return token;
    if (specifier === '#') return String(index);
    if (specifier === '%') return '%';
    const value = args[next++];
    switch (specifier) {
      case 's': return typeof value === 'string' ? value : token;
      case 'i': return Number.isInteger(value) ? String(value) : token;
      case 'd':
      case 'f': return typeof value === 'number' ? String(value) : token;
      case 'j':
      case 'o': return JSON.stringify(value) ?? 'undefined';
      case 'p': return Bun.inspect(value);
      default: return token;
    }
  });
}

function wrapDescribe(original: Call, parameterized = false): Call {
  return new Proxy(original, {
    apply(target, receiver, [label, callback, ...options]) {
      if (typeof label !== 'string' || typeof callback !== 'function') return Reflect.apply(target, receiver, [label, callback, ...options]);
      const suite = registrationFile();
      const prefix = describePath;
      let index = 0;
      return Reflect.apply(target, receiver, [label, function (this: unknown, ...args: unknown[]) {
        const previous = describePath;
        describePath = [...prefix, { label: parameterized ? parameterizedName(label, index++, args) : label, suite }];
        try {
          return callback.apply(this, args);
        } finally {
          describePath = previous;
        }
      }, ...options]);
    },
    get(target, property, receiver) {
      const fn = Reflect.get(target, property, receiver);
      if (typeof fn !== 'function') return fn;
      if (property === 'each') return (...args: unknown[]) => wrapDescribe(Reflect.apply(fn, target, args), true);
      if (['if', 'skipIf', 'todoIf'].includes(String(property))) {
        return (...args: unknown[]) => wrapDescribe(Reflect.apply(fn, target, args), parameterized);
      }
      return ['only', 'skip', 'todo'].includes(String(property)) ? wrapDescribe(fn, parameterized) : fn;
    },
  });
}

function wrapTest(original: Call, onFinished: (hook: () => Promise<unknown>) => void, parameterized = false): Call {
  return new Proxy(original, {
    apply(target, receiver, [label, callback, ...options]) {
      if (typeof label !== 'string' || typeof callback !== 'function') return Reflect.apply(target, receiver, [label, callback, ...options]);
      const suite = registrationFile();
      const prefix = describePath.map((scope) => scope.label);
      let index = 0;
      const wrapped = function (this: unknown, ...args: unknown[]) {
        const title = parameterized ? parameterizedName(label, index++, args) : label;
        const name = [...prefix, title].join(' > ');
        const titles = occurrences.get(suite) ?? new Map<string, number>();
        occurrences.set(suite, titles);
        const occurrence = (titles.get(name) ?? 0) + 1;
        titles.set(name, occurrence);
        const test: TraceTest = {
          suite, name, occurrence, next: 0, ids: new Map(), sockets: new Map(), fixtureAliases: new Map(),
          readlineMarkers: new Set(), pending: [], writes: [], finished: false,
        };
        onFinished(async () => {
          try {
            await Promise.all(test.pending);
            // HTTP bodies can finish out of order; IDs are assigned as the trace is written.
            for (const write of test.writes) write?.();
          } finally {
            test.finished = true;
            test.writes.length = 0;
            test.pending.length = 0;
            test.ids.clear();
            test.sockets.clear();
            test.fixtureAliases.clear();
            test.readlineMarkers.clear();
          }
        });
        return tests.run(test, () => callback.apply(this, args));
      };
      if (!parameterized && callback.length > 0) Object.defineProperty(wrapped, 'length', { value: callback.length });
      return Reflect.apply(target, receiver, [label, wrapped, ...options]);
    },
    get(target, property, receiver) {
      const fn = Reflect.get(target, property, receiver);
      if (typeof fn !== 'function') return fn;
      if (property === 'each') return (...args: unknown[]) => wrapTest(Reflect.apply(fn, target, args), onFinished, true);
      if (['if', 'skipIf', 'todoIf'].includes(String(property))) {
        return (...args: unknown[]) => wrapTest(Reflect.apply(fn, target, args), onFinished, parameterized);
      }
      return ['only', 'skip', 'todo', 'concurrent', 'serial', 'failing'].includes(String(property)) ? wrapTest(fn, onFinished, parameterized) : fn;
    },
  });
}

export async function installTraceTestContext(): Promise<void> {
  if (installed || !process.env.GARCON_TEST_TRACE_DIR) return;
  installed = true;
  const bun = await import('bun:test');
  const original = { ...bun };
  const test = wrapTest(original.test, original.onTestFinished);
  bun.mock.module('bun:test', () => ({ ...original, test, it: test, describe: wrapDescribe(original.describe) }));
}
