import { CommandRequestValidationError } from './command-request-validation.js';
import { CHAT_ID_TEMPLATE_TOKEN, RUNTIME_TEMPLATE_VARIABLES, expandTemplate, type RuntimeTemplateValues } from './template-tokens.js';
import { isAgentId, type AgentId } from './agents.js';
import { isSnippetShortName } from './snippets.js';
import { normalizeTagSlug } from './tags.js';

export const PREAMBLE_SCRIPT_MAX_BYTES = 256 * 1024;
export const PREAMBLE_MAX_COUNT = 100;
export const PREAMBLE_TITLE_MAX_CODE_POINTS = 120;
export const PREAMBLE_CONTENT_MAX_LENGTH = 32_000;
const PREAMBLE_COMBINED_MAX_LENGTH = 64_000;
export const PREAMBLE_PATH_RULE_MAX_COUNT = 32;
export const PREAMBLE_AGENT_FILTER_MAX_COUNT = 32;
export const PREAMBLE_TAG_FILTER_MAX_COUNT = 32;
export const PREAMBLE_TAG_MAX_CODE_POINTS = 64;
export const PREAMBLE_FILE_CONTEXT_SEPARATOR = '\n\nReferenced file contents from @file mentions:\n\n';
export const PREAMBLE_CHAT_ID_TOKEN = CHAT_ID_TEMPLATE_TOKEN;

const PREAMBLE_BOUNDARY_KINDS = [
  'new-chat',
  'fork',
  'continuation',
  'agent-switch',
  'selection-change',
] as const;

type PreambleBoundaryKind = (typeof PREAMBLE_BOUNDARY_KINDS)[number];

export type PendingPreambleBoundary =
  | {
      readonly kind: Exclude<PreambleBoundaryKind, 'selection-change'>;
      readonly ownershipEpoch: string;
    }
  | {
      readonly kind: 'selection-change';
      readonly ownershipEpoch: string;
      readonly selectionRevision: number;
    };

export type PreambleId = string;

const PREAMBLE_ID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/u;

export function isPreambleId(value: unknown): value is PreambleId {
  return typeof value === 'string' && PREAMBLE_ID_PATTERN.test(value);
}

const GROUP_PATTERN = /^[a-z][a-z0-9_]{0,63}$/u;

export function preambleCatalogId(selection: string): string {
  return selection.split(':', 1)[0]!;
}

export function preambleSelectionGroup(selection: PreambleId): string {
  return selection.split(':')[1] ?? 'default';
}

export function withPreambleSelectionGroup(selection: PreambleId, group: string): PreambleId {
  const id = preambleCatalogId(selection);
  return group === 'default' ? id : `${id}:${group}`;
}

function isPreambleSelectionId(value: unknown): value is PreambleId {
  if (typeof value !== 'string') return false;
  const [id, group, extra] = value.split(':');
  return isPreambleId(id) && extra === undefined
    && (group === undefined || (group !== 'default' && GROUP_PATTERN.test(group)));
}

export interface ScriptPreamblePreview {
  readonly name: string;
  readonly description?: string;
  readonly version?: string;
  readonly groups: Record<string, { guidance: string; signatures: string[]; exports: string[] }>;
}

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((item) => typeof item === 'string');
}

export function normalizeScriptPreamblePreview(value: unknown): ScriptPreamblePreview | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const { name, description, version } = raw;
  const entries = asRecord(raw.groups);
  if (!entries || !Object.hasOwn(entries, 'default') || typeof name !== 'string' || !name.trim()
    || (description !== undefined && typeof description !== 'string')
    || (version !== undefined && typeof version !== 'string')) return null;
  const groups: ScriptPreamblePreview['groups'] = {};
  for (const [key, entry] of Object.entries(entries)) {
    const group = asRecord(entry);
    if (!GROUP_PATTERN.test(key) || !group || typeof group.guidance !== 'string'
      || !isStringArray(group.signatures) || !isStringArray(group.exports)) return null;
    groups[key] = {
      guidance: group.guidance,
      signatures: [...group.signatures],
      exports: [...group.exports],
    };
  }
  return {
    name,
    ...(description === undefined ? {} : { description }),
    ...(version === undefined ? {} : { version }),
    groups,
  };
}

export type PreambleSelectionChoice =
  | { readonly mode: 'defaults' }
  | {
      readonly mode: 'explicit';
      readonly orderedPreambleIds: readonly PreambleId[];
    };

