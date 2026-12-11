import crypto from 'node:crypto';
import { hasSchedulePrompt, toolScheduleTitle, toolScheduleOptions, type ToolScheduleRequest } from './tool-schedule.js';
import type { ChatMessage, PlanStep, TodoItem, ToolUseChatMessage } from './chat-types.js';
import { AssistantMessage, UserMessage, isToolUseMessage } from './chat-types.js';
import {
  projectionPriorityLevel,
  selectPrioritizedProjection,
  type PrioritizedProjectionEntry,
} from './transcript-projection.js';

export const SEED_CONTEXT_OPEN = '<carried-context>';
export const SEED_CONTEXT_CLOSE = '</carried-context>';
export const CARRIED_CONTEXT_VERSION = 3 as const;

export const CARRYOVER_INJECTION_MAX_CHARS = 250_000;

const CARRIED_CONTEXT_OPEN_PREFIX = '<carried-context';
const CARRIED_CONTEXT_PREAMBLE =
  'Previous conversation context follows. Continue from it without repeating it.';
const LEGACY_SEED_MAX_CHARS = 12_000;
const TOOL_SUMMARY_MAX_CHARS = 200;
const MESSAGE_PROJECTION_MAX_CHARS = 4_000;
const PROJECTED_BODY_MAX_CHARS = MESSAGE_PROJECTION_MAX_CHARS * 2;
const TRUNCATION_ELEMENT = '    <earlier-turns-truncated/>';
const PUBLICATION_GAP_ELEMENT = '    <publication-gap>Some earlier output was not delivered. Retained command results do not establish complete output.</publication-gap>';
export const RECENT_TURNS_VERBATIM = 3;

const READ_LEVEL = 2;
const EDIT_LEVEL = 3;
const AGGREGATED_READS = new Set(['read-tool-use']);
const AGGREGATED_EDITS = new Set(['edit-tool-use', 'write-tool-use', 'apply-patch-tool-use']);

export interface NativeSeedReceipt {
  readonly agentSessionId: string;
  readonly placement: 'user-prefix' | 'provider-context';
  readonly format: 'v3-xml' | 'v2-xml' | 'v1-marker' | 'legacy-v0';
  readonly codeUnitLength: number;
  readonly sha256: string;
}

type ProjectedEntry = PrioritizedProjectionEntry;

export interface CarriedContext {
  readonly prefix: string;
  readonly summaryTruncated?: boolean;
}

export interface ProjectionCostBudget {
  readonly maximumCost: number;
  cost(text: string): number;
}

export interface CostedCarriedContext extends CarriedContext {
  readonly admissionCost: number;
}

interface PreparedCarryoverProjection {
  readonly opening: string;
  readonly closing: string;
  readonly summaryElement: string;
  readonly turns: readonly (readonly ChatMessage[])[];
  readonly entries: readonly ProjectedEntry[];
  readonly body: string;
  readonly full: string;
}

export type SanitizeCarriedContextResult =
  | { readonly kind: 'not-applicable'; readonly messages: readonly ChatMessage[] }
  | { readonly kind: 'stripped-exact'; readonly messages: readonly ChatMessage[] }
  | { readonly kind: 'absent'; readonly messages: readonly ChatMessage[] }
  | {
      readonly kind: 'mismatch';
      readonly messages: readonly ChatMessage[];
      readonly reason: string;
    };

