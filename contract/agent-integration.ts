import { isRecord, type JsonObject } from './json.js';

export interface AgentSettingsEnvelope {
  readonly ownerId: string;
  readonly schemaVersion: number;
  readonly values: JsonObject;
}

const AGENT_SETTING_LABEL_KEYS = ['thinking', 'mode', 'speed'] as const;
export type AgentSettingLabelKey = (typeof AGENT_SETTING_LABEL_KEYS)[number];

const AGENT_SETTING_OPTION_LABEL_KEYS = [
  'automatic',
  'enabled',
  'disabled',
] as const;
export type AgentSettingOptionLabelKey = (typeof AGENT_SETTING_OPTION_LABEL_KEYS)[number];

const AGENT_SETTING_OPTION_DESCRIPTION_KEYS = [
  'thinkingAutomatic',
  'thinkingEnabled',
  'thinkingDisabled',
] as const;
export type AgentSettingOptionDescriptionKey =
  (typeof AGENT_SETTING_OPTION_DESCRIPTION_KEYS)[number];

export interface AgentOption {
  readonly value: string;
  readonly label: string;
  readonly labelKey?: AgentSettingOptionLabelKey;
  readonly description?: string;
  readonly descriptionKey?: AgentSettingOptionDescriptionKey;
}

interface AgentSettingDescriptorBase {
  readonly key: string;
  readonly label: string;
  readonly labelKey?: AgentSettingLabelKey;
}

export type AgentSettingDescriptor = AgentSettingDescriptorBase & (
  | { readonly type: 'boolean' }
  | { readonly type: 'enum'; readonly options: readonly AgentOption[] }
  | { readonly type: 'number'; readonly min: number; readonly max: number; readonly step: number }
  | { readonly type: 'string' }
  | { readonly type: 'credential-ref'; readonly credentialKind: string }
);

export function isAgentSettingLabelKey(value: unknown): value is AgentSettingLabelKey {
  return AGENT_SETTING_LABEL_KEYS.includes(value as AgentSettingLabelKey);
}

export function isAgentSettingOptionLabelKey(value: unknown): value is AgentSettingOptionLabelKey {
  return AGENT_SETTING_OPTION_LABEL_KEYS.includes(value as AgentSettingOptionLabelKey);
}

export function isAgentSettingOptionDescriptionKey(
  value: unknown,
): value is AgentSettingOptionDescriptionKey {
  return AGENT_SETTING_OPTION_DESCRIPTION_KEYS.includes(value as AgentSettingOptionDescriptionKey);
}

export function parseAgentSettingsEnvelope(value: unknown): AgentSettingsEnvelope | null {
  if (!isRecord(value)) return null;
  if (typeof value.ownerId !== 'string' || !value.ownerId) return null;
  if (!Number.isSafeInteger(value.schemaVersion) || Number(value.schemaVersion) < 1) return null;
  if (!isJsonObject(value.values)) return null;
  return {
    ownerId: value.ownerId,
    schemaVersion: Number(value.schemaVersion),
    values: value.values,
  };
}

export function parseAgentSettingsById(
  value: unknown,
): Record<string, AgentSettingsEnvelope> | null {
  if (!isRecord(value)) return null;
  const parsed: Record<string, AgentSettingsEnvelope> = {};
  for (const [agentId, candidate] of Object.entries(value)) {
    const envelope = parseAgentSettingsEnvelope(candidate);
    if (!envelope || envelope.ownerId !== agentId) return null;
    parsed[agentId] = envelope;
  }
  return parsed;
}

function isJsonObject(value: unknown): value is JsonObject {
  return isRecord(value) && Object.values(value).every(isJsonValue);
}

function isJsonValue(value: unknown): boolean {
  if (value === null) return true;
  if (typeof value === 'string' || typeof value === 'boolean') return true;
  if (typeof value === 'number') return Number.isFinite(value);
  if (Array.isArray(value)) return value.every(isJsonValue);
  return isJsonObject(value);
}
