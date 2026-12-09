// Summarises a `cargo llvm-cov report --json --summary-only` export by
// workspace crate, as a Markdown table and as JSON.
import { readFile, writeFile } from 'node:fs/promises';

export interface Counts {
  count: number;
  covered: number;
}

export interface CrateCoverage {
  crate: string;
  files: number;
  lines: Counts;
  functions: Counts;
  regions: Counts;
}

const KINDS = ['lines', 'functions', 'regions'] as const;

// The crate of a file under `<root>/crates/<crate>/`, or undefined for a file
// outside the workspace's crates.
function crateOf(filename: string, root: string): string | undefined {
  const prefix = `${root.replaceAll('\\', '/').replace(/\/+$/, '')}/`;
  const path = filename.replaceAll('\\', '/');
  if (!path.startsWith(prefix)) return undefined;
  return /^crates\/([^/]+)\//.exec(path.slice(prefix.length))?.[1];
}

function counts(value: unknown, where: string): Counts {
  const record = value as Partial<Counts> | null;
  if (!Number.isInteger(record?.count) || !Number.isInteger(record?.covered)) {
    throw new Error(`${where} has no integer count and covered`);
  }
  return { count: record!.count!, covered: record!.covered! };
}

export function summariseByCrate(report: unknown, root: string): CrateCoverage[] {
  const exported = report as { type?: unknown; data?: Array<{ files?: unknown }> } | null;
  if (exported?.type !== 'llvm.coverage.json.export' || !Array.isArray(exported.data)
    || exported.data.length !== 1 || !Array.isArray(exported.data[0].files)) {
    throw new Error('expected one llvm.coverage.json.export data entry with a files list');
  }
  const crates = new Map<string, CrateCoverage>();
  for (const file of exported.data[0].files as Array<{ filename?: unknown; summary?: Record<string, unknown> }>) {
    if (typeof file.filename !== 'string') throw new Error('a covered file has no filename');
    const crate = crateOf(file.filename, root);
    if (crate === undefined) continue;
    const entry = crates.get(crate) ?? {
      crate, files: 0,
      lines: { count: 0, covered: 0 }, functions: { count: 0, covered: 0 }, regions: { count: 0, covered: 0 },
    };
    entry.files += 1;
    for (const kind of KINDS) {
      const value = counts(file.summary?.[kind], `${file.filename} ${kind}`);
      entry[kind].count += value.count;
      entry[kind].covered += value.covered;
    }
    crates.set(crate, entry);
  }
  return [...crates.values()].sort((a, b) => a.crate.localeCompare(b.crate));
}

export function percent({ count, covered }: Counts): string {
  return count === 0 ? '-' : `${(100 * covered / count).toFixed(1)}%`;
}

function cell(counts: Counts): string {
  return `${percent(counts)} (${counts.covered}/${counts.count})`;
}

export function markdownTable(crates: CrateCoverage[]): string {
  const total: CrateCoverage = {
    crate: '**workspace**', files: 0,
    lines: { count: 0, covered: 0 }, functions: { count: 0, covered: 0 }, regions: { count: 0, covered: 0 },
  };
  for (const entry of crates) {
    total.files += entry.files;
    for (const kind of KINDS) {
      total[kind].count += entry[kind].count;
      total[kind].covered += entry[kind].covered;
    }
  }
  const rows = [...crates, total].map(entry =>
    `| ${entry.crate} | ${entry.files} | ${cell(entry.lines)} | ${cell(entry.functions)} | ${cell(entry.regions)} |`);
  return [
    '## Rust coverage by crate',
    '',
    '| Crate | Files | Lines | Functions | Regions |',
    '| --- | ---: | ---: | ---: | ---: |',
    ...rows,
    '',
  ].join('\n');
}

if (import.meta.main) {
  const [input, markdown, json, root = process.cwd()] = process.argv.slice(2);
  if (json === undefined || process.argv.length > 6) {
    throw new Error(
      'Usage: bun scripts/rust-coverage-summary.ts <report.json> <summary.md> <crates.json> [workspace root]');
  }
  const crates = summariseByCrate(JSON.parse(await readFile(input, 'utf8')), root);
  await writeFile(markdown, markdownTable(crates));
  await writeFile(json, `${JSON.stringify(crates, null, 2)}\n`);
}
