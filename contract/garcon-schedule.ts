import { decodeGarconXmlText, escapeGarconXmlText } from './garcon-command-envelope.js';
import { normalizeGarconCommandBody } from './garcon-command-text.js';
import { SCHEDULED_PROMPT_LABEL_MAX_LENGTH } from './scheduled-prompts.js';

const ACTION_OPEN = '<garcon-schedule-action>';
const ACTION_CLOSE = '</garcon-schedule-action>';
const EMPTY_ACTION = '<garcon-schedule-action />';

export function garconScheduleActionContent(body: string): string {
  return body.trim() ? `${ACTION_OPEN}\n${escapeGarconXmlText(body)}\n${ACTION_CLOSE}` : EMPTY_ACTION;
}

export function parseGarconScheduleAction(content: string): { readonly body: string } | null {
  if (content === EMPTY_ACTION) return { body: '' };
  if (!content.startsWith(ACTION_OPEN) || !content.endsWith(ACTION_CLOSE)) return null;
  const body = decodeGarconXmlText(content.slice(ACTION_OPEN.length, -ACTION_CLOSE.length));
  return body === null ? null : { body: normalizeGarconCommandBody(body) };
}

export function scheduledPromptLabel(prompt: string): string {
  const text = parseGarconScheduleAction(prompt)?.body ?? prompt;
  const firstLine = text.split(/\r?\n/, 1)[0]?.trim() ?? '';
  return firstLine.slice(0, SCHEDULED_PROMPT_LABEL_MAX_LENGTH).replace(/[\uD800-\uDBFF]$/, '');
}
