import { childPath, isObject, type Difference, type Json } from './wildcard.js';

const suites = new Set([
  'integration-tests/tests/server/pi-provider-failures.test.ts',
  'integration-tests/tests/server/pi-scripted-model.test.ts',
]);
const fields = ['preTokens', 'postTokens'] as const;
const maxDrift = 64;
type Row = Record<string, Json>;

function compactions(trace: Json | undefined): Map<string, Row> {
  const rows = new Map<string, Row>();
  if (!isObject(trace) || !isObject(trace.broadcasts)) return rows;
  function frames(series: Json, path: string) {
    if (!Array.isArray(series)) return;
    for (const [index, frame] of series.entries()) {
      if (!isObject(frame) || frame.type !== 'chat-messages' || !Array.isArray(frame.messages)) continue;
      for (const [rowIndex, row] of frame.messages.entries()) {
        if (isObject(row) && isObject(row.message) && row.message.type === 'compaction') {
          rows.set(`${childPath(path, index)}.messages[${rowIndex}].message`, row.message);
        }
      }
    }
  }
  for (const [group, value] of Object.entries(trace.broadcasts)) {
    const path = childPath('$.broadcasts', group);
    if (Array.isArray(value)) frames(value, path);
    else if (isObject(value)) for (const [socket, series] of Object.entries(value)) frames(series, childPath(path, socket));
  }
  return rows;
}

function replaceRows(value: Json, replacements: ReadonlyMap<Row, Row>): Json {
  if (Array.isArray(value)) return value.map(item => replaceRows(item, replacements));
  if (!isObject(value)) return value;
  return replacements.get(value) ?? Object.fromEntries(Object.entries(value).map(([key, item]) => [key, replaceRows(item, replacements)]));
}

export function alignPiCompactionEstimates(suite: string, samples: (Json | undefined)[]): {
  values: (Json | undefined)[];
  difference: Difference | null;
} {
  if (!suites.has(suite)) return { values: samples, difference: null };
  const rows = samples.map(compactions);
  for (const sample of rows) for (const [path, row] of sample) for (const field of fields) {
    const value = row[field];
    if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
      return { values: samples, difference: { path: childPath(path, field),
        kind: value === undefined ? 'missing' : typeof value === 'number' ? 'value' : 'type',
        expected: 'a non-negative integer Pi compaction estimate', actual: JSON.stringify(value) ?? '(absent)' } };
    }
  }
  const replacements = rows.map(() => new Map<Row, Row>());
  for (const [path, first] of rows[0] ?? []) {
    const peers = rows.map(sample => sample.get(path));
    if (!peers.every(row => row !== undefined)) continue;
    for (const field of fields) {
      // Pairwise stability prevents a cohort spanning twice the tolerance around the representative.
      const values = peers.map(row => row[field] as number);
      for (let i = 1; i < values.length; i++) for (let j = 0; j < i; j++) {
        if (Math.abs(values[i]! - values[j]!) > maxDrift) {
          return { values: samples, difference: { path: childPath(path, field), kind: 'value',
            expected: String(values[j]), actual: String(values[i]) } };
        }
      }
    }
    const deltaSign = (row: Row) => Math.sign((row.preTokens as number) - (row.postTokens as number));
    const changed = peers.find(row => deltaSign(row) !== deltaSign(first));
    if (changed) {
      return { values: samples, difference: { path, kind: 'value',
        expected: `preTokens/postTokens ordered as ${first.preTokens}/${first.postTokens}`,
        actual: `${changed.preTokens}/${changed.postTokens}` } };
    }
    peers.forEach((row, index) => {
      if (fields.some(field => row[field] !== first[field])) {
        replacements[index]!.set(row, { ...row, preTokens: first.preTokens!, postTokens: first.postTokens! });
      }
    });
  }
  return { values: samples.map((trace, index) => {
    const updates = replacements[index]!;
    return updates.size && isObject(trace) && isObject(trace.broadcasts)
      ? { ...trace, broadcasts: replaceRows(trace.broadcasts, updates) } : trace;
  }), difference: null };
}
