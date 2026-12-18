import { expect, test } from 'bun:test';
import {
	parseChatScriptPolicySnapshot,
	parseExecutorScriptPolicySnapshot,
	parseWorkspaceScriptPolicySnapshot,
	parseScriptDefaults,
	parseScriptPermissionProfile,
	parseScriptPermissions,
	parseScriptProfileRules,
	SCRIPT_PERMISSION_BUILT_INS,
} from '../script-permission-parsing.ts';
import {
	CLI_PERMISSION_KEYS,
	SCRIPT_PERMISSION_KEYS,
} from '../script-permissions.ts';

function completeRules(choice = 'allow') {
	return Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, choice]));
}

const builtInProfiles = [
	{ id: 'read-only', name: 'Read-only', rules: completeRules() },
	{ id: 'user', name: 'User', rules: completeRules() },
	{ id: 'delegator', name: 'Delegator', rules: completeRules() },
	{ id: 'admin', name: 'Admin', rules: completeRules() },
];
const customProfileId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const customProfile = { id: customProfileId, name: 'Support', rules: completeRules() };
const resolvedScriptDefaults = { ...completeRules(), delete_chat: 'ask' };
const workspace = {
	masterEnabled: true,
	scriptPolicyConfigured: true,
	scriptsEnabled: false,
	scriptDefaults: { delete_chat: 'ask' },
	localScriptLimits: { allowWorkspaceReads: false },
	cliDefaults: { rules: { chat_metadata: 'allow' }, scope: 'this-executor' },
	policyRevision: 'revision-2',
	builtInProfiles,
	profiles: [customProfile],
	resolvedScriptDefaults,
};

test('interactive script rules default to deny and accept explicit approval', () => {
	const keys = [
		'add_row', 'add_row_other', 'chat_status', 'discover_agents', 'manage_chats',
		'read_schedules', 'manage_schedules', 'export_chat', 'fork_chat', 'read_chat_details',
	];
	for (const key of keys) {
		expect(SCRIPT_PERMISSION_BUILT_INS[key]).toBe('deny');
		const policy = { mode: 'custom', rules: { [key]: 'ask' } };
		expect(parseScriptPermissions(policy)).toEqual(policy);
		expect(parseScriptPermissions({ mode: 'custom', rules: { [key]: 'bypass' } })).toBeNull();
	}
});

test('child chat rules separate stopping from deletion and reject retired keys', () => {
	expect(SCRIPT_PERMISSION_BUILT_INS).toMatchObject({
		list_children: 'allow', start_chat: 'allow', resume_chat: 'allow', stop_chat: 'allow', delete_chat: 'ask',
	});
	expect(SCRIPT_PERMISSION_BUILT_INS).toMatchObject({
		reply_parent: 'allow', watch_turns: 'allow', retire_child: 'ask',
	});
	const rules = {
		stop_chat: 'deny', delete_chat: 'allow', reply_parent: 'ask', watch_turns: 'deny', retire_child: 'allow',
	};
	expect(parseScriptDefaults(rules)).toEqual(rules);
	expect(parseScriptPermissions({ mode: 'custom', rules })).toEqual({ mode: 'custom', rules });
	for (const key of ['children', 'start_agent', 'resume_agent', 'stop_agent', 'remove_agent']) {
		expect(parseScriptDefaults({ [key]: 'allow' })).toBeNull();
		expect(parseScriptPermissions({ mode: 'custom', rules: { [key]: 'allow' } })).toBeNull();
	}
	expect(parseScriptDefaults({ list_children: 'ask' })).toBeNull();
	expect(parseScriptPermissions({ mode: 'custom', rules: { list_children: 'ask' } })).toBeNull();
});

const operation = { summary: 'Start a child', details: ['Executor: Synthetic host', 'Project: /fixture'] };
const snapshot = {
	chatId: '1700000000000001',
	transcriptViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174',
	agentOwnershipEpoch: 'epoch-1',
	policyRevision: 'revision-1',
	scriptPermissions: { mode: 'custom', rules: { read_chat: 'ask' } },
	effective: Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [
		key,
		{
			value: SCRIPT_PERMISSION_BUILT_INS[key],
			globalValue: SCRIPT_PERMISSION_BUILT_INS[key],
			...(key === 'read_chat' ? { constraint: 'executor-limit' } : {}),
		},
	])),
	approval: {
		approvalId: 'approval-one',
		allowsSession: false,
		expiresAt: '2026-12-12T17:00:00.000Z',
		operation,
	},
	sessionGrants: [{ grantId: 'grant-one', operation }],
	activities: [],
};

