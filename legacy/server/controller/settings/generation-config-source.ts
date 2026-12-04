import type { AgentCatalogEntry, AgentModelOption } from '../../../../contract/agents.js';
import { GENERATION_UI_SETTING_KEYS, generationSelectionExecutorError } from '../../../../contract/settings.js';
import { errorMessage } from '../../common/errors.js';
import { createLogger } from '../../common/log.js';
import type { AgentRegistryServiceContract } from '../agents/registry.js';
import {
  generationAvailabilityAgents, generationCatalogNeeded, needsGenerationAvailability, resolveEffectiveGenerationConfig,
} from './generation-effective.js';
import type { UiSettings } from './types.js';

const logger = createLogger('settings:generation-config-source');

export interface GenerationContext {
  authByAgent: Record<string, { authenticated?: boolean }>;
  readinessByAgent: Record<string, { ready?: boolean }>;
  modelsByAgent: Record<string, AgentModelOption[]>;
  generationByAgent: Record<string, { priority: number; model: string }>;
}

export interface GenerationDiscoveryAgents {
  getAgentAuthStatusMap(): Promise<Record<string, unknown>>;
  getAgentReadinessMap(authByAgent?: Record<string, unknown>): Promise<Record<string, unknown>>;
  getAgentCatalogEntries(): Promise<AgentCatalogEntry[]>;
}

function emptyGenerationContext(): GenerationContext {
  return {
    authByAgent: {},
    readinessByAgent: {},
    modelsByAgent: {},
    generationByAgent: {},
  };
}

function abortReason(signal: AbortSignal): unknown {
  return signal.reason ?? new DOMException('The operation was aborted.', 'AbortError');
}

function waitForPromiseWithSignal<T>(promise: Promise<T>, signal?: AbortSignal): Promise<T> {
  if (!signal) return promise;
  if (signal.aborted) return Promise.reject(abortReason(signal));

  return new Promise<T>((resolve, reject) => {
    const onAbort = () => reject(abortReason(signal));
    signal.addEventListener('abort', onAbort, { once: true });
    promise.then(
      (value) => {
        signal.removeEventListener('abort', onAbort);
        resolve(value);
      },
      (error) => {
        signal.removeEventListener('abort', onAbort);
        reject(error);
      },
    );
  });
}

function asObject(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown>
    : {};
}

async function getAgentCatalogEntries(source: GenerationDiscoveryAgents): Promise<AgentCatalogEntry[]> {
  return source.getAgentCatalogEntries();
}

function modelsByAgentFromCatalog(entries: AgentCatalogEntry[]): Record<string, AgentModelOption[]> {
  return Object.fromEntries(
    entries.map((entry) => [
      entry.id,
      Array.isArray(entry.models) ? entry.models : [],
    ]),
  );
}

function generationByAgentFromCatalog(
  entries: AgentCatalogEntry[],
): Record<string, { priority: number; model: string }> {
  return Object.fromEntries(entries.flatMap((entry) => (
    entry.generation ? [[entry.id, entry.generation] as const] : []
  )));
}

function authByAgentFromRaw(raw: Record<string, unknown>): Record<string, { authenticated?: boolean }> {
  return Object.fromEntries(
    Object.entries(raw).map(([agentId, value]) => {
      const entry = asObject(value);
      return [agentId, { authenticated: entry.authenticated === true }];
    }),
  );
}

function readinessByAgentFromRaw(raw: Record<string, unknown>): Record<string, { ready?: boolean }> {
  return Object.fromEntries(
    Object.entries(raw).map(([agentId, value]) => {
      const entry = asObject(value);
      return [agentId, { ready: entry.ready === true }];
    }),
  );
}

export async function resolveGenerationContext(source: GenerationDiscoveryAgents): Promise<GenerationContext> {
  const catalogPromise = getAgentCatalogEntries(source);
  const [authResult, catalogResult] = await Promise.allSettled([
    source.getAgentAuthStatusMap(),
    catalogPromise,
  ]);
  const rawAuthByAgent = authResult.status === 'fulfilled' ? authResult.value : {};
  if (authResult.status === 'rejected') {
    logger.warn('generation auth discovery failed:', errorMessage(authResult.reason));
  }

  const [readinessResult] = await Promise.allSettled([
    source.getAgentReadinessMap(rawAuthByAgent),
  ]);
  const rawReadinessByAgent = readinessResult.status === 'fulfilled' ? readinessResult.value : {};
  if (readinessResult.status === 'rejected') {
    logger.warn('generation readiness discovery failed:', errorMessage(readinessResult.reason));
  }

  const catalogEntries = catalogResult.status === 'fulfilled' ? catalogResult.value : [];
  if (catalogResult.status === 'rejected') {
    logger.warn('generation model discovery failed:', errorMessage(catalogResult.reason));
  }

  return {
    authByAgent: authByAgentFromRaw(rawAuthByAgent),
    readinessByAgent: readinessByAgentFromRaw(rawReadinessByAgent),
    modelsByAgent: modelsByAgentFromCatalog(catalogEntries),
    generationByAgent: generationByAgentFromCatalog(catalogEntries),
  };
}

