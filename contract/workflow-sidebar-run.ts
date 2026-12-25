import { parseChatId } from './chat-id.js';
import { isRecord } from './json.js';
import type {
  SidebarAttemptLink,
  WorkflowSidebarAttention,
  WorkflowSidebarRun,
} from './workflow-types.js';
import { isWorkflowRunStatus, parseWorkflowRunOrigin } from './workflow-types.js';

export const WORKFLOW_SIDEBAR_MAX_LINKS_PER_RUN = 32;

type Fail = (field: string) => never;

const U32_MAX = 0xffff_ffff;
const RUN_KEYS: readonly string[] = [
  'parentChatId',
  'projectPath',
  'executorId',
  'isArchived',
  'isPinned',
  'childChatIds',
  'ownedChatIds',
  'runId',
  'name',
  'status',
  'origin',
  'definitionId',
  'updatedAt',
  'journalVersion',
  'attention',
  'hasUnresolvedAttempts',
  'links',
  'linksTruncated',
];
const ATTENTION_KEYS: readonly string[] = [
  'running',
  'awaitingDecision',
  'failed',
  'unknown',
  'budgetLimited',
];
const LINK_KEYS: readonly string[] = ['operationId', 'attempt', 'chatId', 'attemptCount', 'active'];

export function parseWorkflowSidebarRun(value: unknown, path: string, fail: Fail): WorkflowSidebarRun {
  const source = record(value, path, RUN_KEYS, fail);
  const links = parseLinks(source.links, `${path}.links`, fail);
  const childChatIds = chatIds(source.childChatIds, `${path}.childChatIds`, fail);
  const ownedChatIds = chatIds(source.ownedChatIds, `${path}.ownedChatIds`, fail);
  const owned = new Set(ownedChatIds);
  if (childChatIds.some((id) => !owned.has(id))) fail(`${path}.ownedChatIds`);
  const origin = parseWorkflowRunOrigin(source.origin, `${path}.origin`, fail);
  const parentChatId = source.parentChatId === undefined
    ? undefined
    : chatId(source.parentChatId, `${path}.parentChatId`, fail);
  if (parentChatId !== undefined && (origin.kind !== 'chat' || parentChatId !== origin.chatId
    || parentChatId === source.runId || owned.has(parentChatId))) fail(`${path}.parentChatId`);
  const definitionId = source.definitionId === undefined
    ? undefined
    : text(source.definitionId, `${path}.definitionId`, fail);
  return {
    projectPath: text(source.projectPath, `${path}.projectPath`, fail),
    executorId: text(source.executorId, `${path}.executorId`, fail),
    isArchived: flag(source.isArchived, `${path}.isArchived`, fail),
    isPinned: flag(source.isPinned, `${path}.isPinned`, fail),
    childChatIds,
    ownedChatIds,
    runId: text(source.runId, `${path}.runId`, fail),
    name: text(source.name, `${path}.name`, fail),
    status: runStatus(source.status, `${path}.status`, fail),
    origin,
    ...(parentChatId === undefined ? {} : { parentChatId }),
    ...(definitionId === undefined ? {} : { definitionId }),
    updatedAt: canonicalTimestamp(source.updatedAt, `${path}.updatedAt`, fail),
    journalVersion: nonNegativeInteger(source.journalVersion, `${path}.journalVersion`, fail),
    attention: attention(source.attention, `${path}.attention`, fail),
    hasUnresolvedAttempts: flag(source.hasUnresolvedAttempts, `${path}.hasUnresolvedAttempts`, fail),
    links,
    linksTruncated: flag(source.linksTruncated, `${path}.linksTruncated`, fail),
  };
}

function record(
  value: unknown,
  path: string,
  allowed: readonly string[],
  fail: Fail,
): Record<string, unknown> {
  const source = isRecord(value) ? value : fail(path);
  const unknown = Object.keys(source).find((key) => !allowed.includes(key));
  if (unknown !== undefined) fail(`${path}.${unknown}`);
  return source;
}

