import { parseJsonPath, type Json } from './wildcard.js';

const timestamps = new Set(['createdAt', 'updatedAt', 'startedAt', 'finishedAt', 'nextFireAt', 'lastReadAt']);
const measuredDurations = new Set(['durationMs', 'totalDurationMs']);
const generatedTitle = /^(?:GENERATED_TITLE_[0-9a-f]{8}|(SCRIPTED_OPENCODE_(?:FORK_RUNNING|PERSIST)_[A-Z_]+_)[0-9a-f]{32}( \(\d+\)))$/;
const fixtureProvider = /^(integration_(?:fake|custom)_[a-z0-9_]+_|synthetic_selection_)[0-9a-f]{6}(_[a-z0-9_-]+)?$/;

function sameFixtureShape(pattern: RegExp, left: string, right: string): boolean {
  const before = pattern.exec(left);
  const after = pattern.exec(right);
  return !!before && !!after && before.slice(1).every((part, index) => part === after[index + 1]);
}

// Correlation aliases (including chat, turn and view IDs) must match exactly.
export function variableTraceLeaf(path: string, left: Json, right: Json): boolean {
  const parts = parseJsonPath(path);
  const field = parts.at(-1);
  if (typeof field !== 'string') return false;
  const both = (pattern: RegExp) => typeof left === 'string' && typeof right === 'string' && sameFixtureShape(pattern, left, right);
  if (parts[0] === 'chatOrder') {
    return parts[1] === 'chat-title-updated' && parts.length === 6 && field === 'detail' && both(generatedTitle);
  }
  if (parts[0] !== 'replyPayloads' && parts[0] !== 'broadcasts') return false;
  if (typeof left === 'number' && typeof right === 'number') {
    return left >= 0 && right >= 0 && (timestamps.has(field) || measuredDurations.has(field));
  }
  if (field === 'agentId') return both(/^[a-f0-9]{17}$/);
  if (field === 'taskId' || field === 'backgroundTaskId') return both(/^(?:[a-f0-9]{8}|[a-z0-9]{9})$/);
  if (field === 'apiProviderId' || field === 'modelEndpointId') return both(fixtureProvider);
  if (timestamps.has(field)) return both(/^\d{4}-\d{2}-\d{2}T[\d:.]+Z$/);
  return parts[0] === 'broadcasts' && parts.length === 5 && field === 'title' && typeof parts[1] === 'string'
    && parts[1].endsWith(',"chat-title-updated"]') && both(generatedTitle);
}