export function createCarryoverTranscript(
  messages: readonly ChatMessage[],
  maxChars: number,
  options: { readonly summary?: string } = {},
): CarriedContext | null {
  const prepared = prepareCarryoverProjection(messages, options);
  if (!prepared) return null;
  const { opening, closing, summaryElement, turns, entries, body, full } = prepared;
  if (maxChars <= 0 || full.length <= maxChars) return { prefix: full };

  const truncatedMinimum = `${opening}\n${TRUNCATION_ELEMENT}\n${closing}`;
  if (truncatedMinimum.length > maxChars) {
    throw new RangeError(`Carried-context budget must be at least ${truncatedMinimum.length} characters`);
  }

  const frame = opening.length + closing.length + 2 + TRUNCATION_ELEMENT.length + 1;
  const reserved = entries.length > 0 ? body.length + 1 : 0;
  const fittedSummary = options.summary
    ? fitElement(
      '    <summary>',
      options.summary.trim(),
      '</summary>',
      Math.max(0, maxChars - frame - reserved),
    )
    : '';
  const truncatedLead = fittedSummary ? `${fittedSummary}\n` : '';
  const available = Math.max(0, maxChars - opening.length - closing.length - 2 - truncatedLead.length);
  const selection = selectPrioritizedProjection({
    entries,
    turnCount: turns.length,
    maximumCost: available,
    truncationMarkerCost: TRUNCATION_ELEMENT.length,
    cost: codeUnitEntryCost,
    recentTurnsVerbatim: RECENT_TURNS_VERBATIM,
  });
  return {
    prefix: `${opening}\n${truncatedLead}${[TRUNCATION_ELEMENT, ...selection.selected.map((entry) => entry.text)].join('\n')}\n${closing}`,
    summaryTruncated: fittedSummary !== summaryElement,
  };
}

export function createCarryoverTranscriptWithinCost(
  messages: readonly ChatMessage[],
  budget: ProjectionCostBudget,
  options: { readonly summary?: string } = {},
): CostedCarriedContext | null {
  if (!Number.isFinite(budget.maximumCost) || budget.maximumCost <= 0) return null;
  const prepared = prepareCarryoverProjection(messages, options);
  if (!prepared) return null;
  const { opening, closing, summaryElement, turns, entries, body, full } = prepared;
  const fullCost = budget.cost(full);
  if (fullCost <= budget.maximumCost) return { prefix: full, admissionCost: fullCost };

  const truncatedMinimum = `${opening}\n${TRUNCATION_ELEMENT}\n${closing}`;
  if (budget.cost(truncatedMinimum) > budget.maximumCost) return null;

  const fittedSummary = options.summary
    ? fitElementWithinCost(
      '    <summary>',
      options.summary.trim(),
      '</summary>',
      budget.maximumCost,
      (element) => budget.cost(
        `${opening}\n${element}\n${TRUNCATION_ELEMENT}${body ? `\n${body}` : ''}\n${closing}`,
      ),
    )
    : '';
  const truncatedLead = fittedSummary ? `${fittedSummary}\n` : '';
  const fixedDocument = `${opening}\n${truncatedLead}${closing}`;
  const available = Math.max(0, budget.maximumCost - budget.cost(fixedDocument));
  const selection = selectPrioritizedProjection({
    entries,
    turnCount: turns.length,
    maximumCost: available,
    truncationMarkerCost: budget.cost(`${TRUNCATION_ELEMENT}\n`),
    cost: (text) => budget.cost(`${text}\n`),
    recentTurnsVerbatim: RECENT_TURNS_VERBATIM,
  });
  return {
    prefix: `${opening}\n${truncatedLead}${[TRUNCATION_ELEMENT, ...selection.selected.map((entry) => entry.text)].join('\n')}\n${closing}`,
    summaryTruncated: fittedSummary !== summaryElement,
    admissionCost: budget.cost(fixedDocument) + selection.admissionCost,
  };
}

function prepareCarryoverProjection(
  messages: readonly ChatMessage[],
  options: { readonly summary?: string },
): PreparedCarryoverProjection | null {
  const publicationGap = messages.some(isPublicationGapMessage);
  const projected = messages.filter(message => isProjectableMessage(message) && !isPublicationGapMessage(message));
  if (projected.length === 0 && !options.summary && !publicationGap) return null;
  const opening = [
    `<carried-context version="${CARRIED_CONTEXT_VERSION}">`,
    `  <instructions>${CARRIED_CONTEXT_PREAMBLE}</instructions>`,
    '  <transcript>',
    ...(publicationGap ? [PUBLICATION_GAP_ELEMENT] : []),
  ].join('\n');
  const closing = '  </transcript>\n</carried-context>\n\n';
  const summaryElement = options.summary
    ? renderElement('    <summary>', options.summary.trim(), '</summary>')
    : '';
  const lead = summaryElement ? `${summaryElement}\n` : '';
  const turns = groupIntoTurns(projected);
  const entries = turns.flatMap((turn, index) => renderTurn(turn, index));
  if (entries.length === 0 && !summaryElement && !publicationGap) return null;
  const body = entries.map((entry) => entry.text).join('\n');
  const full = entries.length > 0
    ? `${opening}\n${lead}${body}\n${closing}`
    : `${opening}\n${summaryElement}\n${closing}`;
  return { opening, closing, summaryElement, turns, entries, body, full };
}