export function hasExplicitGenerationSelection(persisted: unknown): boolean {
  if (!persisted || typeof persisted !== 'object' || Array.isArray(persisted)) return false;
  const config = persisted as Record<string, unknown>;
  return typeof config.agentId === 'string'
    && config.agentId.trim().length > 0
    && typeof config.model === 'string'
    && config.model.trim().length > 0;
}

export async function resolveGenerationContextForSelection(
  source: GenerationDiscoveryAgents,
  persisted: unknown,
  signal?: AbortSignal,
): Promise<GenerationContext> {
  const [context] = await resolveGenerationContextsForSelections(source, [persisted], signal);
  return context;
}

export async function resolveGenerationContextsForSelections(
  source: GenerationDiscoveryAgents,
  persistedSelections: readonly unknown[],
  signal?: AbortSignal,
): Promise<GenerationContext[]> {
  if (signal?.aborted) throw abortReason(signal);

  const explicitSelections = persistedSelections.map(hasExplicitGenerationSelection);
  if (explicitSelections.every(Boolean)) {
    return explicitSelections.map(() => emptyGenerationContext());
  }

  const discovered = await waitForPromiseWithSignal(resolveGenerationContext(source), signal);
  return explicitSelections.map((isExplicit) => isExplicit ? emptyGenerationContext() : discovered);
}

export type SettingsGenerationDiscovery = Pick<AgentRegistryServiceContract,
  'localGenerationInventory' | 'getAgentAuthStatusMap' | 'getAgentReadinessMap' | 'getAgentCatalogEntry'>;

async function settingsDiscoveryFact<T>(facet: string, read: () => T | Promise<T>, fallback: T): Promise<T> {
  try {
    return await read();
  } catch (error) {
    logger.warn(`generation ${facet} discovery failed:`, errorMessage(error));
    return fallback;
  }
}

export async function resolveSettingsGenerationContexts(source: SettingsGenerationDiscovery, ui: UiSettings): Promise<GenerationContext[]> {
  return resolveDemandedGenerationContexts(source, GENERATION_UI_SETTING_KEYS.map(key => ({
    persisted: ui[key],
    usesEnabled: key === 'chatTitle',
  })));
}

export async function resolveAutomaticTitleGenerationContext(
  source: SettingsGenerationDiscovery, persisted: unknown, signal: AbortSignal,
): Promise<GenerationContext> {
  if (signal.aborted) throw abortReason(signal);
  const [context] = await waitForPromiseWithSignal(
    resolveDemandedGenerationContexts(source, [{ persisted, usesEnabled: true }]),
    signal,
  );
  return context;
}

async function resolveDemandedGenerationContexts(
  source: SettingsGenerationDiscovery,
  selections: readonly { persisted: unknown; usesEnabled: boolean }[],
): Promise<GenerationContext[]> {
  const demand = selections.map(({ persisted, usesEnabled }) => {
    return hasExplicitGenerationSelection(persisted) || generationSelectionExecutorError(persisted)
      ? null
      : { persisted, availability: needsGenerationAvailability(persisted, usesEnabled) };
  });
  const empty = emptyGenerationContext();
  if (demand.every(selection => selection === null)) return demand.map(() => empty);

  const inventory = await settingsDiscoveryFact<ReturnType<SettingsGenerationDiscovery['localGenerationInventory']>>(
    'model', () => source.localGenerationInventory(), new Map(),
  );
  const generationByAgent = Object.fromEntries(
    [...inventory].flatMap(([id, generation]) => generation ? [[id, generation] as const] : []),
  );
  const availabilityAgents = generationAvailabilityAgents(generationByAgent);
  const context: GenerationContext = {
    ...empty,
    generationByAgent,
    // The no-ready-agent fallback uses inventory keys even when no models were listed.
    modelsByAgent: Object.fromEntries([...inventory.keys()].map(id => [id, []])),
  };
  if (availabilityAgents.size && demand.some(selection => selection?.availability)) {
    const auth = await settingsDiscoveryFact('auth', () => source.getAgentAuthStatusMap(undefined, availabilityAgents), {});
    const readiness = await settingsDiscoveryFact('readiness', () => source.getAgentReadinessMap(auth, undefined, availabilityAgents), {});
    context.authByAgent = authByAgentFromRaw(auth);
    context.readinessByAgent = readinessByAgentFromRaw(readiness);
  }

  const catalogs = new Set<string>();
  for (const selection of demand) {
    if (!selection) continue;
    const { agentId } = resolveEffectiveGenerationConfig({ ...context, persisted: selection.persisted });
    if (inventory.has(agentId) && generationCatalogNeeded(selection.persisted, agentId, generationByAgent)) {
      catalogs.add(agentId);
    }
  }
  const entries = await settingsDiscoveryFact('model', () => Promise.all(
    [...catalogs].map(id => source.getAgentCatalogEntry(id)),
  ), []);
  for (const entry of entries) {
    if (entry) context.modelsByAgent[entry.id] = entry.models;
  }
  return demand.map(selection => selection ? context : empty);
}
