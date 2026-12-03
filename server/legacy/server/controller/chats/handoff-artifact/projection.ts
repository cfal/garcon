import {
  CHAT_HANDOFF_ARTIFACT_EXCLUSION_CATEGORIES,
  type ChatHandoffArtifactExclusionCategory,
} from '../../../../../../common/chat-handoff-artifact-contracts.js';
import {
  isToolUseMessage,
  type ChatMessage,
  type ToolUseChatMessage,
} from '../../../../../../common/chat-types.js';
import { isHandoffSummaryNoticeDetail } from '../../../../../../common/transcript-notice-details.js';
import {
  projectionPriorityLevel,
  selectPrioritizedProjection,
  type PrioritizedProjectionEntry,
} from '../../../../../../common/transcript-projection.js';
import { isPublicationGapMessage, projectToolUseSummary } from '../../../../../../common/transcript-seed.js';
import type { TranscriptExportEntry } from '../../ledger/export-fold.js';
import {
  redactDataUrl,
  textSafe,
  transcriptExportEntryCliPresentation,
  xmlAttribute,
  xmlText,
} from '../transcript-export/values.js';
import type {
  HandoffArtifactAttribute,
  HandoffArtifactDocumentNode,
  HandoffArtifactSelection,
  HandoffArtifactSourceEntry,
  HandoffArtifactSourceFold,
  RenderedHandoffArtifactEntry,
} from './model.js';

export const HANDOFF_ARTIFACT_BODY_MAX_CHARS = 4_000;

interface ProjectionAdapter extends PrioritizedProjectionEntry {
  readonly source: HandoffArtifactSourceEntry;
  readonly fullXml: string;
}

export function foldHandoffArtifactEntries(
  entries: readonly TranscriptExportEntry[],
): HandoffArtifactSourceFold {
  const source: HandoffArtifactSourceEntry[] = [];
  const excludedCounts = new Map<ChatHandoffArtifactExclusionCategory, number>();
  let hasPublicationGap = false;
  let turn = -1;
  for (const entry of entries) {
    if (entry.kind === 'message' && isPublicationGapMessage(entry.message)) {
      hasPublicationGap = true;
    }
    if (entry.kind !== 'message' || !isEligibleMessage(entry.message)) {
      excludedCounts.set(entry.category, (excludedCounts.get(entry.category) ?? 0) + 1);
      continue;
    }
    const message = entry.message;
    if (message.type === 'user-message' || turn < 0) turn += 1;
    const projected = projectEntry(entry, turn);
    if (projected === null) {
      throw new Error(`Eligible handoff artifact message cannot be projected: ${message.type}`);
    }
    source.push(projected);
  }
  return {
    entries: source,
    hasPublicationGap,
    sourceEntryCount: entries.length,
    eligibleEntryCount: source.length,
    excludedEntryCounts: CHAT_HANDOFF_ARTIFACT_EXCLUSION_CATEGORIES.flatMap((category) => {
      const count = excludedCounts.get(category) ?? 0;
      return count === 0 ? [] : [{ category, count }];
    }),
  };
}

export function selectHandoffArtifactEntries(input: {
  readonly entries: readonly HandoffArtifactSourceEntry[];
  readonly maximumCost: number;
  readonly cost: (text: string) => number;
}): HandoffArtifactSelection {
  const adapters = input.entries.map((source): ProjectionAdapter => {
    const fullXml = renderHandoffArtifactEntry(source);
    return {
      source,
      fullXml,
      level: source.level,
      turn: source.turn,
      text: fullXml,
      refit: (maximumCost, cost) => refitHandoffArtifactEntry(source, maximumCost, cost),
    };
  });
  const projection = input.maximumCost <= 0
    ? null
    : selectPrioritizedProjection({
      entries: adapters,
      turnCount: input.entries.length === 0 ? 0 : input.entries.at(-1)!.turn + 1,
      maximumCost: input.maximumCost,
      truncationMarkerCost: input.cost('    <gap omitted-entries="1"/>\n'),
      cost: (text) => input.cost(`${text}\n`),
      recentTurnsVerbatim: 3,
    });
  const selected = projection?.selected ?? [];
  const selectedByOrdinal = new Map<number, RenderedHandoffArtifactEntry>();
  for (const entry of selected) {
    selectedByOrdinal.set(entry.source.ordinal, {
      source: entry.source,
      xml: entry.text,
      abridged: entry.source.abridged || entry.text !== entry.fullXml,
    });
  }
  const nodes = interleaveGaps(input.entries, selectedByOrdinal);
  const includedEntryCount = selectedByOrdinal.size;
  const budgetOmittedEntryCount = input.entries.length - includedEntryCount;
  const abridgedEntryCount = [...selectedByOrdinal.values()]
    .filter((entry) => entry.abridged).length;
  const gapCount = nodes.filter((node) => node.kind === 'gap').length;
  return {
    nodes,
    admissionCost: projection?.admissionCost ?? 0,
    includedEntryCount,
    budgetOmittedEntryCount,
    abridgedEntryCount,
    gapCount,
    projectionTruncated: budgetOmittedEntryCount > 0 || abridgedEntryCount > 0,
  };
}