test('preserves exact controller identity, rule constraints, and resolved operation presentation', () => {
	expect(parseChatScriptPolicySnapshot(snapshot)).toEqual(snapshot);
	expect(parseChatScriptPolicySnapshot({ ...snapshot, approval: null, sessionGrants: [] }))
		.toMatchObject({ approval: null, sessionGrants: [] });
});

test('decodes CAS settings snapshots without accepting legacy or extra grant fields', () => {
	const executor = {
		executorId: '3502b645-222b-49d2-ac39-1c91f9fb1174',
		scriptLimits: { allowWorkspaceReads: false },
		cliPermissions: { mode: 'off' },
		effectiveCliPermissions: {
			allowsManagement: false,
			scope: 'this-executor',
			rules: Object.fromEntries(CLI_PERMISSION_KEYS.map((key) => [key, 'deny'])),
		},
		allowExecutorManagement: true,
		policyRevision: 'revision-3',
	};
	expect(parseWorkspaceScriptPolicySnapshot(workspace)).toEqual(workspace);
	const { scriptPolicyConfigured: _, ...missingMarker } = workspace;
	expect(parseWorkspaceScriptPolicySnapshot(missingMarker)).toBeNull();
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace, scriptPolicyConfigured: false,
	})).toMatchObject({ scriptsEnabled: false, scriptPolicyConfigured: false });
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace, scriptsEnabled: true, scriptPolicyConfigured: false,
	})).toBeNull();
	expect(parseExecutorScriptPolicySnapshot(executor)).toEqual(executor);
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace, scriptDefaults: { chat_id: 'ask' },
	})).toBeNull();
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace, cliDefaults: { ...workspace.cliDefaults, rules: { control: 'ask' } },
	})).toBeNull();
	expect(parseExecutorScriptPolicySnapshot({
		...executor, allowControllerCli: true,
	})).toBeNull();
	expect(parseExecutorScriptPolicySnapshot({
		...executor, cliPermissions: { mode: 'full', rules: {} },
	})).toBeNull();
	expect(parseExecutorScriptPolicySnapshot({
		...executor, effectiveCliPermissions: { ...executor.effectiveCliPermissions, rules: {} },
	})).toBeNull();
});

test('round-trips complete profile catalogs while preserving sparse installed defaults', () => {
	const parsed = parseWorkspaceScriptPolicySnapshot({
		masterEnabled: true,
		scriptPolicyConfigured: true,
		scriptsEnabled: false,
		scriptDefaults: { delete_chat: 'ask' },
		localScriptLimits: { allowWorkspaceReads: false },
		cliDefaults: { rules: { chat_metadata: 'allow' }, scope: 'this-executor' },
		policyRevision: 'revision-2',
		builtInProfiles,
		profiles: [customProfile],
		resolvedScriptDefaults,
	});
	expect(parsed).toEqual({
		masterEnabled: true,
		scriptPolicyConfigured: true,
		scriptsEnabled: false,
		scriptDefaults: { delete_chat: 'ask' },
		localScriptLimits: { allowWorkspaceReads: false },
		cliDefaults: { rules: { chat_metadata: 'allow' }, scope: 'this-executor' },
		policyRevision: 'revision-2',
		builtInProfiles,
		profiles: [customProfile],
		resolvedScriptDefaults,
	});
	expect(parsed.scriptDefaults).toEqual({ delete_chat: 'ask' });
	expect(parseScriptProfileRules(completeRules())).toEqual(completeRules());
	expect(parseScriptPermissionProfile(customProfile)).toEqual(customProfile);
	expect(parseScriptPermissionProfile(builtInProfiles[0])).toEqual(builtInProfiles[0]);
});

test('requires profile fields on workspace snapshots', () => {
	for (const field of ['builtInProfiles', 'profiles', 'resolvedScriptDefaults']) {
		const missing = { ...workspace, [field]: undefined };
		expect(parseWorkspaceScriptPolicySnapshot(missing)).toBeNull();
	}
	for (const field of ['builtInProfiles', 'profiles', 'resolvedScriptDefaults']) {
		const missing = { ...workspace };
		delete missing[field];
		expect(parseWorkspaceScriptPolicySnapshot(missing)).toBeNull();
	}
	expect(parseWorkspaceScriptPolicySnapshot({ ...workspace, extra: true })).toBeNull();
});