function parseOrderedPreambleIds(value: readonly unknown[]): readonly PreambleId[] | string {
  if (value.length > PREAMBLE_MAX_COUNT) return 'orderedPreambleIds is too long';
  const ids: PreambleId[] = [];
  const seen = new Set<PreambleId>();
  for (const id of value) {
    if (!isPreambleSelectionId(id)) return 'orderedPreambleIds contains an invalid preamble ID';
    const catalogId = preambleCatalogId(id);
    if (seen.has(catalogId)) return 'orderedPreambleIds contains a duplicate ID';
    seen.add(catalogId);
    ids.push(id);
  }
  return ids;
}

function requiredOrderedPreambleIds(value: readonly unknown[]): readonly PreambleId[] {
  const result = parseOrderedPreambleIds(value);
  if (typeof result === 'string') throw new CommandRequestValidationError(result);
  return result;
}

export function optionalOrderedPreambleIds(value: unknown): readonly PreambleId[] | undefined {
  if (value === undefined) return undefined;
  if (!Array.isArray(value)) {
    throw new CommandRequestValidationError('orderedPreambleIds must be an array');
  }
  return requiredOrderedPreambleIds(value);
}

export function normalizeOrderedPreambleIds(value: unknown): readonly PreambleId[] | null {
  if (!Array.isArray(value)) return null;
  const result = parseOrderedPreambleIds(value);
  return typeof result === 'string' ? null : result;
}

export function normalizePreambleSelectionChoice(value: unknown): PreambleSelectionChoice | null {
  const raw = asRecord(value);
  if (!raw) return null;
  if (raw.mode === 'defaults') {
    if (!hasOnlyKeys(raw, ['mode'])) return null;
    return { mode: 'defaults' };
  }
  if (raw.mode !== 'explicit' || !hasOnlyKeys(raw, ['mode', 'orderedPreambleIds'])) return null;
  const orderedPreambleIds = normalizeOrderedPreambleIds(raw.orderedPreambleIds);
  if (!orderedPreambleIds) return null;
  return { mode: 'explicit', orderedPreambleIds };
}

export interface ChatPreambleSelection {
  readonly revision: number;
  readonly orderedPreambleIds: readonly PreambleId[];
}

export type PreambleSelectionUnavailableReason = 'missing' | 'out-of-scope';

interface PreambleSelectionReference {
  readonly id: PreambleId;
  readonly title: string;
}

interface UnavailablePreambleSelectionReference {
  readonly id: PreambleId;
  readonly reason: PreambleSelectionUnavailableReason;
}

export interface PreambleSelectionProjection {
  readonly catalogRevision: number;
  readonly eligiblePreambles: readonly PreambleSelectionReference[];
  readonly unavailable: readonly UnavailablePreambleSelectionReference[];
}

const PREAMBLE_SELECTION_UNAVAILABLE_REASONS = [
  'missing',
  'out-of-scope',
] as const;

function isPreambleSelectionUnavailableReason(
  value: unknown,
): value is PreambleSelectionUnavailableReason {
  return typeof value === 'string'
    && (PREAMBLE_SELECTION_UNAVAILABLE_REASONS as readonly string[]).includes(value);
}

interface PreambleProjectPathRule {
  readonly executorId?: string | null;
  readonly projectPath: string;
  readonly includeNested: boolean;
}

export type PreambleScope =
  | { readonly type: 'global' }
  | {
      readonly type: 'project-paths';
      readonly rules: readonly PreambleProjectPathRule[];
    };

export type PreambleTagMatchMode = 'any' | 'all';

interface PreambleTagFilter {
  readonly mode: PreambleTagMatchMode;
  readonly tags: readonly string[];
}

export interface PreambleDefinition {
  readonly enabled: boolean;
  readonly title: string;
  readonly snippetShortName?: string;
  readonly content: string;
  readonly script?: string;
  readonly scope: PreambleScope;
  readonly agentIds: readonly AgentId[];
  readonly tagFilter: PreambleTagFilter;
}

type PreambleKind = 'text' | 'script' | 'built-in';

export interface Preamble extends PreambleDefinition {
  readonly id: string;
  readonly kind?: PreambleKind;
  readonly createdAt: string;
  readonly updatedAt: string;
}