export function renderHandoffArtifactEntry(
  source: HandoffArtifactSourceEntry,
  body = source.body,
  abridged = source.abridged,
): string {
  const attributes = [
    `ordinal="${source.ordinal}"`,
    ...source.attributes.map(({ name, value }) => `${name}="${xmlAttribute(value)}"`),
    ...(abridged ? ['abridged="true"'] : []),
  ].join(' ');
  if (body === null) return `    <${source.tag} ${attributes}/>`;
  return [
    `    <${source.tag} ${attributes}>`,
    `      <text>${xmlText(body)}</text>`,
    `    </${source.tag}>`,
  ].join('\n');
}

function isEligibleMessage(message: ChatMessage): boolean {
  return message.type === 'user-message'
    || message.type === 'assistant-message'
    || message.type === 'command-output'
    || message.type === 'command-result'
    || message.type === 'compaction'
    || message.type === 'agent-switch'
    || isToolUseMessage(message)
    || (message.type === 'transcript-notice'
      && isHandoffSummaryNoticeDetail(message.detail));
}

function projectEntry(
  entry: Extract<TranscriptExportEntry, { readonly kind: 'message' }>,
  turn: number,
): HandoffArtifactSourceEntry | null {
  const { ordinal, message } = entry;
  if (isToolUseMessage(message)) {
    return sourceEntry({
      ordinal,
      turn,
      level: projectionPriorityLevel(message.type),
      tag: 'tool-call',
      attributes: [{ name: 'type', value: message.type }],
      ...toolSummaryBody(message),
    });
  }
  switch (message.type) {
    case 'command-output':
    case 'command-result': {
      const body = artifactBody(message.content);
      return sourceEntry({
        ordinal,
        turn,
        level: projectionPriorityLevel(message.type),
        tag: message.type,
        attributes: message.type === 'command-output'
          ? [{ name: 'channel', value: message.channel }, { name: 'format', value: message.format }]
          : [{ name: 'outcome', value: message.result.outcome }],
        body: body.text,
        abridged: body.abridged,
      });
    }
    case 'user-message': {
      const body = artifactBody(message.content);
      const presentation = transcriptExportEntryCliPresentation(entry);
      const attributes: HandoffArtifactAttribute[] = [];
      if (message.metadata?.contentMode === 'literal') {
        attributes.push({ name: 'content-mode', value: 'literal' });
      }
      if (presentation !== null) {
        attributes.push({ name: 'origin', value: presentation.origin });
        if (presentation.style !== undefined) {
          attributes.push({ name: 'style', value: presentation.style });
        }
        if (presentation.title !== undefined) {
          attributes.push({ name: 'title', value: presentation.title });
        }
      }
      return sourceEntry({
        ordinal,
        turn,
        level: projectionPriorityLevel(message.type),
        tag: 'user',
        attributes,
        body: body.text,
        abridged: body.abridged || (message.images?.length ?? 0) > 0,
      });
    }
    case 'assistant-message': {
      const body = artifactBody(message.content);
      return sourceEntry({
        ordinal,
        turn,
        level: projectionPriorityLevel(message.type),
        tag: 'assistant',
        body: body.text,
        abridged: body.abridged,
      });
    }
    case 'compaction': {
      const body = artifactBody(message.summary);
      return sourceEntry({
        ordinal,
        turn,
        level: projectionPriorityLevel('assistant-message'),
        tag: 'compaction',
        attributes: [{ name: 'trigger', value: message.trigger }],
        body: body.text,
        abridged: body.abridged,
      });
    }
    case 'agent-switch':
      return sourceEntry({
        ordinal,
        turn,
        level: projectionPriorityLevel('assistant-message'),
        tag: 'handoff',
        attributes: [
          { name: 'from-agent', value: message.fromAgentId },
          { name: 'to-agent', value: message.toAgentId },
          ...(message.fromModel === undefined
            ? []
            : [{ name: 'from-model', value: message.fromModel }]),
          ...(message.toModel === undefined
            ? []
            : [{ name: 'to-model', value: message.toModel }]),
        ],
        body: null,
        abridged: false,
      });
    case 'transcript-notice': {
      if (!isHandoffSummaryNoticeDetail(message.detail)) return null;
      const body = artifactBody(message.content);
      return sourceEntry({
        ordinal,
        turn,
        level: projectionPriorityLevel('assistant-message'),
        tag: 'notice',
        attributes: [{ name: 'type', value: 'handoff-summary' }],
        body: body.text,
        abridged: body.abridged,
      });
    }
    default:
      return null;
  }
}

