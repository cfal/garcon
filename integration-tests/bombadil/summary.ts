import { appendFileSync, existsSync, mkdirSync, readFileSync } from 'node:fs';
import { dirname } from 'node:path';
import type { ViewportSize } from './campaign-catalog.js';
import type { TraceSummary } from './trace.js';

export interface CampaignSummaryInput {
  backend: string;
  campaign: string;
  instrument: boolean;
  viewport: ViewportSize;
  durationMs: number;
  summary?: TraceSummary;
  failure?: string;
}

export interface CampaignSummaryRecord {
  backend: string;
  campaign: string;
  instrument: boolean;
  viewport: string;
  states: number | null;
  actions: number | null;
  actionsByKind: Record<string, number> | null;
  distinctTransitions: number | null;
  violations: number | null;
  maxCaptureGapMs: number | null;
  complete: boolean | null;
  durationMs: number;
  result: 'passed' | 'failed';
  failure?: string;
}

const MAX_MIX_KINDS = 8;
const MAX_SUMMARY_ROWS = 64;
const MAX_SUMMARY_FILE_CHARS = 131_072;

function escapeCell(value: string): string {
  return value.replaceAll('|', '\\|').replaceAll('`', "'").replace(/[\r\n\t]+/g, ' ').trim();
}

export function buildCampaignSummary(input: CampaignSummaryInput): CampaignSummaryRecord {
  const trace = input.summary;
  const lastComplete = trace?.observations.at(-1)?.complete;
  const record: CampaignSummaryRecord = {
    backend: input.backend.slice(0, 80),
    campaign: input.campaign.slice(0, 80),
    instrument: input.instrument,
    viewport: `${input.viewport.width}x${input.viewport.height}`,
    states: trace ? trace.states : null,
    actions: trace ? trace.actions : null,
    actionsByKind: trace ? Object.fromEntries(Object.entries(trace.actionsByKind).sort(([left], [right]) => left.localeCompare(right))) : null,
    distinctTransitions: trace ? trace.distinctTransitions : null,
    violations: trace ? trace.violations : null,
    maxCaptureGapMs: trace ? Math.max(0, Math.round(trace.maxCaptureGapMs)) : null,
    complete: typeof lastComplete === 'boolean' ? lastComplete : null,
    durationMs: Math.max(0, Math.round(input.durationMs)),
    result: input.failure === undefined ? 'passed' : 'failed',
  };
  if (input.failure !== undefined) record.failure = input.failure.slice(0, 400);
  return record;
}

function formatActionMix(kinds: Record<string, number> | null): string {
  if (kinds === null) return 'n/a';
  const entries = Object.entries(kinds)
    .filter(([, count]) => count > 0)
    .sort(([leftKind, leftCount], [rightKind, rightCount]) => rightCount - leftCount || leftKind.localeCompare(rightKind));
  if (!entries.length) return 'none';
  const shown = entries.slice(0, MAX_MIX_KINDS)
    .map(([kind, count]) => `${escapeCell(kind).slice(0, 60)}=${count}`)
    .join(', ');
  return entries.length > MAX_MIX_KINDS ? `${shown}, +${entries.length - MAX_MIX_KINDS} more` : shown;
}

function formatNumberCell(value: number | null): string {
  return value === null ? 'n/a' : String(value);
}

export function formatCampaignSummarySection(records: readonly CampaignSummaryRecord[], title: string): string {
  const lines = [
    `### ${escapeCell(title).slice(0, 120)}`,
    '',
  ];
  if (!records.length) {
    lines.push('No campaign summaries were recorded.');
    return lines.join('\n');
  }
  const bounded = records.slice(0, MAX_SUMMARY_ROWS);
  lines.push(
    '| Backend | Campaign | Viewport | Instrumented | States | Actions | Action mix | Distinct transitions | Violations | Max capture gap (ms) | Complete | Duration | Result |',
    '| --- | --- | --- | --- | ---: | ---: | --- | ---: | ---: | ---: | --- | --- | --- |',
  );
  for (const record of bounded) {
    const cells = [
      escapeCell(record.backend),
      escapeCell(record.campaign),
      escapeCell(record.viewport),
      record.instrument ? 'yes' : 'no',
      formatNumberCell(record.states),
      formatNumberCell(record.actions),
      formatActionMix(record.actionsByKind),
      formatNumberCell(record.distinctTransitions),
      formatNumberCell(record.violations),
      formatNumberCell(record.maxCaptureGapMs),
      record.complete === null ? 'n/a' : record.complete ? 'yes' : 'no',
      `${(record.durationMs / 1_000).toFixed(1)}s`,
      record.result,
    ];
    lines.push(`| ${cells.join(' | ')} |`);
  }
  if (records.length > MAX_SUMMARY_ROWS) {
    lines.push('', `_Showing first ${MAX_SUMMARY_ROWS} of ${records.length} campaigns._`);
  }
  const failed = bounded.filter(record => record.result === 'failed').slice(0, 8);
  if (failed.length) {
    lines.push('', 'Failed campaigns:');
    for (const record of failed) {
      lines.push(`- ${escapeCell(record.backend)} / ${escapeCell(record.campaign)} at ${escapeCell(record.viewport)} (instrumented: ${record.instrument ? 'yes' : 'no'}): ${escapeCell(record.failure ?? 'failed').slice(0, 200)}`);
    }
  }
  return lines.join('\n');
}

export function appendCampaignSummaryRecord(path: string, record: CampaignSummaryRecord): void {
  mkdirSync(dirname(path), { recursive: true });
  appendFileSync(path, `${JSON.stringify(record)}\n`, { mode: 0o600 });
}

export function readCampaignSummaryRecords(path: string): CampaignSummaryRecord[] {
  if (!existsSync(path)) return [];
  const text = readFileSync(path, 'utf8').slice(0, MAX_SUMMARY_FILE_CHARS);
  const records: CampaignSummaryRecord[] = [];
  for (const line of text.split('\n')) {
    if (!line.trim() || records.length >= MAX_SUMMARY_ROWS) continue;
    try {
      const parsed = JSON.parse(line) as CampaignSummaryRecord;
      if (parsed && typeof parsed === 'object' && typeof parsed.backend === 'string' && typeof parsed.campaign === 'string'
        && (parsed.result === 'passed' || parsed.result === 'failed')) {
        records.push(parsed);
      }
    } catch {
    }
  }
  return records;
}

if (import.meta.main) {
  const summaryFile = process.env.BOMBADIL_SUMMARY_FILE;
  const records = summaryFile ? readCampaignSummaryRecords(summaryFile) : [];
  const title = process.env.BOMBADIL_SUMMARY_TITLE ?? 'Bombadil campaign summary';
  const section = `${formatCampaignSummarySection(records, title)}\n`;
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, section, 'utf8');
  else process.stdout.write(section);
}
