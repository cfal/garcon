import { isRecord } from '../../../../contract/json.js';
import { createLogger } from '../../common/log.js';
import {
  resolveAutomaticTitleGenerationContext, resolveGenerationContextForSelection,
  type GenerationContext, type GenerationDiscoveryAgents, type SettingsGenerationDiscovery,
} from './generation-config-source.js';
import { resolveEffectiveGenerationConfig, type EffectiveGenerationConfig } from './generation-effective.js';
import { createGenerationRequestSignal, GENERATION_PROVIDER_TIMEOUT_MS } from './generation-limits.js';

export type TitleModelUse = 'automatic' | 'on-demand';
export const TITLE_MODEL_UNAVAILABLE_MESSAGE = 'Title generation is unavailable because no generation model is configured or ready.';

const logger = createLogger('settings:title-model');

type TitleModelQuery = Omit<EffectiveGenerationConfig, 'enabled' | 'source'> & {
  permissionMode: 'default';
  timeoutMs: number;
  signal: AbortSignal;
};

export type TitleModelAgents = GenerationDiscoveryAgents & SettingsGenerationDiscovery & {
  runSingleQuery(prompt: string, options: TitleModelQuery): Promise<string>;
};

function onDemandTitleSelection(persisted: unknown): unknown {
  const settings = isRecord(persisted) ? persisted : {};
  // On demand, a saved target is always enabled. Without one, Auto decides from readiness.
  const hasSavedTarget = ['agentId', 'model', 'apiProviderId', 'modelEndpointId']
    .some(key => typeof settings[key] === 'string');
  return { ...settings, enabled: hasSavedTarget ? true : undefined };
}

export async function resolveAutomaticTitleModelQuery(
  agents: SettingsGenerationDiscovery,
  persisted: unknown,
  externalSignal?: AbortSignal,
): Promise<TitleModelQuery | null> {
  if (isRecord(persisted) && persisted.enabled === false) return null;
  const signal = createGenerationRequestSignal(externalSignal);
  const context = await resolveAutomaticTitleGenerationContext(agents, persisted, signal);
  return titleModelQuery(persisted, context, 'automatic', signal);
}

export async function resolveOnDemandTitleModelQuery(
  agents: GenerationDiscoveryAgents,
  persisted: unknown,
  externalSignal?: AbortSignal,
): Promise<TitleModelQuery | null> {
  const signal = createGenerationRequestSignal(externalSignal);
  const context = await resolveGenerationContextForSelection(agents, persisted, signal);
  return titleModelQuery(onDemandTitleSelection(persisted), context, 'on-demand', signal);
}

function titleModelQuery(
  persisted: unknown,
  context: GenerationContext,
  use: TitleModelUse,
  signal: AbortSignal,
): TitleModelQuery | null {
  const { enabled, source: _source, ...target } = resolveEffectiveGenerationConfig({ persisted, ...context });
  if (!enabled) return null;
  if (!target.agentId || !target.model) {
    if (use === 'automatic') logger.warn('chat-title: generation failed:', TITLE_MODEL_UNAVAILABLE_MESSAGE);
    return null;
  }
  return { ...target, permissionMode: 'default', timeoutMs: GENERATION_PROVIDER_TIMEOUT_MS, signal };
}