function parseLinks(value: unknown, path: string, fail: Fail): SidebarAttemptLink[] {
  if (!Array.isArray(value)) fail(path);
  if (value.length > WORKFLOW_SIDEBAR_MAX_LINKS_PER_RUN) fail(path);
  const links = value.map((entry, index) => parseLink(entry, `${path}[${index}]`, fail));
  const linkedChats = new Set<string>();
  const linkedAttempts = new Set<string>();
  links.forEach((link, index) => {
    const linkPath = `${path}[${index}]`;
    if (linkedChats.has(link.chatId)) fail(`${linkPath}.chatId`);
    linkedChats.add(link.chatId);
    const attempt = JSON.stringify([link.operationId, link.attempt]);
    if (linkedAttempts.has(attempt)) fail(`${linkPath}.attempt`);
    linkedAttempts.add(attempt);
  });
  return links;
}

function parseLink(value: unknown, path: string, fail: Fail): SidebarAttemptLink {
  const source = record(value, path, LINK_KEYS, fail);
  const active = source.active === undefined ? undefined : flag(source.active, `${path}.active`, fail);
  return {
    ...(active === undefined ? {} : { active }),
    operationId: text(source.operationId, `${path}.operationId`, fail),
    attempt: positiveU32(source.attempt, `${path}.attempt`, fail),
    chatId: chatId(source.chatId, `${path}.chatId`, fail),
    attemptCount: positiveU32(source.attemptCount, `${path}.attemptCount`, fail),
  };
}

function attention(value: unknown, path: string, fail: Fail): WorkflowSidebarAttention {
  const source = record(value, path, ATTENTION_KEYS, fail);
  return {
    running: u32(source.running, `${path}.running`, fail),
    awaitingDecision: u32(source.awaitingDecision, `${path}.awaitingDecision`, fail),
    failed: u32(source.failed, `${path}.failed`, fail),
    unknown: u32(source.unknown, `${path}.unknown`, fail),
    budgetLimited: u32(source.budgetLimited, `${path}.budgetLimited`, fail),
  };
}

function chatIds(value: unknown, path: string, fail: Fail): string[] {
  if (!Array.isArray(value)) fail(path);
  const ids = value.map((entry, index) => chatId(entry, `${path}[${index}]`, fail));
  if (new Set(ids).size !== ids.length) fail(path);
  return ids;
}

function chatId(value: unknown, field: string, fail: Fail): string {
  const id = typeof value === 'string' ? liveChatId(value) : null;
  if (id === null) fail(field);
  return id;
}

function liveChatId(value: string): string | null {
  try {
    parseChatId(value);
    return value;
  } catch {
    return null;
  }
}

function runStatus(value: unknown, field: string, fail: Fail): WorkflowSidebarRun['status'] {
  return isWorkflowRunStatus(value) ? value : fail(field);
}

function text(value: unknown, field: string, fail: Fail): string {
  return typeof value === 'string' ? value : fail(field);
}

function flag(value: unknown, field: string, fail: Fail): boolean {
  return typeof value === 'boolean' ? value : fail(field);
}

function nonNegativeInteger(value: unknown, field: string, fail: Fail): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : fail(field);
}

function u32(value: unknown, field: string, fail: Fail): number {
  const count = nonNegativeInteger(value, field, fail);
  if (count > U32_MAX) fail(field);
  return count;
}

function positiveU32(value: unknown, field: string, fail: Fail): number {
  const count = nonNegativeInteger(value, field, fail);
  if (count === 0 || count > U32_MAX) fail(field);
  return count;
}

function canonicalTimestamp(value: unknown, field: string, fail: Fail): string {
  const timestamp = text(value, field, fail);
  const parsed = Date.parse(timestamp);
  if (!Number.isFinite(parsed) || new Date(parsed).toISOString() !== timestamp) fail(field);
  return timestamp;
}
