import { isRecord } from './json.js';

export const LOCAL_EXECUTOR_ID = 'local';
export const LOCAL_EXECUTOR_LABEL = 'Local';
type ExecutorId = string;
export type ExecutorDirection = 'executor-connects' | 'controller-connects';

export function effectiveExecutorId(value?: string | null): ExecutorId {
  return value ?? LOCAL_EXECUTOR_ID;
}

export function isRemoteExecutorId(value: unknown): value is string {
  return typeof value === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/u.test(value);
}

export function isExecutorSecret(value: unknown): value is string {
  return typeof value === 'string' && /^[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]$/u.test(value);
}

export function isExecutorId(value: unknown): value is string {
  return value === LOCAL_EXECUTOR_ID || isRemoteExecutorId(value);
}

export function parseExecutorId(value: unknown): ExecutorId | null {
  return value == null ? LOCAL_EXECUTOR_ID : isExecutorId(value) ? value : null;
}

type ExecutorSnapshotAvailability = 'ready' | 'reconnecting' | 'offline';

interface ExecutorBulkStatus {
  readonly availability: 'connecting' | 'ready' | 'reconnecting' | 'offline';
  readonly lastError: { readonly code: string; readonly message: string } | null;
}

export interface ExecutorSnapshot {
  readonly id: string;
  readonly label: string;
  readonly kind: 'local' | 'remote';
  readonly enabled: boolean;
  readonly allowControllerCli: boolean;
  readonly allowExecutorManagement: boolean;
  readonly direction: ExecutorDirection | null;
  readonly availability: ExecutorSnapshotAvailability;
  readonly bulk: ExecutorBulkStatus | null;
  readonly instanceId: string | null;
  readonly projectBasePath: string | null;
  readonly lastError: { readonly code: string; readonly message: string } | null;
  readonly executorServices: {
    readonly files: boolean;
    readonly git: boolean;
    readonly gh: boolean;
    readonly terminals: boolean;
    readonly directoryCreation: boolean;
    readonly browser: boolean;
    readonly scriptEvaluation: boolean;
  };
}

export type CreateExecutorRequest = {
  readonly label: string;
  readonly allowControllerCli?: boolean;
  readonly allowExecutorManagement?: boolean;
  readonly noTls?: boolean;
  readonly allowUnverifiedTls?: boolean;
} & (
  | { readonly direction: 'executor-connects'; readonly advertisedUrl?: string }
  | { readonly direction: 'controller-connects'; readonly connectionUrl: string }
);

export interface UpdateExecutorRequest {
  readonly label?: string;
  readonly enabled?: boolean;
  readonly allowControllerCli?: boolean;
  readonly allowExecutorManagement?: boolean;
  readonly connection?: {
    readonly direction: ExecutorDirection;
    readonly connectionUrl?: string;
    readonly noTls: boolean;
    readonly allowUnverifiedTls?: boolean;
    readonly expectedRevision?: string;
  };
}

export interface ExecutorConnection {
  readonly connectionUrl: string;
  readonly noTls: boolean;
  readonly allowUnverifiedTls: boolean;
}

export interface BrowserExecutorConnection {
  readonly revision: string;
  readonly direction: ExecutorDirection;
  readonly targetUrl?: string;
  readonly noTls: boolean;
  readonly allowUnverifiedTls: boolean;
}

export interface BrowserCreatedExecutor extends BrowserExecutorConnection {
  readonly id: string;
}

function hasOnlyKeys(value: Record<string, unknown>, allowed: readonly string[]): boolean {
  return Object.keys(value).every((key) => allowed.includes(key));
}

function isLabel(value: unknown): value is string {
  return typeof value === 'string' && value.trim().length > 0 && value.length <= 100;
}