export function renderCarriedContext(
  messages: readonly ChatMessage[],
  options: { readonly maxChars?: number } = {},
): CarriedContext | null {
  return createCarryoverTranscript(messages, options.maxChars ?? CARRYOVER_INJECTION_MAX_CHARS);
}

function groupIntoTurns(messages: readonly ChatMessage[]): ChatMessage[][] {
  const turns: ChatMessage[][] = [];
  for (const message of messages) {
    if (message.type === 'user-message' || turns.length === 0) turns.push([message]);
    else turns[turns.length - 1].push(message);
  }
  return turns;
}

function renderTurn(turn: readonly ChatMessage[], turnIndex: number): ProjectedEntry[] {
  const entries: ProjectedEntry[] = [];
  const reads: string[] = [];
  const edits = new Map<string, number>();
  for (const message of turn) {
    if (AGGREGATED_READS.has(message.type)) {
      const path = toolFilePath(message);
      if (path) {
        if (!reads.includes(path)) reads.push(path);
        continue;
      }
    } else if (AGGREGATED_EDITS.has(message.type)) {
      const paths = editedPaths(message);
      if (paths.length > 0) {
        for (const path of paths) edits.set(path, (edits.get(path) ?? 0) + 1);
        continue;
      }
    }
    const text = renderMessageElement(message, renderElement);
    if (text) {
      entries.push({
        level: projectionPriorityLevel(message.type),
        turn: turnIndex,
        text,
        refit: (maximumCost, cost) => renderMessageElement(message, (open, content, close, prefix) =>
          fitElementWithinCost(open, content, close, maximumCost, cost, prefix)),
      });
    }
  }
  if (reads.length > 0) entries.push(aggregateEntry('files-read', reads.join(', '), READ_LEVEL, turnIndex));
  if (edits.size > 0) {
    const rendered = [...edits].map(([path, count]) => (count > 1 ? `${path} (${count} edits)` : path));
    entries.push(aggregateEntry('files-edited', rendered.join(', '), EDIT_LEVEL, turnIndex));
  }
  return entries;
}

function aggregateEntry(name: string, content: string, level: number, turn: number): ProjectedEntry {
  const open = `    <${name}>`;
  const close = `</${name}>`;
  return {
    level,
    turn,
    text: renderElement(open, content, close),
    refit: (maximumCost, cost) => fitElementWithinCost(
      open,
      content,
      close,
      maximumCost,
      cost,
    ),
  };
}

function toolFilePath(message: ChatMessage): string {
  return 'filePath' in message && typeof message.filePath === 'string' ? message.filePath : '';
}

function editedPaths(message: ChatMessage): string[] {
  const direct = toolFilePath(message);
  if (direct) return [direct];
  if (!('changes' in message) || !Array.isArray(message.changes)) return [];
  return message.changes
    .map((change) => (
      change && typeof change.path === 'string' ? change.path : ''
    ))
    .filter(Boolean);
}

export function createNativeSeedReceipt(input: {
  readonly agentSessionId: string;
  readonly placement: NativeSeedReceipt['placement'];
  readonly prefix: string;
  readonly format?: NativeSeedReceipt['format'];
}): NativeSeedReceipt {
  if (!input.agentSessionId) throw new Error('Native seed receipt session ID is required');
  return {
    agentSessionId: input.agentSessionId,
    placement: input.placement,
    format: input.format ?? 'v3-xml',
    codeUnitLength: input.prefix.length,
    sha256: sha256(input.prefix),
  };
}

