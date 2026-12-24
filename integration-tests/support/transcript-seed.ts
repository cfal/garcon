import type { AssistantMessage, UserMessage } from '../../contract/chat-types.js';
import {
  projectionPriorityLevel,
  selectPrioritizedProjection,
  type PrioritizedProjectionEntry,
} from '../../contract/transcript-projection.js';

export const CARRYOVER_INJECTION_MAX_CHARS = 250_000;

const PROJECTED_BODY_MAX_CHARS = 8_000;
const TRUNCATION_ELEMENT = '    <earlier-turns-truncated/>';
const OPENING = [
  '<carried-context version="3">',
  '  <instructions>Previous conversation context follows. Continue from it without repeating it.</instructions>',
  '  <transcript>',
].join('\n');
const CLOSING = '  </transcript>\n</carried-context>\n\n';

export interface NativeSeedReceipt {
  readonly agentSessionId: string;
  readonly placement: 'user-prefix' | 'provider-context';
  readonly format: 'v3-xml' | 'v2-xml' | 'v1-marker' | 'legacy-v0';
  readonly codeUnitLength: number;
  readonly sha256: string;
}

export function createCarryoverTranscript(
  messages: readonly (UserMessage | AssistantMessage)[],
  maxChars: number,
  options: { readonly summary?: string } = {},
): { prefix: string } | null {
  if (messages.length === 0 && !options.summary) return null;
  let turnCount = 0;
  const entries = messages.map((message): PrioritizedProjectionEntry => {
    const user = message.type === 'user-message';
    if (user || turnCount === 0) turnCount++;
    const open = user ? '    <user>' : '    <assistant>';
    const close = user ? '</user>' : '</assistant>';
    const content = message.content.slice(0, PROJECTED_BODY_MAX_CHARS).replace(/\s+/g, ' ').trim();
    return {
      level: projectionPriorityLevel(message.type),
      turn: turnCount - 1,
      text: renderElement(open, content, close),
      refit: maximumCost => fitElement(open, content, close, maximumCost - 1),
    };
  });
  const summaryElement = options.summary
    ? renderElement('    <summary>', options.summary.trim(), '</summary>')
    : '';
  const body = entries.map(entry => entry.text).join('\n');
  const full = [OPENING, summaryElement, body, CLOSING].filter(Boolean).join('\n');
  if (maxChars <= 0 || full.length <= maxChars) return { prefix: full };

  const truncatedMinimum = `${OPENING}\n${TRUNCATION_ELEMENT}\n${CLOSING}`;
  if (truncatedMinimum.length > maxChars) {
    throw new RangeError(`Carried-context budget must be at least ${truncatedMinimum.length} characters`);
  }

  const frame = OPENING.length + CLOSING.length + 2 + TRUNCATION_ELEMENT.length + 1;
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
  const available = Math.max(0, maxChars - OPENING.length - CLOSING.length - 2 - truncatedLead.length);
  const selection = selectPrioritizedProjection({
    entries,
    turnCount,
    maximumCost: available,
    truncationMarkerCost: TRUNCATION_ELEMENT.length,
    cost: text => text.length + 1,
  });
  return {
    prefix: `${OPENING}\n${truncatedLead}${[TRUNCATION_ELEMENT, ...selection.selected.map((entry) => entry.text)].join('\n')}\n${CLOSING}`,
  };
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

function renderElement(open: string, content: string, close: string): string {
  return `${open}${escapeXml(content)}${close}`;
}

function escapeXml(value: string): string {
  return value.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
}