function parseExecutorSnapshot(value: unknown): ExecutorSnapshot | null {
  if (!isRecord(value) || !hasOnlyKeys(value, ['id', 'label', 'kind', 'enabled', 'direction', 'availability', 'bulk', 'instanceId', 'projectBasePath', 'lastError', 'executorServices', 'allowControllerCli', 'allowExecutorManagement'])
    || typeof value.allowExecutorManagement !== 'boolean'
    || typeof value.allowControllerCli !== 'boolean'
    || !isExecutorId(value.id) || !isLabel(value.label) || typeof value.enabled !== 'boolean'
    || (value.availability !== 'ready' && value.availability !== 'reconnecting' && value.availability !== 'offline')
    || !(value.instanceId === null || typeof value.instanceId === 'string' && value.instanceId.length > 0 && value.instanceId.length <= 128)
    || !(value.projectBasePath === null || typeof value.projectBasePath === 'string')) return null;
  if (value.id === LOCAL_EXECUTOR_ID
    ? value.kind !== 'local' || value.direction !== null || !value.enabled
    : value.kind !== 'remote' || (value.direction !== 'executor-connects' && value.direction !== 'controller-connects')) return null;
  const services = value.executorServices;
  if (!isRecord(services) || !hasOnlyKeys(services, ['files', 'git', 'gh', 'terminals', 'directoryCreation', 'browser', 'scriptEvaluation'])
    || typeof services.files !== 'boolean' || typeof services.git !== 'boolean' || typeof services.gh !== 'boolean' || typeof services.terminals !== 'boolean'
    || typeof services.directoryCreation !== 'boolean' || typeof services.browser !== 'boolean' || typeof services.scriptEvaluation !== 'boolean') return null;
  if (!isExecutorError(value.lastError)) return null;
  if (value.kind === 'local') {
    if (value.bulk !== null) return null;
  } else {
    const bulk = value.bulk;
    if (!isRecord(bulk) || !hasOnlyKeys(bulk, ['availability', 'lastError'])
      || (bulk.availability !== 'connecting' && bulk.availability !== 'ready'
        && bulk.availability !== 'reconnecting' && bulk.availability !== 'offline')
      || !isExecutorError(bulk.lastError)) return null;
  }
  return value as unknown as ExecutorSnapshot;
}

function isExecutorError(value: unknown): boolean {
  return value === null || isRecord(value) && hasOnlyKeys(value, ['code', 'message'])
    && typeof value.code === 'string' && typeof value.message === 'string';
}

export function parseExecutors(value: unknown): readonly ExecutorSnapshot[] | null {
  if (!Array.isArray(value)) return null;
  const executors: ExecutorSnapshot[] = [];
  const ids = new Set<string>();
  for (const candidate of value) {
    const executor = parseExecutorSnapshot(candidate);
    if (!executor || ids.has(executor.id)) return null;
    ids.add(executor.id);
    executors.push(executor);
  }
  return executors;
}

export function parseBrowserExecutorConnection(value: unknown): BrowserExecutorConnection | null {
  if (!isRecord(value) || !hasOnlyKeys(value, ['id', 'revision', 'direction', 'targetUrl', 'noTls', 'allowUnverifiedTls'])
    || typeof value.revision !== 'string' || !value.revision
    || (value.direction !== 'executor-connects' && value.direction !== 'controller-connects')
    || typeof value.noTls !== 'boolean' || typeof value.allowUnverifiedTls !== 'boolean') return null;
  if (value.targetUrl !== undefined) {
    if (value.direction !== 'controller-connects' || typeof value.targetUrl !== 'string') return null;
    try {
      if (new URL(value.targetUrl).hash) return null;
    } catch {
      return null;
    }
  }
  return {
    revision: value.revision,
    direction: value.direction,
    ...(typeof value.targetUrl === 'string' ? { targetUrl: value.targetUrl } : {}),
    noTls: value.noTls,
    allowUnverifiedTls: value.allowUnverifiedTls,
  };
}

export function parseBrowserCreatedExecutor(value: unknown): BrowserCreatedExecutor | null {
  const connection = parseBrowserExecutorConnection(value);
  if (!connection || !isRecord(value) || !isRemoteExecutorId(value.id)) return null;
  return { id: value.id, ...connection };
}
