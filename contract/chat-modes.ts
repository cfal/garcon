export const PERMISSION_MODE_VALUES = [
  'default',
  'acceptEdits',
  'manualBypass',
  'bypassPermissions',
  'plan',
] as const;

export type PermissionMode = typeof PERMISSION_MODE_VALUES[number];
export const DEFAULT_PERMISSION_MODE: PermissionMode = 'default';

export const THINKING_MODE_VALUES = [
  'none',
  'low',
  'medium',
  'high',
  'xhigh',
  'max',
  'ultra',
  'persistent',
] as const;

export type ThinkingMode = typeof THINKING_MODE_VALUES[number];
export const DEFAULT_THINKING_MODE: ThinkingMode = 'none';

const LEGACY_THINKING_MODE_ALIASES: Record<string, ThinkingMode> = {
  'think': 'low',
  'think-hard': 'medium',
  'think-harder': 'high',
  'ultrathink': 'max',
};

export const CLAUDE_THINKING_MODE_VALUES = [
  'auto',
  'on',
  'off',
] as const;

export type ClaudeThinkingMode = typeof CLAUDE_THINKING_MODE_VALUES[number];

const PERMISSION_MODE_SET = new Set<string>(PERMISSION_MODE_VALUES);
const THINKING_MODE_SET = new Set<string>(THINKING_MODE_VALUES);

export function isPermissionMode(value: unknown): value is PermissionMode {
  return typeof value === 'string' && PERMISSION_MODE_SET.has(value);
}

export function isThinkingMode(value: unknown): value is ThinkingMode {
  return typeof value === 'string' && THINKING_MODE_SET.has(value);
}

export function normalizePermissionMode(
  value: unknown,
  fallback: PermissionMode = DEFAULT_PERMISSION_MODE,
): PermissionMode {
  return isPermissionMode(value) ? value : fallback;
}

export function coerceThinkingMode(value: unknown): ThinkingMode | null {
  if (isThinkingMode(value)) return value;
  if (typeof value === 'string' && Object.hasOwn(LEGACY_THINKING_MODE_ALIASES, value)) {
    return LEGACY_THINKING_MODE_ALIASES[value];
  }
  return null;
}

export function normalizeThinkingMode(
  value: unknown,
  fallback: ThinkingMode = DEFAULT_THINKING_MODE,
): ThinkingMode {
  return coerceThinkingMode(value) ?? fallback;
}