export function receiptForCarriedContext(
  carriedContext: CarriedContext | null,
  agentSessionId: string,
  placement: NativeSeedReceipt['placement'] = 'user-prefix',
): NativeSeedReceipt | null {
  return carriedContext
    ? createNativeSeedReceipt({
        agentSessionId,
        placement,
        prefix: carriedContext.prefix,
      })
    : null;
}

export function retargetNativeSeedReceipt(
  receipt: NativeSeedReceipt | null,
  agentSessionId: string,
): NativeSeedReceipt | null {
  if (!receipt) return null;
  if (!agentSessionId) throw new Error('Native seed receipt session ID is required');
  return { ...receipt, agentSessionId };
}

export function retargetNativeSeedReceiptIfPreserved(
  receipt: NativeSeedReceipt | null,
  agentSessionId: string,
  messages: readonly ChatMessage[],
): NativeSeedReceipt | null {
  if (!receipt) return null;
  const firstUserMessage = messages.find((message) => message.type === 'user-message');
  if (!(firstUserMessage instanceof UserMessage)) return null;
  const prefix = firstUserMessage.content.slice(0, receipt.codeUnitLength);
  if (prefix.length !== receipt.codeUnitLength || sha256(prefix) !== receipt.sha256) return null;
  if (
    receipt.placement === 'provider-context'
    && firstUserMessage.content.length !== receipt.codeUnitLength
  ) return null;
  return retargetNativeSeedReceipt(receipt, agentSessionId);
}

export function parseNativeSeedReceipt(value: unknown): NativeSeedReceipt | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const receipt = value as Record<string, unknown>;
  if (typeof receipt.agentSessionId !== 'string' || !receipt.agentSessionId) return null;
  if (receipt.placement !== 'user-prefix' && receipt.placement !== 'provider-context') return null;
  if (
    receipt.format !== 'v3-xml'
    && receipt.format !== 'v2-xml'
    && receipt.format !== 'v1-marker'
    && receipt.format !== 'legacy-v0'
  ) return null;
  if (!Number.isSafeInteger(receipt.codeUnitLength) || Number(receipt.codeUnitLength) < 0) return null;
  if (typeof receipt.sha256 !== 'string' || !/^[a-f0-9]{64}$/.test(receipt.sha256)) return null;
  return {
    agentSessionId: receipt.agentSessionId,
    placement: receipt.placement,
    format: receipt.format,
    codeUnitLength: Number(receipt.codeUnitLength),
    sha256: receipt.sha256,
  };
}

export function sanitizeRecordedCarriedContext(input: {
  readonly messages: readonly ChatMessage[];
  readonly receipt: NativeSeedReceipt | null;
  readonly agentSessionId: string | null;
}): SanitizeCarriedContextResult {
  const { messages, receipt } = input;
  if (!receipt) return { kind: 'not-applicable', messages };
  if (!input.agentSessionId || receipt.agentSessionId !== input.agentSessionId) {
    return mismatch(messages, 'Seed receipt does not name the current native session');
  }
  if (receipt.placement === 'provider-context') return { kind: 'not-applicable', messages };

  const index = messages.findIndex((message) => message.type === 'user-message');
  if (index === -1) return { kind: 'absent', messages };
  const original = messages[index] as UserMessage;
  const prefix = original.content.slice(0, receipt.codeUnitLength);
  if (prefix.length === receipt.codeUnitLength && sha256(prefix) === receipt.sha256) {
    const next = messages.slice();
    next[index] = new UserMessage(
      original.timestamp,
      original.content.slice(receipt.codeUnitLength),
      original.images,
      original.metadata,
      original.presentation,
    );
    return { kind: 'stripped-exact', messages: next };
  }

  if (receipt.format !== 'legacy-v0' && original.content.startsWith(CARRIED_CONTEXT_OPEN_PREFIX)) {
    return mismatch(messages, 'Recorded carried-context XML was rewritten');
  }
  return { kind: 'absent', messages };
}