export interface PreambleDefinitionInput {
  readonly enabled: boolean;
  readonly title: string;
  readonly snippetShortName?: string;
  readonly content: string;
  readonly script?: string;
  readonly scope: PreambleScope;
  readonly agentIds?: readonly AgentId[];
  readonly tagFilter?: PreambleTagFilter;
}

export interface RestorablePreamble {
  readonly id: PreambleId;
  readonly title: string;
  readonly deleted: boolean;
}

export interface PreamblesSnapshot {
  readonly revision: number;
  readonly preambles: readonly Preamble[];
  readonly restorablePreambles?: readonly RestorablePreamble[];
  readonly textErrors?: Readonly<Record<string, string>>;
  readonly scriptErrors?: Readonly<Record<string, string>>;
}

export interface CreatePreambleRequest {
  readonly expectedRevision: number;
  readonly preamble: PreambleDefinitionInput;
}

export interface UpdatePreambleRequest extends CreatePreambleRequest {
  readonly id: string;
}

export interface RemovePreambleRequest {
  readonly expectedRevision: number;
  readonly id: string;
}

export interface RestorePreamblesRequest {
  readonly expectedRevision: number;
  readonly ids: readonly PreambleId[];
}

export interface ReorderPreamblesRequest {
  readonly expectedRevision: number;
  readonly orderedPreambleIds: readonly string[];
}

export interface PreamblesMutationResponse {
  readonly success: true;
  readonly snapshot: PreamblesSnapshot;
}

export function normalizePreamblesMutationResponse(
  value: unknown,
): PreamblesMutationResponse | null {
  const raw = asRecord(value);
  if (!raw || !hasOnlyKeys(raw, ['success', 'snapshot']) || raw.success !== true) return null;
  const snapshot = normalizePreamblesSnapshot(raw.snapshot);
  return snapshot ? { success: true, snapshot } : null;
}

const PREAMBLES_INVALIDATION_REASONS = [
  'created',
  'updated',
  'removed',
  'reordered',
] as const;

export type PreamblesInvalidationReason = (typeof PREAMBLES_INVALIDATION_REASONS)[number];

export const PREAMBLE_ERROR_CODES = {
  validationFailed: 'PREAMBLE_VALIDATION_FAILED',
  notFound: 'PREAMBLE_NOT_FOUND',
  revisionConflict: 'PREAMBLE_REVISION_CONFLICT',
  revisionExhausted: 'PREAMBLE_REVISION_EXHAUSTED',
  limitReached: 'PREAMBLE_LIMIT_REACHED',
  combinedLimitExceeded: 'PREAMBLE_COMBINED_LIMIT_EXCEEDED',
  projectPathOutsideBase: 'PREAMBLE_PROJECT_PATH_OUTSIDE_BASE',
  projectPathNotFound: 'PREAMBLE_PROJECT_PATH_NOT_FOUND',
  projectPathInaccessible: 'PREAMBLE_PROJECT_PATH_INACCESSIBLE',
  projectPathNotDirectory: 'PREAMBLE_PROJECT_PATH_NOT_DIRECTORY',
  envelopeMismatch: 'PREAMBLE_ENVELOPE_MISMATCH',
  slashCommandBlocked: 'PREAMBLE_SLASH_COMMAND_BLOCKED',
  idCollision: 'PREAMBLE_ID_COLLISION',
  idLifetimeLimitReached: 'PREAMBLE_ID_LIFETIME_LIMIT_REACHED',
  catalogSaveUnknown: 'PREAMBLE_CATALOG_SAVE_UNKNOWN',
  selectionRevisionConflict: 'PREAMBLE_SELECTION_REVISION_CONFLICT',
  selectionCompositionInvalid: 'PREAMBLE_SELECTION_COMPOSITION_INVALID',
  selectionNoticeFailed: 'PREAMBLE_SELECTION_NOTICE_FAILED',
  selectionSaveUnknown: 'PREAMBLE_SELECTION_SAVE_UNKNOWN',
  snippetNameConflict: 'PREAMBLE_SNIPPET_NAME_CONFLICT',
} as const;

export function renderPreambleContent(content: string, values: RuntimeTemplateValues): string {
  return expandTemplate(
    content,
    RUNTIME_TEMPLATE_VARIABLES,
    values,
    PREAMBLE_COMBINED_MAX_LENGTH,
  );
}

