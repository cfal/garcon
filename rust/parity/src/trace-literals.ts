import { isObject, type Json } from './wildcard.js';

export type FixtureAliasKind = 'fixtureRoot' | 'terminalFence' | 'cliExecutable';

export interface FixtureTraceAlias {
  kind: FixtureAliasKind;
  literal: string;
  replacement: string;
}

export function traceId(ids: Map<string, string>, kind: string, id: string): string {
  const key = `${kind}:${id}`;
  const known = ids.get(key);
  if (known) return known;
  const next = [...ids.keys()].filter((entry) => entry.startsWith(`${kind}:`)).length + 1;
  const alias = `{{${kind}${next}}}`;
  ids.set(key, alias);
  return alias;
}

export function fixtureAliasReplacer(aliases: readonly FixtureTraceAlias[] = []): (text: string) => string {
  const patterns = aliases.slice().sort((a, b) => b.literal.length - a.literal.length)
    .filter(({ literal }) => literal.length > 0)
    .map(({ kind, literal, replacement }) => {
      const escaped = literal.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      // A root may prefix a child path, but not a differently named sibling.
      const ending = kind === 'fixtureRoot' ? '\\w.-' : '\\w./-';
      return { pattern: new RegExp(`(?<![\\w./-])${escaped}(?![${ending}])`, 'g'), replacement };
    });
  return text => patterns.reduce((value, { pattern, replacement }) => value.replace(pattern, () => replacement), text);
}

export const OPENCODE_PERMISSIONS_SUITE = 'integration-tests/tests/server/opencode-scripted-permissions.test.ts';
const OPENCODE_MESSAGE_ID = /^msg_[a-f0-9]{12}[A-Za-z0-9]{14}$/;
const OPENCODE_TASK_RESULT = /^(<task id=")(ses_[a-f0-9]{12}[A-Za-z0-9]{14})(" state="completed">\n<task_result>\n[\s\S]*\n<\/task_result>\n<\/task>)$/;
export const CODEX_READLINE_MARKER = /^SCRIPTED_CODEX_STDIN_(FIRST|SECOND)_[a-f0-9]{32}$/;
const CODEX_READLINE_ECHO = /(\r<)([A-Z_]*[a-f0-9]{32})(?=(?:; exit)?\r\n)/g;

function broadcastMessages(frame: Json): Array<Record<string, Json>> {
  if (!isObject(frame)) return [];
  const rows = frame.type === 'chat-messages' && Array.isArray(frame.messages) ? frame.messages
    : frame.type === 'chat-transient-feed-mutation' && isObject(frame.mutation) && frame.mutation.kind === 'upsert'
      ? [frame.mutation.row] : [];
  return rows.flatMap(row => isObject(row) && isObject(row.message) ? [row.message] : []);
}

export function aliasOpenCodePermissionIds(frame: Json, ids: Map<string, string>): void {
  for (const message of broadcastMessages(frame)) {
    const requested = message.requestedTool;
    if (message.type === 'permission-request' && isObject(requested) && requested.type === 'request-permissions-tool-use'
      && isObject(requested.permissions) && isObject(requested.permissions.tool)) {
      const tool = requested.permissions.tool;
      if (typeof tool.messageID === 'string' && OPENCODE_MESSAGE_ID.test(tool.messageID)) {
        tool.messageID = traceId(ids, 'opencodeMessageId', tool.messageID);
      }
    }
    if (message.type === 'tool-result' && isObject(message.content) && typeof message.content.raw === 'string') {
      message.content.raw = message.content.raw.replace(OPENCODE_TASK_RESULT, (_match, before: string, id: string, after: string) =>
        `${before}${traceId(ids, 'opencodeSessionId', id)}${after}`);
    }
  }
}

export function aliasCodexReadlineEchoes(frame: Json, markers: ReadonlySet<string>): void {
  const registered = [...markers];
  for (const message of broadcastMessages(frame)) {
    if (message.type !== 'tool-result' || message.toolId !== 'open_terminal'
      || !isObject(message.content) || typeof message.content.raw !== 'string') continue;
    // Readline can erase the left part of a command; its visible suffix must still match exactly.
    message.content.raw = message.content.raw.replace(CODEX_READLINE_ECHO, (match, control: string, suffix: string) => {
      const marker = registered.find(marker => marker.endsWith(suffix));
      const kind = marker?.match(CODEX_READLINE_MARKER)?.[1];
      return kind ? `${control}${suffix.slice(0, -32)}{{codexStdin${kind === 'FIRST' ? 'First' : 'Second'}}}` : match;
    });
  }
}