export function renderTranscriptSeed(
  messages: ChatMessage[],
  options: { maxChars?: number; fromAgentLabel?: string } = {},
): string {
  const lines = messages.map(renderLegacyMessageLine).filter(Boolean);
  if (lines.length === 0) return '';
  const preamble = `The following is a prior conversation with ${options.fromAgentLabel || 'another assistant'}. Continue it.`;
  const { kept, truncated } = capLegacyLines(lines, options.maxChars ?? LEGACY_SEED_MAX_CHARS);
  return [
    preamble,
    SEED_CONTEXT_OPEN,
    ...(truncated ? ['[earlier turns truncated]', ...kept] : kept),
    SEED_CONTEXT_CLOSE,
  ].join('\n');
}

export function isProjectableMessage(message: ChatMessage): boolean {
  return message.type === 'user-message'
    || message.type === 'assistant-message'
    || message.type === 'command-output'
    || message.type === 'command-result'
    || isPublicationGapMessage(message)
    || isToolUseMessage(message);
}

export function isPublicationGapMessage(message: ChatMessage): boolean {
  return message.type === 'transcript-notice' && message.detail?.type === 'publication-gap';
}

export function boundProjectedMessage(message: ChatMessage): ChatMessage {
  if (message.type === 'user-message') {
    if (message.content.length <= PROJECTED_BODY_MAX_CHARS && !message.images?.length) return message;
    return new UserMessage(
      message.timestamp,
      message.content.slice(0, PROJECTED_BODY_MAX_CHARS + (message.metadata?.contentMode === 'literal' ? 1 : 0)),
      undefined,
      message.metadata,
      message.presentation,
    );
  }
  if (message.type === 'assistant-message') {
    if (message.content.length <= PROJECTED_BODY_MAX_CHARS) return message;
    return new AssistantMessage(message.timestamp, message.content.slice(0, PROJECTED_BODY_MAX_CHARS));
  }
  return message;
}

function renderMessageElement(
  message: ChatMessage,
  render: (open: string, content: string, close: string, refitPrefix?: string) => string,
): string {
  if (isToolUseMessage(message)) {
    const { text, prefixBeforeLiteral } = projectToolUseSummary(message);
    const name = toolName(message);
    return render(
      '    <assistant><tool-use>',
      text ? `${name}: ${text}` : name,
      '</tool-use></assistant>',
      prefixBeforeLiteral === undefined ? undefined : `${name}: ${prefixBeforeLiteral}`,
    );
  }
  switch (message.type) {
    case 'user-message':
      return render(userElementOpen(message), userElementContent(message), '</user>');
    case 'assistant-message':
      return render('    <assistant>', boundedCollapse(message.content), '</assistant>');
    case 'command-output':
    case 'command-result':
      return render('    <execution-output>', commandContent(message), '</execution-output>');
    default:
      return '';
  }
}

function userElementOpen(message: UserMessage): string {
  return message.metadata?.contentMode === 'literal' ? '    <user content-mode="literal">' : '    <user>';
}

function userElementContent(message: UserMessage): string {
  return message.metadata?.contentMode === 'literal' ? boundedLiteral(message.content) : boundedCollapse(message.content);
}

function boundedLiteral(content: string): string {
  if (content.length <= PROJECTED_BODY_MAX_CHARS) return content;
  return `${content.slice(0, PROJECTED_BODY_MAX_CHARS).replace(/[\uD800-\uDBFF]$/u, '')}...`;
}

function commandContent(message: Extract<ChatMessage, { type: 'command-output' | 'command-result' }>): string {
  if (message.type === 'command-output') {
    const location = message.context
      ? `\nExecutor: ${message.context.executorId}\nStarting directory: ${message.context.projectPath}`
      : '';
    return `${message.channel}: ${message.content}${location}`;
  }
  const reportedDirectory = message.result.cwd.kind === 'reported' ? `\nWorking directory: ${message.result.cwd.path}` : '';
  return `Command result: ${message.content}${reportedDirectory}`;
}

