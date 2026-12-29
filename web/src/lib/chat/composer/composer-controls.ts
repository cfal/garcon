import type { PermissionMode, ThinkingMode } from '$shared/chat-modes';
import { THINKING_MODES } from '$lib/chat/composer/chat-ui-constants.js';
import { isCodexSolModel } from '$shared/models';

export const COMPOSER_SETTING_BUTTON_CLASS =
	'inline-flex size-9 shrink-0 items-center justify-center rounded-lg border outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50';
const COMPOSER_DEFAULT_TONE =
	'bg-muted text-foreground border-border hover:bg-accent hover:text-accent-foreground';
export const COMPOSER_SETTING_TONES = {
	agent: 'border-composer-agent-setting-border bg-composer-agent-setting text-composer-agent-setting-foreground hover:bg-composer-agent-setting/80',
	info: 'bg-status-info text-status-info-foreground border-status-info-border hover:bg-status-info/90',
	success:
		'bg-status-success text-status-success-foreground border-status-success-border hover:bg-status-success/90',
	warning:
		'bg-status-warning text-status-warning-foreground border-status-warning-border hover:bg-status-warning/90',
};

export type ComposerModeIconId =
	| 'permission-default'
	| 'permission-accept-edits'
	| 'permission-manual-bypass'
	| 'permission-bypass'
	| 'permission-plan'
	| 'thinking-none'
	| 'thinking-low'
	| 'thinking-medium'
	| 'thinking-high'
	| 'thinking-xhigh'
	| 'thinking-max'
	| 'thinking-ultra'
	| 'thinking-persistent';

interface ComposerMenuOption<T extends string = string> {
	value: T;
	label: string;
	description: string;
}

export interface ComposerModeOption<T extends string = string> extends ComposerMenuOption<T> {
	iconId: ComposerModeIconId;
	toneClass: string;
	rainbow?: boolean;
}

const PERMISSION_OPTION_METADATA: Record<
	PermissionMode,
	Omit<ComposerModeOption<PermissionMode>, 'value'>
> = {
	default: {
		label: 'Default',
		description: 'Asks before high-impact operations.',
		iconId: 'permission-default',
		toneClass: COMPOSER_DEFAULT_TONE,
	},
	acceptEdits: {
		label: 'Accept Edits',
		description: 'Allows safe file edits without interruption.',
		iconId: 'permission-accept-edits',
		toneClass: 'bg-secondary text-secondary-foreground border-border hover:bg-secondary/80',
	},
	manualBypass: {
		label: 'Manual Bypass',
		description: 'Starts normally and auto-approves permission prompts.',
		iconId: 'permission-manual-bypass',
		toneClass: COMPOSER_SETTING_TONES.info,
	},
	bypassPermissions: {
		label: 'Bypass Permissions',
		description: 'Runs without permission prompts.',
		iconId: 'permission-bypass',
		toneClass: COMPOSER_SETTING_TONES.warning,
	},
	plan: {
		label: 'Plan Mode',
		description: 'Focuses on planning before execution.',
		iconId: 'permission-plan',
		toneClass: 'bg-card text-card-foreground border-border hover:bg-muted',
	},
};

const THINKING_ICON_METADATA: Record<
	ThinkingMode,
	Pick<ComposerModeOption<ThinkingMode>, 'iconId' | 'toneClass'>
> = {
	none: {
		iconId: 'thinking-none',
		toneClass: COMPOSER_DEFAULT_TONE,
	},
	low: {
		iconId: 'thinking-low',
		toneClass: COMPOSER_SETTING_TONES.info,
	},
	medium: {
		iconId: 'thinking-medium',
		toneClass: COMPOSER_SETTING_TONES.success,
	},
	high: {
		iconId: 'thinking-high',
		toneClass: COMPOSER_SETTING_TONES.warning,
	},
	xhigh: {
		iconId: 'thinking-xhigh',
		toneClass: 'bg-destructive/20 text-foreground border-destructive/40 hover:bg-destructive/30',
	},
	max: {
		iconId: 'thinking-max',
		toneClass: 'bg-destructive/30 text-foreground border-destructive/50 hover:bg-destructive/40',
	},
	ultra: {
		iconId: 'thinking-ultra',
		toneClass: 'bg-destructive/40 text-foreground border-destructive/60 hover:bg-destructive/50',
	},
	persistent: {
		iconId: 'thinking-persistent',
		toneClass: COMPOSER_SETTING_TONES.warning,
	},
};

export function buildPermissionOptions(
	modes: readonly PermissionMode[],
): ComposerModeOption<PermissionMode>[] {
	return modes.map((mode) => ({
		value: mode,
		...PERMISSION_OPTION_METADATA[mode],
	}));
}

export function buildThinkingOptions(
	modes: readonly ThinkingMode[],
	model?: string,
): ComposerModeOption<ThinkingMode>[] {
	return modes.map((modeId) => {
		const mode = THINKING_MODES.find((candidate) => candidate.id === modeId);
		const iconMeta = THINKING_ICON_METADATA[modeId] ?? THINKING_ICON_METADATA.none;
		const rainbow = modeId === 'ultra' && isCodexSolModel(model);
		return {
			value: modeId,
			label: mode?.name ?? modeId,
			description: mode?.description || 'Default thinking behavior.',
			iconId: iconMeta.iconId,
			toneClass: rainbow ? 'rainbow-ultra-surface' : iconMeta.toneClass,
			...(rainbow ? { rainbow: true } : {}),
		};
	});
}