function sourceEntry(input: Omit<HandoffArtifactSourceEntry, 'attributes'> & {
  readonly attributes?: readonly HandoffArtifactAttribute[];
}): HandoffArtifactSourceEntry {
  return { ...input, attributes: input.attributes ?? [] };
}

function artifactBody(value: string): { readonly text: string; readonly abridged: boolean } {
  const redacted = redactDataUrl(value);
  const safe = textSafe(redacted);
  const capped = codeUnitSafePrefix(safe, HANDOFF_ARTIFACT_BODY_MAX_CHARS);
  return {
    text: capped.text,
    abridged: redacted !== value || capped.abridged,
  };
}

function toolSummaryBody(message: ToolUseChatMessage): Pick<HandoffArtifactSourceEntry, 'body' | 'abridged' | 'prefixBeforeLiteral'> {
  if (message.type === 'schedule-tool-use' || message.type === 'antigravity-enter-plan-mode-tool-use'
      || message.type === 'antigravity-exit-plan-mode-tool-use') {
    // Native reports can carry Markdown destinations that extend past the summary boundary.
    const summary = projectToolUseSummary(message, redactDataUrl);
    const prefix = summary.prefixBeforeLiteral;
    return { body: textSafe(summary.text) || null, prefixBeforeLiteral: prefix === undefined ? undefined : textSafe(prefix), abridged: summary.abridged };
  }
  const summary = projectToolUseSummary(message);
  const body = artifactBody(summary.text);
  return { body: body.text || null, abridged: summary.abridged || body.abridged };
}

function codeUnitSafePrefix(
  value: string,
  maximum: number,
): { readonly text: string; readonly abridged: boolean } {
  if (value.length <= maximum) return { text: value, abridged: false };
  const suffix = '...';
  const codePoints = Array.from(value);
  let low = 0;
  let high = codePoints.length;
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    if (codePoints.slice(0, middle).join('').length + suffix.length <= maximum) low = middle;
    else high = middle - 1;
  }
  return { text: `${codePoints.slice(0, low).join('')}${suffix}`, abridged: true };
}

function refitHandoffArtifactEntry(
  source: HandoffArtifactSourceEntry,
  maximumCost: number,
  cost: (text: string) => number,
): string {
  const full = renderHandoffArtifactEntry(source);
  if (cost(full) <= maximumCost) return full;
  if (source.body === null) return '';
  const suffix = '...';
  if (cost(renderHandoffArtifactEntry(source, suffix, true)) > maximumCost) return '';
  const codePoints = Array.from(source.prefixBeforeLiteral ?? source.body);
  let low = 0;
  let high = codePoints.length;
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    const candidate = `${codePoints.slice(0, middle).join('')}${suffix}`;
    if (cost(renderHandoffArtifactEntry(source, candidate, true)) <= maximumCost) low = middle;
    else high = middle - 1;
  }
  return renderHandoffArtifactEntry(
    source,
    `${codePoints.slice(0, low).join('')}${suffix}`,
    true,
  );
}

function interleaveGaps(
  source: readonly HandoffArtifactSourceEntry[],
  selected: ReadonlyMap<number, RenderedHandoffArtifactEntry>,
): HandoffArtifactDocumentNode[] {
  const nodes: HandoffArtifactDocumentNode[] = [];
  let index = 0;
  let previousOrdinal: number | null = null;
  while (index < source.length) {
    const entry = selected.get(source[index].ordinal);
    if (entry) {
      nodes.push({ kind: 'entry', entry });
      previousOrdinal = entry.source.ordinal;
      index += 1;
      continue;
    }
    const omittedStart = index;
    while (index < source.length && !selected.has(source[index].ordinal)) index += 1;
    const nextOrdinal = index < source.length ? source[index].ordinal : null;
    nodes.push({
      kind: 'gap',
      gap: {
        afterOrdinal: previousOrdinal,
        beforeOrdinal: nextOrdinal,
        omittedEligibleEntryCount: index - omittedStart,
      },
    });
  }
  return nodes;
}