function fitElement(open: string, content: string, close: string, maximum: number): string {
  const overhead = open.length + close.length;
  if (maximum < overhead) return '';
  const escaped = escapeXml(content);
  if (overhead + escaped.length <= maximum) return `${open}${escaped}${close}`;
  const suffix = '...';
  if (maximum < overhead + suffix.length) return '';
  const codePoints = Array.from(content);
  let low = 0;
  let high = codePoints.length;
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    const candidate = escapeXml(codePoints.slice(0, middle).join(''));
    if (overhead + candidate.length + suffix.length <= maximum) low = middle;
    else high = middle - 1;
  }
  return `${open}${escapeXml(codePoints.slice(0, low).join(''))}${suffix}${close}`;
}

function fitElementWithinCost(
  open: string,
  content: string,
  close: string,
  maximumCost: number,
  cost: (text: string) => number,
  refitPrefix = content,
): string {
  const full = renderElement(open, content, close);
  if (cost(full) <= maximumCost) return full;
  const suffix = '...';
  if (cost(`${open}${suffix}${close}`) > maximumCost) return '';
  const codePoints = Array.from(refitPrefix);
  let low = 0;
  let high = codePoints.length;
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    const candidate = `${open}${escapeXml(codePoints.slice(0, middle).join(''))}${suffix}${close}`;
    if (cost(candidate) <= maximumCost) low = middle;
    else high = middle - 1;
  }
  return `${open}${escapeXml(codePoints.slice(0, low).join(''))}${suffix}${close}`;
}

function codeUnitEntryCost(text: string): number {
  return text.length + 1;
}

function renderElement(open: string, content: string, close: string): string {
  return `${open}${escapeXml(content)}${close}`;
}

function escapeXml(value: string): string {
  return value.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
}

function renderLegacyMessageLine(message: ChatMessage): string {
  if (isToolUseMessage(message)) {
    return `Assistant used ${toolName(message)}: ${legacyToolSummary(message)}`;
  }
  switch (message.type) {
    case 'user-message': return `User: ${legacyCollapse(message.content)}`;
    case 'assistant-message': return `Assistant: ${legacyCollapse(message.content)}`;
    case 'tool-result': return `Tool result: ${legacyCollapse(stringifyLegacyToolResult(message.content))}`;
    default: return '';
  }
}

function capLegacyLines(lines: string[], maxChars: number): { kept: string[]; truncated: boolean } {
  if (maxChars <= 0) return { kept: lines, truncated: false };
  const kept: string[] = [];
  let total = 0;
  for (let index = lines.length - 1; index >= 0; index -= 1) {
    const line = lines[index];
    const cost = line.length + (kept.length > 0 ? 1 : 0);
    if (total + cost > maxChars && kept.length > 0) return { kept, truncated: true };
    kept.unshift(line);
    total += cost;
  }
  return { kept, truncated: false };
}

function toolName(message: ToolUseChatMessage): string {
  return message.type.replace(/-tool-use$/, '');
}

export interface ProjectedToolUseSummary {
  readonly text: string;
  readonly abridged: boolean;
  readonly prefixBeforeLiteral?: string;
}

export function projectToolUseSummary(message: ToolUseChatMessage, redact?: (value: string) => string): ProjectedToolUseSummary {
  if (message.type === 'update-plan-tool-use') return summarizePlan(message.todos);
  if (message.type === 'schedule-tool-use') return summarizeSchedule(message.request, redact);
  if (message.type === 'background-task-tool-use' && message.input !== undefined) {
    const raw = `${message.action} ${message.taskId ?? ''} Input: ${JSON.stringify(message.input.slice(0, TOOL_SUMMARY_MAX_CHARS))}`;
    const text = truncate(raw, TOOL_SUMMARY_MAX_CHARS);
    return { text, abridged: text !== raw };
  }
  const raw = extractToolDetail(message);
  const safe = redact?.(raw) ?? raw;
  const collapsed = boundedCollapse(safe);
  const text = truncate(collapsed, TOOL_SUMMARY_MAX_CHARS);
  return {
    text,
    abridged: safe !== raw || safe.length > PROJECTED_BODY_MAX_CHARS || text !== collapsed,
  };
}

