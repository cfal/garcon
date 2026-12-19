import { vi } from 'vitest';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import {
	SCRIPT_PERMISSION_KEYS,
	type CliDefaults,
	type ScriptPermissionKey,
	type ScriptPermissionProfile,
	type ScriptPermissionValue,
	type ScriptProfileRules,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import type {
	AgentCommandsFeatureSettings,
	RemoteSettingsSnapshot,
	UpdateRemoteSettingsInput,
} from '$shared/settings';
import type { PermissionsSettingsRemoteSettings } from '../permissions-settings-session.svelte';

const ALL_DENY = Object.fromEntries(
	SCRIPT_PERMISSION_KEYS.map((key) => [key, 'deny']),
) as ScriptProfileRules;

const ALL_ALLOW = Object.fromEntries(
	SCRIPT_PERMISSION_KEYS.map((key) => [key, 'allow']),
) as ScriptProfileRules;

export function makeProfile(
	id: string,
	name: string,
	rules: ScriptProfileRules = ALL_DENY,
): ScriptPermissionProfile {
	return { id, name, rules: { ...rules } };
}

export const BUILT_IN_PROFILES: ScriptPermissionProfile[] = [
	makeProfile('read-only', 'Read-only', {
		...ALL_DENY,
		chat_id: 'allow',
		list_children: 'allow',
		read_tickets: 'allow',
	}),
	makeProfile('user', 'User', {
		...ALL_DENY,
		chat_id: 'allow',
		persist: 'allow',
		add_row: 'allow',
		list_children: 'allow',
		reply_parent: 'allow',
		send_message: 'allow',
		read_tickets: 'allow',
	}),
	makeProfile('delegator', 'Delegator', {
		...ALL_DENY,
		chat_id: 'allow',
		persist: 'allow',
		add_row: 'allow',
		list_children: 'allow',
		start_chat: 'allow',
		resume_chat: 'allow',
		stop_chat: 'allow',
		reply_parent: 'allow',
		watch_turns: 'allow',
		send_message: 'allow',
		read_tickets: 'allow',
	}),
	makeProfile('admin', 'Admin', ALL_ALLOW),
];

export const RESOLVED_DEFAULTS: Record<ScriptPermissionKey, ScriptPermissionValue> = {
	...SCRIPT_PERMISSION_BUILT_INS,
};

export const DEFAULT_CLI_DEFAULTS: CliDefaults = {
	scope: 'this-executor',
	rules: { chat_metadata: 'allow', transcripts: 'deny' },
};

export function makeWorkspaceSnapshot(
	overrides: Partial<WorkspaceScriptPolicySnapshot> = {},
): WorkspaceScriptPolicySnapshot {
	return {
		masterEnabled: true,
		scriptPolicyConfigured: false,
		scriptsEnabled: false,
		scriptDefaults: { read_chat: 'deny' },
		localScriptLimits: { allowWorkspaceReads: false },
		cliDefaults: { ...DEFAULT_CLI_DEFAULTS, rules: { ...DEFAULT_CLI_DEFAULTS.rules } },
		policyRevision: '10',
		builtInProfiles: BUILT_IN_PROFILES.map((profile) =>
			makeProfile(profile.id, profile.name, profile.rules),
		),
		profiles: [],
		resolvedScriptDefaults: { ...RESOLVED_DEFAULTS },
		...overrides,
	};
}

export function makeAgentCommands(
	overrides: Partial<AgentCommandsFeatureSettings> = {},
): AgentCommandsFeatureSettings {
	return {
		enabled: true,
		chatIdDiscovery: true,
		sendMessage: true,
		startAgent: true,
		resumeAgent: true,
		schedule: true,
		tickets: true,
		scriptsEnabled: false,
		scriptPolicyConfigured: false,
		...overrides,
	};
}

export function makeRemoteSettings(
	agentCommands: AgentCommandsFeatureSettings = makeAgentCommands(),
	version = 10,
): RemoteSettingsSnapshot {
	return {
		version,
		features: {
			transcriptSearch: { enabled: false },
			agentCommands,
		},
		ui: {},
		uiEffective: {},
		paths: { pinnedProjectPaths: [], browseStartPath: '', recentProjectPaths: [] },
		pinnedChatIds: [],
		recentAgentSettings: [],
		executionDefaults: {
			global: { permissionMode: 'default', thinkingMode: 'none', agentSettingsById: {} },
			byAgent: {},
		},
		projectBasePath: '/workspace',
		telegram: {
			botTokenAvailable: false,
			botUsername: null,
			botFirstName: null,
			recipientUsername: null,
			recipientDisplayName: null,
			recipientLinked: false,
			pendingLink: false,
			linkUrl: null,
		},
	};
}

export interface RemoteSettingsHarness extends PermissionsSettingsRemoteSettings {
	setSnapshot(next: RemoteSettingsSnapshot): void;
}

export function createRemoteSettingsHarness(
	initial: RemoteSettingsSnapshot = makeRemoteSettings(),
): RemoteSettingsHarness {
	let current = initial;
	const update = vi.fn<(patch: UpdateRemoteSettingsInput) => Promise<RemoteSettingsSnapshot>>(
		async (patch) => {
			current = makeRemoteSettings(
				{
					...current.features.agentCommands,
					...(patch.features?.agentCommands ?? {}),
				},
				current.version + 1,
			);
			return current;
		},
	);
	const refreshLatest = vi.fn<() => Promise<RemoteSettingsSnapshot>>(async () => current);
	return {
		get snapshot() {
			return current;
		},
		update,
		refreshLatest,
		setSnapshot(next: RemoteSettingsSnapshot) {
			current = next;
		},
	};
}
