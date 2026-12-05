import { junitTestIdentity, junitTestKey, type JunitReport } from '../compare-junit.js';
import { originalOnlyTitle, type OriginalOnlyTest } from './suite-outcomes.js';
import { isObject, type Json } from './wildcard.js';

type Row = Record<string, Json>;
type Counts = { executed: number; declared?: number };
export type RepeatEvidence = ReadonlyMap<string, Counts>;
export type CapturedOccurrence = { number: number; rows: Row[] };

export function traceRepeatEvidence(suite: string, outcomes: JunitReport, declarations: readonly OriginalOnlyTest[]): RepeatEvidence {
  const file = suite.slice('integration-tests/'.length);
  const evidence = new Map<string, Counts>();
  for (const [key, results] of outcomes) {
    const [reportedFile, classname, name] = junitTestIdentity(key);
    if (reportedFile === file) {
      evidence.set([classname, name].filter(Boolean).join(' > '), { executed: results.filter(value => value !== 'skip').length });
    }
  }
  for (const entry of declarations) {
    if ((entry.occurrences ?? 1) <= 1) continue;
    const outcomesForDeclaration = outcomes.get(junitTestKey(file, entry.classname ?? '', entry.name)) ?? [];
    evidence.set(originalOnlyTitle(entry), {
      executed: outcomesForDeclaration.filter(value => value !== 'skip').length,
      declared: entry.occurrences,
    });
  }
  return evidence;
}

export function traceOccurrences(records: Json[], evidence: RepeatEvidence) {
  const titles = new Map<string, { row: Row; index: number }[]>();
  for (const [index, row] of records.entries()) {
    if (!isObject(row) || typeof row.test !== 'string') throw new Error('malformed raw trace row');
    const rows = titles.get(row.test) ?? [];
    rows.push({ row, index });
    titles.set(row.test, rows);
  }
  const captures = new Map<string, CapturedOccurrence[]>();
  const problems: string[] = [];
  for (const [title, rows] of titles) {
    const explicit = rows.some(({ row }) => Object.hasOwn(row, 'occurrence'));
    const receipt = evidence.get(title);
    const legacyRepeat = !explicit && ((receipt?.executed ?? 0) > 1 || (receipt?.declared ?? 0) > 1
      || rows.slice(1).some(({ row }) => row.order === 0));
    try {
      if (legacyRepeat && (!receipt?.declared || receipt.executed !== receipt.declared)) {
        throw new Error('legacy repeated title needs matching executed JUnit and original-only occurrence counts');
      }
      const blocks = new Map<number, { rows: Row[]; lastOrder: number; lastIndex: number }>();
      let occurrence = 1;
      for (const [i, { row, index }] of rows.entries()) {
        const { order } = row;
        if (typeof order !== 'number' || !Number.isSafeInteger(order) || order < 0) throw new Error('invalid capture ordinal');
        if (explicit) {
          if (typeof row.occurrence !== 'number' || !Number.isSafeInteger(row.occurrence) || row.occurrence < 1) {
            throw new Error('invalid or missing occurrence in explicit receipt');
          }
          occurrence = row.occurrence;
        } else if (legacyRepeat && order === 0 && i > 0) {
          occurrence++;
        }
        const block = blocks.get(occurrence) ?? { rows: [], lastOrder: -1, lastIndex: index - 1 };
        if (order === block.lastOrder) throw new Error(`duplicate receive ordinal ${order} in occurrence ${occurrence}`);
        if (order < block.lastOrder) throw new Error(`out-of-order receive ordinal ${order} in occurrence ${occurrence}`);
        // Only a complete block in capture order can witness a legacy restart.
        if (legacyRepeat && (order !== block.lastOrder + 1 || index !== block.lastIndex + 1)) {
          throw new Error(`incomplete legacy capture-order block in occurrence ${occurrence}`);
        }
        block.rows.push(row);
        block.lastOrder = order;
        block.lastIndex = index;
        blocks.set(occurrence, block);
      }
      const ordered = [...blocks].sort(([a], [b]) => a - b);
      if (ordered.some(([number], index) => number !== index + 1)) throw new Error('non-contiguous occurrence receipts');
      if ((legacyRepeat || (explicit && (ordered.length > 1 || (receipt?.executed ?? 0) > 1))) && receipt?.executed !== undefined
        && ordered.length !== receipt.executed) {
        throw new Error(`expected ${receipt.executed} executed occurrences, got ${ordered.length} capture blocks`);
      }
      captures.set(title, ordered.map(([number, block]) => ({ number, rows: block.rows })));
    } catch (error) {
      problems.push(`${title} at $.captureOrder: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
  return { captures, problems };
}