function summarizeSchedule(request: ToolScheduleRequest, redact?: (value: string) => string): ProjectedToolUseSummary {
  const title = toolScheduleTitle(request);
  if (!hasSchedulePrompt(request)) {
    const text = truncate(redact?.(title) ?? title, TOOL_SUMMARY_MAX_CHARS);
    return { text, abridged: text !== title };
  }
  const header = [title, ...toolScheduleOptions(request), 'Prompt:'].join(' ');
  const safeHeader = redact?.(header) ?? header;
  const prefix = boundedCollapse(safeHeader);
  const literalBudget = TOOL_SUMMARY_MAX_CHARS - prefix.length - ' ""'.length;
  if (safeHeader.length > PROJECTED_BODY_MAX_CHARS || literalBudget < 0) {
    return { text: prefix.slice(0, TOOL_SUMMARY_MAX_CHARS) + '...', abridged: true };
  }
  const prompt = redact?.(request.prompt) ?? request.prompt;
  let literal = '';
  for (const char of prompt) {
    const escaped = JSON.stringify(char).slice(1, -1);
    if (literal.length + escaped.length > literalBudget) {
      const fitted = literal ? `${prefix} "${literal}"...` : prefix + '...';
      return { text: fitted, abridged: true, prefixBeforeLiteral: prefix };
    }
    literal += escaped;
  }
  return { text: `${prefix} "${literal}"`, abridged: safeHeader !== header || prompt !== request.prompt, prefixBeforeLiteral: prefix };
}

function legacyToolSummary(message: ToolUseChatMessage): string {
  return truncate(legacyCollapse(extractLegacyToolDetail(message)), TOOL_SUMMARY_MAX_CHARS);
}

function extractLegacyToolDetail(message: ToolUseChatMessage): string {
  switch (message.type) {
    case 'bash-tool-use': return message.description || message.command;
    case 'read-tool-use':
    case 'write-tool-use': return message.filePath;
    case 'edit-tool-use':
    case 'apply-patch-tool-use': return message.filePath ?? '';
    case 'list-tool-use': return message.path ?? '';
    case 'grep-tool-use':
    case 'glob-tool-use': return message.pattern ?? '';
    case 'web-search-tool-use': return message.query;
    case 'web-fetch-tool-use': return message.url;
    case 'task-tool-use': return message.description || message.prompt || message.subagentType || '';
    case 'fx-shell-tool-use': return `${message.action} ${message.sessionId}`;
    case 'fx-monitor-tool-use': return message.label || message.command || message.id || message.action;
    case 'fx-subagent-tool-use': return message.agent || message.message || message.action;
    case 'fx-vision-tool-use': return message.focus;
    case 'fx-install-skill-tool-use': return message.source;
    case 'external-tool-use': return message.name;
    case 'mcp-tool-use': return `${message.server}/${message.tool}`;
    case 'unknown-tool-use': return message.rawName;
    default: return '';
  }
}

function extractToolDetail(message: ToolUseChatMessage): string {
  switch (message.type) {
    case 'bash-tool-use': return message.description || message.command;
    case 'exec-tool-use': return message.code;
    case 'pi-tool-search-tool-use':
    case 'claude-tool-search-tool-use': return message.query;
    case 'claude-monitor-tool-use': return message.description || message.command || message.webSocketUrl || '';
    case 'write-stdin-tool-use': return stringifyToolPayload(message.input);
    case 'read-tool-use':
    case 'write-tool-use': return message.filePath;
    case 'edit-tool-use':
    case 'apply-patch-tool-use': return message.filePath ?? '';
    case 'list-tool-use': return message.path ?? '';
    case 'grep-tool-use':
    case 'glob-tool-use': return message.pattern ?? '';
    case 'web-search-tool-use': return message.query;
    case 'web-fetch-tool-use': return message.url;
    case 'task-tool-use': return message.description || message.prompt || message.subagentType || '';
    case 'codex-subagent-tool-use': return message.action;
    case 'antigravity-enter-plan-mode-tool-use': return message.reason;
    case 'antigravity-exit-plan-mode-tool-use': return message.plan;
    case 'background-task-tool-use': return [message.action, message.taskId].filter(Boolean).join(' ');
    case 'agent-message-tool-use': return `To ${message.recipient}: ${message.message}`;
    case 'todo-write-tool-use': return summarizeTodos(message.todos);
    case 'ask-user-question-tool-use':
      return message.title || message.questions.map((prompt) => prompt.prompt).join('; ');
    case 'fx-shell-tool-use': return `${message.action} ${message.sessionId}`;
    case 'fx-monitor-tool-use': return message.label || message.command || message.id || message.action;
    case 'fx-subagent-tool-use': return message.agent || message.message || message.action;
    case 'fx-vision-tool-use': return message.focus;
    case 'fx-install-skill-tool-use': return message.source;
    case 'wait-tool-use': return message.executionId;
    case 'external-tool-use': return message.name;
    case 'mcp-tool-use': return message.server ? `${message.server}/${message.tool}` : message.tool;
    case 'unknown-tool-use': return message.rawName;
    default: return '';
  }
}