function asRecord(value: unknown): Record<string, unknown> | null {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

function hasOnlyKeys(value: Record<string, unknown>, keys: readonly string[]): boolean {
  const allowed = new Set(keys);
  return Object.keys(value).every((key) => allowed.has(key));
}

function nonEmptyString(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function timestamp(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const parsed = new Date(value);
  return Number.isNaN(parsed.getTime()) ? null : parsed.toISOString();
}

export function normalizeChatPreambleSelection(value: unknown): ChatPreambleSelection | null {
  const raw = asRecord(value);
  if (
    !raw
    || !hasOnlyKeys(raw, ['revision', 'orderedPreambleIds'])
    || !Number.isSafeInteger(raw.revision)
    || (raw.revision as number) < 0
  ) return null;
  const orderedPreambleIds = normalizeOrderedPreambleIds(raw.orderedPreambleIds);
  if (!orderedPreambleIds) return null;
  return { revision: raw.revision as number, orderedPreambleIds };
}

function normalizePreambleSelectionReference(
  value: unknown,
): PreambleSelectionReference | null {
  const raw = asRecord(value);
  if (!raw || !hasOnlyKeys(raw, ['id', 'title'])) return null;
  if (!isPreambleSelectionId(raw.id)) return null;
  const title = normalizePreambleTitle(raw.title);
  return title ? { id: raw.id, title } : null;
}

function normalizeUnavailablePreambleSelectionReference(
  value: unknown,
): UnavailablePreambleSelectionReference | null {
  const raw = asRecord(value);
  if (
    !raw
    || !hasOnlyKeys(raw, ['id', 'reason'])
    || !isPreambleSelectionId(raw.id)
    || !isPreambleSelectionUnavailableReason(raw.reason)
  ) return null;
  return { id: raw.id, reason: raw.reason };
}

export function normalizePreambleSelectionProjection(
  value: unknown,
): PreambleSelectionProjection | null {
  const raw = asRecord(value);
  if (
    !raw
    || !hasOnlyKeys(raw, ['catalogRevision', 'eligiblePreambles', 'unavailable'])
    || !Number.isSafeInteger(raw.catalogRevision)
    || (raw.catalogRevision as number) < 0
    || !Array.isArray(raw.eligiblePreambles)
    || raw.eligiblePreambles.length > PREAMBLE_MAX_COUNT
    || !Array.isArray(raw.unavailable)
    || raw.unavailable.length > PREAMBLE_MAX_COUNT
  ) return null;
  const eligiblePreambles: PreambleSelectionReference[] = [];
  const eligibleIds = new Set<PreambleId>();
  for (const item of raw.eligiblePreambles) {
    const reference = normalizePreambleSelectionReference(item);
    if (!reference || eligibleIds.has(preambleCatalogId(reference.id))) return null;
    eligibleIds.add(preambleCatalogId(reference.id));
    eligiblePreambles.push(reference);
  }
  const unavailable: UnavailablePreambleSelectionReference[] = [];
  const unavailableIds = new Set<PreambleId>();
  for (const item of raw.unavailable) {
    const reference = normalizeUnavailablePreambleSelectionReference(item);
    if (!reference || unavailableIds.has(preambleCatalogId(reference.id)) || eligibleIds.has(preambleCatalogId(reference.id))) return null;
    unavailableIds.add(preambleCatalogId(reference.id));
    unavailable.push(reference);
  }
  return { catalogRevision: raw.catalogRevision as number, eligiblePreambles, unavailable };
}

export function isPreamblesInvalidationReason(
  value: unknown,
): value is PreamblesInvalidationReason {
  return typeof value === 'string'
    && (PREAMBLES_INVALIDATION_REASONS as readonly string[]).includes(value);
}

export function normalizePreambleTitle(value: unknown): string | null {
  const title = nonEmptyString(value);
  if (!title || /[\r\n]/u.test(title)) return null;
  return Array.from(title).length <= PREAMBLE_TITLE_MAX_CODE_POINTS ? title : null;
}

function normalizePreambleScope(value: unknown): PreambleScope | null {
  const raw = asRecord(value);
  if (!raw) return null;
  if (raw.type === 'global') {
    return hasOnlyKeys(raw, ['type']) ? { type: 'global' } : null;
  }
  if (
    raw.type !== 'project-paths'
    || !hasOnlyKeys(raw, ['type', 'rules'])
    || !Array.isArray(raw.rules)
    || raw.rules.length < 1
    || raw.rules.length > PREAMBLE_PATH_RULE_MAX_COUNT
  ) return null;
  const rules: PreambleProjectPathRule[] = [];
  const paths = new Set<string>();
  for (const valueRule of raw.rules) {
    const rule = asRecord(valueRule);
    if (!rule || !hasOnlyKeys(rule, ['executorId', 'projectPath', 'includeNested'])) return null;
    const executorId = parseExecutorId(rule.executorId);
    const projectPath = typeof rule.projectPath === 'string' && rule.projectPath.trim() ? rule.projectPath : null;
    const key = JSON.stringify([effectiveExecutorId(executorId), projectPath]);
    if (!executorId || !projectPath || typeof rule.includeNested !== 'boolean' || paths.has(key)) {
      return null;
    }
    paths.add(key);
    rules.push({ projectPath, includeNested: rule.includeNested,
      ...(executorId === LOCAL_EXECUTOR_ID ? {} : { executorId }) });
  }
  return { type: 'project-paths', rules };
}

function normalizePreambleAgentIds(value: unknown): AgentId[] | null {
  if (value === undefined) return [];
  if (!Array.isArray(value) || value.length > PREAMBLE_AGENT_FILTER_MAX_COUNT) return null;
  const agentIds: AgentId[] = [];
  const seen = new Set<AgentId>();
  for (const agentId of value) {
    if (!isAgentId(agentId) || seen.has(agentId)) return null;
    seen.add(agentId);
    agentIds.push(agentId);
  }
  return agentIds;
}

function normalizePreambleTagFilter(value: unknown): PreambleTagFilter | null {
  if (value === undefined) return { mode: 'any', tags: [] };
  const raw = asRecord(value);
  if (
    !raw
    || !hasOnlyKeys(raw, ['mode', 'tags'])
    || (raw.mode !== 'any' && raw.mode !== 'all')
    || !Array.isArray(raw.tags)
    || raw.tags.length > PREAMBLE_TAG_FILTER_MAX_COUNT
  ) return null;
  const tags: string[] = [];
  const seen = new Set<string>();
  for (const valueTag of raw.tags) {
    if (typeof valueTag !== 'string') return null;
    const tag = normalizeTagSlug(valueTag);
    if (
      !tag
      || tag !== valueTag
      || Array.from(tag).length > PREAMBLE_TAG_MAX_CODE_POINTS
      || seen.has(tag)
    ) return null;
    seen.add(tag);
    tags.push(tag);
  }
  return { mode: raw.mode, tags };
}

function normalizePreambleDefinitionInput(value: unknown, unavailable: boolean): PreambleDefinition | null {
  const raw = asRecord(value);
  if (!raw || !hasOnlyKeys(raw, [
    'enabled',
    'title',
    'snippetShortName',
    'content',
    'script',
    'scope',
    'agentIds',
    'tagFilter',
  ])) return null;
  const title = normalizePreambleTitle(raw.title);
  const snippetShortName = raw.snippetShortName;
  const scope = normalizePreambleScope(raw.scope);
  const agentIds = normalizePreambleAgentIds(raw.agentIds);
  const tagFilter = normalizePreambleTagFilter(raw.tagFilter);
  if (
    typeof raw.enabled !== 'boolean'
    || !title
    || (snippetShortName !== undefined && !isSnippetShortName(snippetShortName))
    || typeof raw.content !== 'string'
    || (unavailable
      ? raw.content !== '' || (raw.script !== undefined && (raw.script !== '' || snippetShortName !== undefined))
      : raw.script === undefined
        ? raw.content.trim().length === 0
        : !nonEmptyString(raw.script) || raw.content !== '' || snippetShortName !== undefined)
    || raw.content.length > PREAMBLE_CONTENT_MAX_LENGTH
    || raw.content.includes(PREAMBLE_FILE_CONTEXT_SEPARATOR)
    || !scope
    || !agentIds
    || !tagFilter
  ) return null;
  return {
    enabled: raw.enabled,
    title,
    ...(snippetShortName === undefined ? {} : { snippetShortName }),
    content: raw.content,
    ...(typeof raw.script === 'string' ? { script: raw.script } : {}),
    scope,
    agentIds,
    tagFilter,
  };
}

function normalizePreamble(value: unknown, unavailable: boolean): Preamble | null {
  const raw = asRecord(value);
  if (!raw || !hasOnlyKeys(raw, [
    'id',
    'kind',
    'enabled',
    'title',
    'snippetShortName',
    'content',
    'script',
    'scope',
    'agentIds',
    'tagFilter',
    'createdAt',
    'updatedAt',
  ])) {
    return null;
  }
  const id = isPreambleId(raw.id) ? raw.id : null;
  const kind = raw.kind;
  if ((kind !== undefined && kind !== 'text' && kind !== 'script' && kind !== 'built-in')
    || (kind === 'built-in' && raw.snippetShortName !== undefined)
    || (kind === 'script' && typeof raw.script !== 'string')
    || (kind === 'text' && raw.script !== undefined)) return null;
  const definition = normalizePreambleDefinitionInput({
    enabled: raw.enabled,
    title: raw.title,
    snippetShortName: raw.snippetShortName,
    content: raw.content,
    script: raw.script,
    scope: raw.scope,
    agentIds: raw.agentIds,
    tagFilter: raw.tagFilter,
  }, unavailable);
  const createdAt = timestamp(raw.createdAt);
  const updatedAt = timestamp(raw.updatedAt);
  return id && definition && createdAt && updatedAt
    ? { id, ...(kind === undefined ? {} : { kind }), ...definition, createdAt, updatedAt }
    : null;
}

function normalizeRestorablePreambles(value: unknown): readonly RestorablePreamble[] | null {
  if (!Array.isArray(value)) return null;
  const result: RestorablePreamble[] = [];
  const ids = new Set<string>();
  for (const item of value) {
    const raw = asRecord(item);
    const title = raw ? nonEmptyString(raw.title) : null;
    if (!raw || !hasOnlyKeys(raw, ['id', 'title', 'deleted']) || !isPreambleId(raw.id)
      || !title || typeof raw.deleted !== 'boolean' || ids.has(raw.id)) return null;
    ids.add(raw.id);
    result.push({ id: raw.id, title, deleted: raw.deleted });
  }
  return result;
}

export function normalizePreamblesSnapshot(value: unknown): PreamblesSnapshot | null {
  const raw = asRecord(value);
  if (
    !raw
    || !hasOnlyKeys(raw, ['revision', 'preambles', 'restorablePreambles', 'scriptErrors', 'textErrors'])
    || !Number.isSafeInteger(raw.revision)
    || (raw.revision as number) < 0
    || !Array.isArray(raw.preambles)
    || raw.preambles.length > PREAMBLE_MAX_COUNT
  ) return null;
  const restorablePreambles = raw.restorablePreambles === undefined
    ? []
    : normalizeRestorablePreambles(raw.restorablePreambles);
  if (!restorablePreambles) return null;
  const textErrors = raw.textErrors === undefined ? {} : asRecord(raw.textErrors);
  const errors = raw.scriptErrors === undefined ? {} : asRecord(raw.scriptErrors);
  if (!textErrors || !Object.values(textErrors).every(nonEmptyString)
    || !errors || !Object.values(errors).every(nonEmptyString)) return null;
  const preambles: Preamble[] = [];
  const ids = new Set<string>();
  const snippetShortNames = new Set<string>();
  for (const item of raw.preambles) {
    const row = asRecord(item);
    if (!row || typeof row.id !== 'string') return null;
    const brokenText = Object.hasOwn(textErrors, row.id);
    if (brokenText && row.script !== undefined) return null;
    const preamble = normalizePreamble(item, (brokenText && row.content === '') || (row.script === '' && Object.hasOwn(errors, row.id)));
    if (
      !preamble
      || ids.has(preamble.id)
      || (preamble.snippetShortName !== undefined
        && snippetShortNames.has(preamble.snippetShortName))
    ) return null;
    ids.add(preamble.id);
    if (preamble.snippetShortName !== undefined) {
      snippetShortNames.add(preamble.snippetShortName);
    }
    preambles.push(preamble);
  }
  if (!Object.keys(textErrors).every(id => ids.has(id))) return null;
  return {
    revision: raw.revision as number,
    preambles,
    ...(raw.restorablePreambles === undefined ? {} : { restorablePreambles }),
    ...(raw.textErrors === undefined ? {} : { textErrors: textErrors as Record<string, string> }),
    ...(raw.scriptErrors === undefined
      ? {}
      : { scriptErrors: errors as Record<string, string> }),
  };
}
import { effectiveExecutorId, parseExecutorId, LOCAL_EXECUTOR_ID } from './executors.js';
