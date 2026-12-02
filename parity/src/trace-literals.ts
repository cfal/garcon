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
export const OPENCODE_SCRIPTED_MODEL_SUITE = 'integration-tests/tests/server/opencode-scripted-model.test.ts';
export const PI_SCRIPTED_TOOLS_SUITE = 'integration-tests/tests/server/pi-scripted-tools.test.ts';
export const CLAUDE_BACKGROUND_SETTLE_SUITE = 'integration-tests/tests/server/claude-scripted-background-settle.test.ts';
export const CLAUDE_SCRIPTED_MODEL_SUITE = 'integration-tests/tests/server/claude-scripted-model.test.ts';
export const OPENCODE_TURN_MARKER_LABEL = 'OPENCODE_(?:QUEUE|INTERRUPT)';
const OPENCODE_TURN_MARKER = new RegExp(`(SCRIPTED_${OPENCODE_TURN_MARKER_LABEL}_[A-Z_]+)_[0-9a-f]{32}\\b`, 'g');
const OPENCODE_MESSAGE_ID = /^msg_[a-f0-9]{12}[A-Za-z0-9]{14}$/;
const OPENCODE_TASK_RESULT = /^(<task id=")(ses_[a-f0-9]{12}[A-Za-z0-9]{14})(" state="completed">\n<task_result>\n[\s\S]*\n<\/task_result>\n<\/task>)$/;
export const CODEX_READLINE_MARKER = /^SCRIPTED_CODEX_STDIN_(?:FIRST|SECOND)_[a-f0-9]{32}$/;
const CODEX_READLINE_ECHO = /(\r<)([A-Z_]*[a-f0-9]{32})(?=(?:; exit)?\r\n)/g;
const PI_CODEMODE_WALL_TIME = /^(Script completed\nWall time )\d+\.\d(?= seconds\nOutput:\n)/;
const cronDate = '(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) \\d{1,2} ';
const cronTime = '(?:[1-9]|1[0-2]):[0-5]\\d[ap]m';
const cronCreated = new RegExp(`^(Scheduled one-shot task [0-9a-f]{8} \\([\\d*/?, -]+\\)\\. Next run: ${cronDate})${cronTime}(?=\\. Session-only )`);
const cronListed = new RegExp(`^([0-9a-f]{8} \\u2014 [\\d*/?, -]+ \\(one-shot\\) \\[session-only\\], next run ${cronDate})${cronTime}(?=: )`);
const malformedClaudeResponse = 'API Error: API returned an empty or malformed response (HTTP 200) \u2014 check for a proxy or gateway intercepting the request.';
const malformedClaudeTiming = /(, which failed with: no_events, StreamNoEventsError; 1 stream event received, first after )\d+( ms, none in the final )\d+(?= ms\.$)/;
const claudeFixtureTaskOutput = /\/claude-\d+\/(?:-[\w.-]+)?-garcon-integration-([A-Za-z0-9]{6}|\{\{token\d+\}\})-project(?=\/[\w{}-]+\/tasks\/[\w{}-]+\.output(?![\w/-]|\.\w))/g;
const opencodePatchSummary = 'Success. Updated the following files:\n';
const slashlessPatchFixtureRoot = /^([AMD] )[\w.-]+(?=\{\{fixture\d+\}\}\/)/gm;

function mapTranscriptMessages(frame: Record<string, Json>, normalize: (message: Record<string, Json>) => Json): Json {
  if (!Array.isArray(frame.messages)) return frame;
  const messages = frame.messages.map(row => isObject(row) && isObject(row.message)
    ? { ...row, message: normalize(row.message) } : row);
  return { ...frame, messages };
}