function summarizePlan(steps: readonly PlanStep[] | undefined): ProjectedToolUseSummary {
  if (!steps) return { text: '', abridged: false };
  if (!steps.length) return { text: 'Empty plan snapshot', abridged: false };
  const parts: string[] = [];
  let abridged = false;
  const addStep = (label: string, step: PlanStep | undefined) => {
    if (!step) return;
    parts.push(`${label}: ${boundedCollapse(step.content)}`);
    abridged ||= step.content.length > PROJECTED_BODY_MAX_CHARS;
  };
  addStep('failed', steps.find(step => step.status === 'failed'));
  addStep('skipped', steps.find(step => step.status === 'skipped'));
  const current = steps.find(step => step.status === 'in_progress');
  if (current) addStep('current', current);
  else addStep('next', steps.find(step => step.status === 'pending'));
  if (!parts.length) return { text: `${steps.length} item(s), all completed`, abridged: false };
  const summary = parts.join('; ');
  if (summary.length <= TOOL_SUMMARY_MAX_CHARS) return { text: summary, abridged };
  const budget = Math.floor((TOOL_SUMMARY_MAX_CHARS - 2 * (parts.length - 1)) / parts.length);
  const text = parts.map(part => part.length > budget ? truncate(part, budget - 3) : part).join('; ');
  return { text, abridged: true };
}

function summarizeTodos(todos: readonly TodoItem[] | undefined): string {
  if (!todos?.length) return '';
  const active = todos.find((todo) => todo.status === 'in_progress') ?? todos[0];
  return `${todos.length} item(s), current: ${active.content}`;
}

function stringifyToolPayload(content: Record<string, unknown>): string {
  const direct = content.text ?? content.output ?? content.content ?? content.stdout ?? content.raw;
  if (typeof direct === 'string') return direct;
  if (Array.isArray(content.items)) {
    const text = content.items
      .map((item) => (isTextItem(item) ? item.text : ''))
      .filter(Boolean)
      .join(' ');
    if (text) return text;
  }
  try {
    return JSON.stringify(content);
  } catch {
    return '';
  }
}

function stringifyLegacyToolResult(content: Record<string, unknown>): string {
  const text = content.text ?? content.output ?? content.content ?? content.stdout;
  if (typeof text === 'string') return text;
  try {
    return JSON.stringify(content);
  } catch {
    return '';
  }
}

function isTextItem(value: unknown): value is { readonly text: string } {
  return typeof value === 'object'
    && value !== null
    && typeof (value as { text?: unknown }).text === 'string';
}

function legacyCollapse(value: string): string {
  return value.replace(/\s+/g, ' ').trim();
}

function boundedCollapse(value: string): string {
  return value.slice(0, PROJECTED_BODY_MAX_CHARS).replace(/\s+/g, ' ').trim();
}

function truncate(value: string, maxChars: number): string {
  return value.length <= maxChars ? value : `${value.slice(0, maxChars)}...`;
}

function mismatch(
  messages: readonly ChatMessage[],
  reason: string,
): SanitizeCarriedContextResult {
  return { kind: 'mismatch', messages, reason };
}

function sha256(value: string): string {
  return crypto.createHash('sha256').update(value, 'utf8').digest('hex');
}
