import assert from 'node:assert/strict';

export type RecordValue = Record<string, unknown>;

export function record(value: unknown, path: string): RecordValue {
  assert(value && typeof value === 'object' && !Array.isArray(value), `${path}: missing object`);
  return value as RecordValue;
}

export function array(value: unknown, path: string): unknown[] {
  assert(Array.isArray(value), `${path}: missing sample set`);
  return value;
}

export function flag(value: unknown, path: string): boolean {
  assert(typeof value === 'boolean', `${path}: invalid flag`);
  return value;
}

const message = (error: unknown) => error instanceof Error ? error.message : String(error);

export async function readBytes(path: string) {
  try {
    return await Bun.file(path).bytes();
  } catch (error) {
    throw new Error(`cannot read ${path}: ${message(error)}`);
  }
}

export function parseJson(bytes: Uint8Array, path: string): unknown {
  try {
    return JSON.parse(new TextDecoder().decode(bytes));
  } catch (error) {
    throw new Error(`invalid JSON in ${path}: ${message(error)}`);
  }
}

export async function runGateCli(name: string, run: () => Promise<void>) {
  try {
    await run();
  } catch (error) {
    console.error(`${name}: ${message(error)}`);
    process.exitCode = 1;
  }
}
