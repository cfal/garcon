#!/usr/bin/env bun
// Compares end-to-end suite outcomes between two controllers, test by test.
// Each argument is a JUnit report file or a directory of them, as written by
// `bun test --reporter=junit`. Exits non-zero when any test's outcome differs
// or a test ran under only one controller. See rust/README.md.

import { readdir, readFile, stat } from 'node:fs/promises';
import { join } from 'node:path';

export type Outcome = 'pass' | 'fail' | 'skip';
export type JunitReport = Map<string, Outcome[]>;

export interface JunitFailure {
  key: string;
  index: number;
  text: string;
}

interface PositionalPairing {
  test: string;
  paired: number;
  original: number;
  candidate: number;
}

const entities: Readonly<Record<string, string>> = { quot: '"', apos: "'", lt: '<', gt: '>', amp: '&' };
const decodeEntities = (text: string) => text.replace(/&(quot|apos|lt|gt|amp|#x[0-9a-fA-F]+|#\d+);/g, (entity, name: string) => {
  if (!name.startsWith('#')) return entities[name]!;
  const point = Number(name.startsWith('#x') ? `0${name.slice(1)}` : name.slice(1));
  return point <= 0x10ffff ? String.fromCodePoint(point) : entity;
});

function attribute(tag: string, name: string): string {
  return decodeEntities(new RegExp(`\\s${name}="([^"]*)"`).exec(tag)?.[1] ?? '');
}

export function junitTestKey(file: string, classname: string, name: string): string {
  return JSON.stringify([file, classname, name]);
}

export function junitTestIdentity(key: string): [file: string, classname: string, name: string] {
  return JSON.parse(key) as [string, string, string];
}

function testLabel(key: string): string {
  return junitTestIdentity(key).filter(Boolean).join(' > ');
}

export function occurrenceLabel(test: string, index: number, count: number): string {
  return count > 1 ? `${test} (occurrence ${index + 1})` : test;
}

// Groups by file, describe path, and name, retaining XML order within a group.
export function parseJunit(xml: string, failures?: JunitFailure[]): JunitReport {
  const outcomes: JunitReport = new Map();
  const testcase = /<testcase\b([^>]*?)(\/>|>([\s\S]*?)<\/testcase>)/g;
  for (const match of xml.matchAll(testcase)) {
    const tag = match[1];
    const body = match[3] ?? '';
    const key = junitTestKey(attribute(tag, 'file'), attribute(tag, 'classname'), attribute(tag, 'name'));
    const outcome: Outcome = /<(failure|error)\b/.test(body) ? 'fail' : /<skipped\b/.test(body) ? 'skip' : 'pass';
    const group = outcomes.get(key);
    if (failures && outcome === 'fail') {
      const match = /<(failure|error)\b([^>]*?)(?:\/>|>([\s\S]*?)<\/\1>)/.exec(body);
      const text = decodeEntities(match?.[3] ?? '').trim() || attribute(match?.[2] ?? '', 'message');
      failures.push({ key, index: group?.length ?? 0, text });
    }
    if (group) group.push(outcome);
    else outcomes.set(key, [outcome]);
  }
  return outcomes;
}

export async function readReports(path: string): Promise<JunitReport> {
  const files = (await stat(path)).isDirectory()
    ? (await readdir(path)).filter((name) => name.endsWith('.xml')).sort().map((name) => join(path, name))
    : [path];
  if (files.length === 0) throw new Error('No JUnit test cases found');
  const outcomes: JunitReport = new Map();
  for (const file of files) {
    const report = parseJunit(await readFile(file, 'utf8'));
    if (report.size === 0) throw new Error('No JUnit test cases found');
    for (const [key, group] of report) {
      if (outcomes.has(key)) throw new Error(`Duplicate JUnit test across reports: ${testLabel(key)}`);
      outcomes.set(key, group);
    }
  }
  return outcomes;
}

export function compareOutcomes(
  original: ReadonlyMap<string, readonly Outcome[]>,
  candidate: ReadonlyMap<string, readonly Outcome[]>,
  label = testLabel,
) {
  const keys = [...new Set([...original.keys(), ...candidate.keys()])].sort();
  let passedBoth = 0;
  const failedBoth: string[] = [];
  const skippedBoth: string[] = [];
  const differences = [];
  const positionalPairings: PositionalPairing[] = [];
  for (const key of keys) {
    const left = original.get(key) ?? [];
    const right = candidate.get(key) ?? [];
    const count = Math.max(left.length, right.length);
    const repeated = count > 1;
    const test = label(key);
    if (repeated) positionalPairings.push({ test, paired: Math.min(left.length, right.length), original: left.length, candidate: right.length });
    for (let index = 0; index < count; index++) {
      const expected = left.at(index);
      const actual = right.at(index);
      const occurrence = occurrenceLabel(test, index, count);
      if (expected !== actual) differences.push({
        test: occurrence,
        expected: expected ?? 'absent', actual: actual ?? 'absent',
      });
      else if (expected === 'pass') passedBoth++;
      else if (expected === 'fail') failedBoth.push(occurrence);
      else if (expected === 'skip') skippedBoth.push(occurrence);
    }
  }
  return { passedBoth, failedBoth, skippedBoth, differences, positionalPairings };
}

export function describePositionalPairing(pairing: PositionalPairing): string {
  return `${pairing.test}: paired ${pairing.paired} by position (original=${pairing.original}, candidate=${pairing.candidate})`;
}

function tally(outcomes: JunitReport): string {
  const counts = { pass: 0, fail: 0, skip: 0 };
  for (const group of outcomes.values()) for (const outcome of group) counts[outcome] += 1;
  return `${counts.pass + counts.fail + counts.skip} tests: ${counts.pass} pass, ${counts.fail} fail, ${counts.skip} skip`;
}

if (import.meta.main) {
  const [leftPath, rightPath] = Bun.argv.slice(2);
  if (!leftPath || !rightPath) {
    console.log('Usage: bun rust/parity/compare-junit.ts <original report or dir> <front-door report or dir>');
    process.exit(2);
  }
  const left = await readReports(leftPath);
  const right = await readReports(rightPath);
  console.log(`original:   ${tally(left)}`);
  console.log(`front door: ${tally(right)}`);
  const { passedBoth, failedBoth, skippedBoth, differences, positionalPairings } = compareOutcomes(left, right);
  for (const pairing of positionalPairings) console.log(describePositionalPairing(pairing));
  for (const { test, expected, actual } of differences) {
    console.log(`DIFFERS ${test}: original=${expected} front-door=${actual}`);
  }
  for (const test of failedBoth) console.log(`FAILED BOTH ${test}`);
  for (const test of skippedBoth) console.log(`SKIPPED BOTH ${test}`);
  console.log(`${passedBoth} passed in both, ${failedBoth.length} failed in both, ${skippedBoth.length} skipped in both, ${differences.length} differ.`);
  process.exit(differences.length || failedBoth.length ? 1 : 0);
}