test('requires the four canonical built-in profiles in table order', () => {
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace, builtInProfiles: builtInProfiles.slice(0, 3),
	})).toBeNull();
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace, builtInProfiles: [...builtInProfiles, { ...customProfile, id: 'support' }],
	})).toBeNull();
	const swapped = [...builtInProfiles];
	[swapped[0], swapped[1]] = [swapped[1], swapped[0]];
	expect(parseWorkspaceScriptPolicySnapshot({ ...workspace, builtInProfiles: swapped })).toBeNull();
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace,
		builtInProfiles: builtInProfiles.map((profile, index) => index === 0 ? { ...profile, name: 'Read only' } : profile),
	})).toBeNull();
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace,
		builtInProfiles: builtInProfiles.map((profile, index) => index === 0 ? { ...profile, id: 'reader' } : profile),
	})).toBeNull();
	expect(parseScriptPermissionProfile({ ...builtInProfiles[0], name: 'Read only' })).toBeNull();
});

test('requires complete profile rules and resolved defaults with supported Ask', () => {
	const { chat_id: _chat, ...missingRule } = completeRules();
	const invalidRules = [
		missingRule,
		{ ...completeRules(), imaginary: 'allow' },
		{ ...completeRules(), read_chat: 'global' },
		{ ...completeRules(), chat_id: 'ask' },
		{ ...completeRules(), read_chat: 'bypass' },
	];
	for (const rules of invalidRules) {
		expect(parseScriptProfileRules(rules)).toBeNull();
		expect(parseWorkspaceScriptPolicySnapshot({
			...workspace, profiles: [{ ...customProfile, rules }],
		})).toBeNull();
		expect(parseWorkspaceScriptPolicySnapshot({
			...workspace, resolvedScriptDefaults: rules,
		})).toBeNull();
	}
	expect(parseScriptProfileRules(null)).toBeNull();
	expect(parseScriptProfileRules([])).toBeNull();
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace, profiles: [{ ...customProfile, rules: { ...completeRules(), chat_id: 'ask' } }],
	})).toBeNull();
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace, resolvedScriptDefaults: { ...resolvedScriptDefaults, delete_chat: 'allow' },
	})).toBeNull();
	expect(parseScriptProfileRules({ ...completeRules(), read_chat: 'ask' })).toEqual({
		...completeRules(), read_chat: 'ask',
	});
});

test('rejects invalid profile IDs, names, duplicates, and catalog bounds', () => {
	const invalidProfiles = [
		[{ ...customProfile, id: 'Support' }],
		[{ ...customProfile, id: customProfileId.toUpperCase() }],
		[{ ...customProfile, id: 'read-only' }],
		[{ ...customProfile, name: '' }],
		[{ ...customProfile, name: '   ' }],
		[{ ...customProfile, name: ' Support' }],
		[{ ...customProfile, name: 'Support ' }],
		[{ ...customProfile, name: 'Sup\nport' }],
		[{ ...customProfile, name: 'Sup\u0085port' }],
		[{ ...customProfile, name: 'x'.repeat(65) }],
		[{ ...customProfile, name: 'é'.repeat(33) }],
		[{ ...customProfile, name: 'ADMIN' }],
		[{ ...customProfile, name: 'read-only' }],
		[
			{ ...customProfile, name: 'One' },
			{ ...customProfile, id: '00000000-0000-4000-8000-000000000001', name: 'ONE' },
		],
		[{ ...customProfile, name: 'One' }, { ...customProfile, name: 'Two' }],
		[{ ...customProfile, extra: true }],
		[{ id: customProfileId, name: 'Support' }],
		[{ ...customProfile, name: 'Support', rules: { ...completeRules(), chat_id: 'ask' } }],
	];
	for (const profiles of invalidProfiles) {
		expect(parseWorkspaceScriptPolicySnapshot({ ...workspace, profiles })).toBeNull();
	}
	expect(parseScriptPermissionProfile({ ...customProfile, id: 'read-only' })).toBeNull();
	expect(parseScriptPermissionProfile({ ...customProfile, name: 'Admin' })).toBeNull();
	expect(parseScriptPermissionProfile({ ...customProfile, id: customProfileId.toUpperCase() })).toBeNull();
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace, profiles: [{ ...customProfile, name: 'x'.repeat(64) }],
	})).not.toBeNull();
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace, profiles: [{ ...customProfile, name: 'é'.repeat(32) }],
	})).not.toBeNull();
	const catalog = Array.from({ length: 32 }, (_, index) => ({
		id: `00000000-0000-4000-8000-${index.toString(16).padStart(12, '0')}`,
		name: `Profile ${index}`,
		rules: completeRules(),
	}));
	expect(parseWorkspaceScriptPolicySnapshot({ ...workspace, profiles: catalog })).not.toBeNull();
	expect(parseWorkspaceScriptPolicySnapshot({
		...workspace,
		profiles: [...catalog, {
			id: '00000000-0000-4000-8000-000000000020', name: 'Profile 32', rules: completeRules(),
		}],
	})).toBeNull();
});