export function normalizeFixtureToolPaths(suite: string, trace: Json | undefined): Json | undefined {
  if (!isObject(trace)) return trace;
  // Keep the nonce so the existing token anchors, including those in old goldens, still bind.
  const normalize = (text: string) => text.replace(claudeFixtureTaskOutput,
    '/claude-{{claudeUid}}/-fixture-garcon-integration-$1-project');
  function frames(value: Json): Json {
    if (Array.isArray(value)) return value.map(frames);
    if (!isObject(value)) return value;
    if (typeof value.type !== 'string') return Object.fromEntries(Object.entries(value).map(([key, child]) => [key, frames(child)]));
    if (value.type !== 'chat-messages' && value.type !== 'chat-reloaded') return value;
    return mapTranscriptMessages(value, message => {
      if (message.type !== 'tool-result' || !isObject(message.content)) return message;
      const content = { ...message.content };
      if (typeof content.raw === 'string') {
        content.raw = normalize(content.raw);
        if (suite === OPENCODE_SCRIPTED_MODEL_SUITE && message.isError === false && content.raw.startsWith(opencodePatchSummary)) {
          // The sink aliases from the first slash, leaving one component of the root-relative path.
          content.raw = content.raw.replace(slashlessPatchFixtureRoot, '$1');
        }
      }
      if (Array.isArray(content.items)) content.items = content.items.map(item =>
        isObject(item) && item.type === 'text' && typeof item.text === 'string' ? { ...item, text: normalize(item.text) } : item);
      if (isObject(content.toolUseResult) && typeof content.toolUseResult.outputFile === 'string') {
        content.toolUseResult = { ...content.toolUseResult, outputFile: normalize(content.toolUseResult.outputFile) };
      }
      return { ...message, content };
    });
  }
  const projected = { ...trace };
  for (const field of ['broadcasts', 'replyPayloads', 'replies'] as const) {
    if (trace[field] !== undefined) projected[field] = frames(trace[field]);
  }
  return projected;
}

export function normalizeClaudeCronTime(frame: Json): Json {
  if (!isObject(frame) || (frame.type !== 'chat-messages' && frame.type !== 'chat-reloaded')) return frame;
  return mapTranscriptMessages(frame, message => {
    const content = message.content;
    if (message.type !== 'tool-result' || !isObject(content) || typeof content.raw !== 'string') return message;
    const raw = content.raw.replace(cronCreated, '$1{{claudeCronTime}}').replace(cronListed, '$1{{claudeCronTime}}');
    return raw === content.raw ? message : { ...message, content: { ...content, raw } };
  });
}

export function normalizeClaudeMalformedLatency(frame: Json): Json {
  if (!isObject(frame)) return frame;
  const normalize = (value: string) => value.startsWith(malformedClaudeResponse)
    ? value.replace(malformedClaudeTiming, '$1{{claudeFirstEventLatency}}$2{{claudeFinalEventWindow}}') : value;
  if (frame.type === 'agent-run-failed' && typeof frame.error === 'string') return { ...frame, error: normalize(frame.error) };
  if (frame.type !== 'chat-messages' && frame.type !== 'chat-reloaded') return frame;
  return mapTranscriptMessages(frame, message => message.type === 'assistant-message' && typeof message.content === 'string'
    ? { ...message, content: normalize(message.content) } : message);
}

export function aliasRetainedOpenCodeTurnMarkers(value: Json, ids: Map<string, string>): Json {
  const alias = (text: string) => text.replace(OPENCODE_TURN_MARKER,
    (marker, label: string) => `${label}_${traceId(ids, 'marker', marker)}`);
  const visit = (node: Json): Json => {
    if (typeof node === 'string') return alias(node);
    if (Array.isArray(node)) return node.map(visit);
    if (isObject(node)) return Object.fromEntries(Object.entries(node).map(([key, child]) => [alias(key), visit(child)]));
    return node;
  };
  return visit(value);
}

export function normalizePiCodemodeWallTime(frame: Json): Json {
  if (!isObject(frame) || frame.type !== 'chat-messages' || !Array.isArray(frame.messages)) return frame;
  const messages = frame.messages.map(row => {
    if (!isObject(row) || !isObject(row.message)) return row;
    const { message } = row;
    const { content } = message;
    if (message.type !== 'tool-result' || message.toolId !== 'execute' || message.isError !== false
      || !isObject(content) || !Array.isArray(content.items)) return row;
    const [header, ...output] = content.items;
    if (!isObject(header) || header.type !== 'text' || typeof header.text !== 'string') return row;
    const text = header.text.replace(PI_CODEMODE_WALL_TIME, '$1{{piCodemodeWallTime}}');
    if (text === header.text) return row;
    return { ...row, message: { ...message, content: { ...content, items: [{ ...header, text }, ...output] } } };
  });
  return { ...frame, messages };
}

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

export function aliasCodexReadlineEchoes(frame: Json, markers: ReadonlySet<string>, ids: Map<string, string>): void {
  const registered = [...markers];
  for (const message of broadcastMessages(frame)) {
    if (message.type !== 'tool-result' || message.toolId !== 'open_terminal'
      || !isObject(message.content) || typeof message.content.raw !== 'string') continue;
    // Readline can erase the left part of a command; its visible suffix must still match exactly.
    message.content.raw = message.content.raw.replace(CODEX_READLINE_ECHO, (match, control: string, suffix: string) => {
      const marker = registered.find(marker => marker.endsWith(suffix));
      return marker ? `${control}${suffix.slice(0, -32)}${traceId(ids, 'marker', marker)}` : match;
    });
  }
}
