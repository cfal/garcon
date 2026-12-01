import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { isRecord } from '../../../common/json.js';
import { parseLane, type Lane } from './suite-lanes.js';
import { loadSuiteTraces } from './suite-trace-check.js';
import { encodeTraceTests } from './trace-storage.js';
import { isStrictGolden, staleGolden, type TraceDifference } from './traces.js';
import type { Json } from './wildcard.js';

type Side = 'left' | 'right';
const prefix = 'ORIGINAL TRACE EVIDENCE ';
const originalStack = 'original,original,original';

interface TraceEvidence {
  lane: Lane;
  suite: string;
  side: Side;
  goldenSha256: string;
  matched: string[];
  unmatched: string[];
}

function currentTitles(goldens: Record<string, Json>): string[] {
  return Object.keys(goldens).filter(title => isStrictGolden(goldens[title]) && !staleGolden(goldens[title]));
}

const goldenDigest = (goldens: Record<string, Json>) => createHash('sha256').update(JSON.stringify(encodeTraceTests(goldens))).digest('hex');

export function originalTraceEvidence(lane: Lane, suite: string, side: Side, goldens: Record<string, Json>,
  traces: Record<string, Json>, problems: readonly TraceDifference[], originalPassed: boolean): string | undefined {
  const titles = currentTitles(goldens);
  if (!titles.length) return;
  const different = new Set(problems.filter(problem => problem.suite === suite).map(problem => problem.test));
  const matched = titles.filter(title => originalPassed && Object.hasOwn(traces, title) && !different.has(title));
  const passed = new Set(matched);
  const receipt: TraceEvidence = { lane, suite, side, goldenSha256: goldenDigest(goldens), matched,
    unmatched: titles.filter(title => !passed.has(title)) };
  return prefix + JSON.stringify(receipt);
}

function parseEvidenceRow(line: string, report: string, stacks: Record<Side, string>): TraceEvidence {
  const row: unknown = JSON.parse(line.slice(prefix.length));
  const titles = (value: unknown): value is string[] => Array.isArray(value) && value.every(title => typeof title === 'string');
  if (!isRecord(row) || typeof row.lane !== 'string' || typeof row.suite !== 'string'
    || (row.side !== 'left' && row.side !== 'right') || stacks[row.side] !== originalStack
    || typeof row.goldenSha256 !== 'string' || !/^[0-9a-f]{64}$/.test(row.goldenSha256)
    || !titles(row.matched) || !titles(row.unmatched)) throw new Error(`Invalid original trace evidence in ${report}`);
  return { lane: parseLane(row.lane), suite: row.suite, side: row.side, goldenSha256: row.goldenSha256,
    matched: row.matched, unmatched: row.unmatched };
}

export async function originalTraceCensus(repoRoot: string, commit: string, lanes: readonly Lane[], reports: readonly string[]) {
  if (!/^[0-9a-f]{40}$/.test(commit) || !reports.length) {
    throw new Error('Evidence census requires --commit with a full lowercase Git SHA and at least one report.');
  }
  const evidence = new Map<string, TraceEvidence[]>();
  const key = (lane: Lane, suite: string) => JSON.stringify([lane, suite]);
  for (const report of reports) {
    const text = await readFile(resolve(repoRoot, report), 'utf8');
    if (!text.startsWith(`# Suite parity at ${commit}\n`)) throw new Error(`Evidence SHA does not match ${commit}: ${report}`);
    if (/^Flake investigation:/m.test(text)) throw new Error(`Use first evidence reports, not a flake rerun: ${report}`);
    const stacks = /^Stacks \(controller, worker, CLI\): left=([a-z,]+); right=([a-z,]+)\. Bun /m.exec(text);
    if (!stacks) throw new Error(`Missing stack header: ${report}`);
    for (const line of text.split('\n')) {
      if (!line.startsWith(prefix)) continue;
      const row = parseEvidenceRow(line, report, { left: stacks[1]!, right: stacks[2]! });
      const id = key(row.lane, row.suite);
      const existing = evidence.get(id);
      if (existing) existing.push(row);
      else evidence.set(id, [row]);
    }
  }
  const lines: string[] = [];
  let complete = true;
  for (const lane of lanes) {
    const fixtures = await loadSuiteTraces(repoRoot, lane);
    let expected = 0, matched = 0, stale = 0;
    for (const [suite, goldens] of fixtures?.goldens ?? []) {
      const eligible = currentTitles(goldens);
      expected += eligible.length;
      for (const [title, trace] of Object.entries(goldens)) {
        if (!staleGolden(trace)) continue;
        stale++;
        expected++;
        lines.push(`TRACE CENSUS STALE ${lane} ${suite} :: ${title}`);
      }
      if (!eligible.length) continue;
      const digest = goldenDigest(goldens);
      const names = new Set(eligible);
      const seen = new Set<string>(), unmatched = new Set<string>();
      for (const row of evidence.get(key(lane, suite)) ?? []) {
        if (row.goldenSha256 !== digest) throw new Error(`Evidence golden digest differs for ${lane} ${suite}`);
        const titles = [...row.matched, ...row.unmatched];
        if (titles.length !== names.size || new Set(titles).size !== names.size || !titles.every(title => names.has(title))) {
          throw new Error(`Evidence does not account for every strict title in ${lane} ${suite}`);
        }
        for (const title of row.matched) seen.add(title);
        for (const title of row.unmatched) unmatched.add(title);
      }
      for (const title of eligible) {
        if (unmatched.has(title)) lines.push(`TRACE CENSUS UNMATCHED ${lane} ${suite} :: ${title}`);
        else if (!seen.has(title)) lines.push(`TRACE CENSUS MISSING ${lane} ${suite} :: ${title}`);
        else matched++;
      }
    }
    complete &&= expected === matched;
    lines.push(`TRACE CENSUS ${lane}: ${matched}/${expected} strict goldens matched on original; ${stale} stale`);
  }
  return { complete, lines };
}