test('allows a confirmed absent view for saved policy only', () => {
	const uninitialized = { ...snapshot, transcriptViewId: null, approval: null, sessionGrants: [], activities: [] };
	expect(parseChatScriptPolicySnapshot(uninitialized)).toEqual(uninitialized);
	expect(parseChatScriptPolicySnapshot({ ...uninitialized, transcriptViewId: '' })).toBeNull();
	expect(parseChatScriptPolicySnapshot({ ...snapshot, transcriptViewId: null })).toBeNull();
});

test('refuses malformed policies and approval scopes rather than exposing a partial grant', () => {
	for (const invalid of [
		{ ...snapshot, chatId: 'synthetic' },
		{ ...snapshot, policyRevision: '' },
		{ ...snapshot, scriptPermissions: { mode: 'bypass', rules: {} } },
		{ ...snapshot, scriptPermissions: { mode: 'custom', rules: { chat_id: 'ask' } } },
		{ ...snapshot, effective: {} },
		{ ...snapshot, effective: { ...snapshot.effective, read_chat: { value: 'allow', constraint: 'executor-limit' } } },
		{ ...snapshot, approval: undefined },
		{ ...snapshot, approval: { ...snapshot.approval, allowsSession: 'yes' } },
		{ ...snapshot, approval: { ...snapshot.approval, expiresAt: 'later' } },
		{ ...snapshot, approval: { ...snapshot.approval, expiresAt: '1' } },
		{ ...snapshot, approval: { ...snapshot.approval, operation: { ...operation, privateSource: 'synthetic' } } },
		{ ...snapshot, approval: { ...snapshot.approval, operation: { ...operation, details: ['x'.repeat(12 * 1024)] } } },
		{ ...snapshot, approval: { ...snapshot.approval, operation: { ...operation, details: Array(33).fill('fixture') } } },
		{ ...snapshot, sessionGrants: [...snapshot.sessionGrants, ...snapshot.sessionGrants] },
		{ ...snapshot, sessionGrants: Array.from({ length: 17 }, (_, index) => ({ grantId: `grant-${index}`, operation })) },
	]) {
		expect(parseChatScriptPolicySnapshot(invalid)).toBeNull();
	}
	expect(parseScriptPermissions({ mode: 'custom', rules: { imaginary: 'allow' } })).toBeNull();
	expect(parseScriptPermissions({ mode: 'custom', rules: null })).toBeNull();
});

test('requires waiting script activities to correlate with a presented script approval', () => {
	const toolId = 'garcon-script:3502b645-222b-49d2-ac39-1c91f9fb1174';
	const waiting = {
		requestViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174',
		requestOrdinal: 4,
		toolId,
		phase: 'waiting',
	};
	const approval = { ...snapshot.approval, toolId };
	const snapshotWithWaiting = { ...snapshot, approval, activities: [waiting] };
	expect(parseChatScriptPolicySnapshot(snapshotWithWaiting)).toEqual(snapshotWithWaiting);
	expect(parseChatScriptPolicySnapshot({ ...snapshotWithWaiting, approval: null })).toBeNull();
	expect(parseChatScriptPolicySnapshot({
		...snapshotWithWaiting,
		approval: { ...approval, toolId: 'garcon-script:3502b645-222b-49d2-ac39-1c91f9fb1175' },
	})).toBeNull();
	expect(parseChatScriptPolicySnapshot({ ...snapshotWithWaiting, activities: [waiting, waiting] })).toBeNull();
	expect(parseChatScriptPolicySnapshot({
		...snapshotWithWaiting,
		activities: [{ ...waiting, phase: 'running' }],
	})).toBeNull();
	expect(parseChatScriptPolicySnapshot({
		...snapshotWithWaiting,
		activities: [{ ...waiting, phase: 'done' }],
	})).toBeNull();
	expect(parseChatScriptPolicySnapshot({
		...snapshotWithWaiting,
		activities: [{ ...waiting, requestOrdinal: 0 }],
	})).toBeNull();
	expect(parseChatScriptPolicySnapshot({
		...snapshotWithWaiting,
		activities: [{ ...waiting, toolId: 'other' }],
	})).toBeNull();
	expect(parseChatScriptPolicySnapshot({
		...snapshotWithWaiting,
		transcriptViewId: null,
		approval: null,
		sessionGrants: [],
	})).toBeNull();
	for (const extra of [{ secret: 'x' }, { toolId: null }]) {
		expect(parseChatScriptPolicySnapshot({
			...snapshotWithWaiting,
			approval: { ...approval, ...extra },
		})).toBeNull();
	}
});
