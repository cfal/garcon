import presets from './script-presets.json';
import { expect, test } from 'bun:test';
import {
	parseChatScriptPolicySnapshot,
	parseExecutorScriptPolicySnapshot,
	parseWorkspaceScriptPolicySnapshot,
	parseScriptDefaults,
	parseScriptPermissions,
	parseScriptRules,
	SCRIPT_PERMISSION_BUILT_INS,
} from '../script-permission-parsing.ts';
import {
	CLI_PRESETS, SCRIPT_PRESETS,
	scriptPreset, cliPreset,
	SCRIPT_PERMISSION_KEYS,
} from '../script-permissions.ts';

test('presets are complete, Privileged allows every rule and Standard keeps all read grants', () => {
	expect(scriptPreset('read-only')).toEqual(presets.readOnly);
	expect(scriptPreset('standard')).toEqual(presets.standard);
	expect(scriptPreset('privileged')).toEqual(presets.privileged);
	expect(Object.keys(scriptPreset('privileged'))).toHaveLength(28);
	expect(Object.values(scriptPreset('privileged')).every((choice) => choice === 'allow')).toBe(true);
	for (const preset of SCRIPT_PRESETS) {
		expect(parseScriptRules(scriptPreset(preset))).toEqual(scriptPreset(preset));
	}
	for (const [key, choice] of Object.entries(scriptPreset('read-only'))) {
		if (choice === 'allow') expect(scriptPreset('standard')[key]).toBe('allow');
	}
});

test('CLI presets are distinct and Privileged withholds only workspace maintenance', () => {
	expect(SCRIPT_PRESETS).toEqual(['off', 'read-only', 'standard', 'privileged']);
	expect(CLI_PRESETS).toEqual(['off', 'read-only', 'privileged', 'admin']);
	expect(cliPreset('privileged')).toEqual({ ...cliPreset('admin'), maintenance: 'deny' });
	expect(cliPreset('read-only')).toEqual({
		...cliPreset('privileged'),
		execution: 'deny', control: 'deny', provider_permissions: 'deny', write_schedules: 'deny',
		write_tickets: 'deny', maintenance: 'deny',
	});
	expect(new Set(CLI_PRESETS.map((preset) => JSON.stringify(cliPreset(preset)))).size).toBe(CLI_PRESETS.length);
	for (const preset of CLI_PRESETS) expect(cliPreset(preset).workspace_read).toBe('deny');
});

test('interactive script rules accept explicit approval', () => {
	const keys = [
		'add_row', 'add_row_other', 'chat_status', 'discover_agents', 'manage_chats',
		'read_schedules', 'manage_schedules', 'export_chat', 'fork_chat', 'read_chat_details',
	];
	for (const key of keys) {
		const policy = { mode: 'custom', rules: { [key]: 'ask' } };
		expect(parseScriptPermissions(policy)).toEqual(policy);
		expect(parseScriptPermissions({ mode: 'custom', rules: { [key]: 'bypass' } })).toBeNull();
	}
});

test('launch restrictions reject retired modes and aliases', () => {
	for (const mode of ['global', 'bypass']) expect(parseScriptPermissions({ mode })).toBeNull();
	expect(parseScriptPermissions({ mode: 'executor' })).toEqual({ mode: 'executor' });
	expect(parseScriptPermissions({ mode: 'custom', rules: { read_chat: 'global' } })).toBeNull();
	expect([parseScriptPermissions({ mode: 'custom', rules: { read_chat: 'deny', change_target: 'allow' } }), parseScriptPermissions({ mode: 'custom', rules: { change_target: null } })]).toEqual([{ mode: 'custom', rules: { read_chat: 'deny' } }, null]);
});

test('child chat rules separate stopping from deletion and reject retired keys', () => {
	expect(SCRIPT_PERMISSION_BUILT_INS).toMatchObject({
		list_children: 'allow', start_chat: 'ask', resume_chat: 'ask', stop_chat: 'ask', delete_chat: 'deny',
	});
	expect(SCRIPT_PERMISSION_BUILT_INS).toMatchObject({
		reply_parent: 'allow', watch_turns: 'ask', retire_child: 'deny',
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
	chatScriptPermissions: { mode: 'executor' },
	ceiling: Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, { value: 'allow' }])),
	effective: Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [
		key,
		{
			value: SCRIPT_PERMISSION_BUILT_INS[key],
			...(key === 'delete_chat' ? { constraint: 'turn-profile' } : {}),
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

test('decodes independent scopes and rejects incomplete Script policies', () => {
	const policyRevision = '1';
	const localScript = { scope: 'direct', rules: scriptPreset('standard') };
	const initialScript = { scope: 'this-executor', rules: scriptPreset('read-only') };
	const initialCli = { scope: 'all-executors', rules: cliPreset('read-only') };
	const defaults = { policyRevision, localScript, initialScript, initialCli };
	expect(parseWorkspaceScriptPolicySnapshot(defaults)).toEqual(defaults);
	expect(parseWorkspaceScriptPolicySnapshot({ ...defaults, profiles: [] })).toBeNull();
	const remote = {
		policyRevision, executorId: '22222222-2222-4222-8222-222222222222', script: initialScript, allowExecutorManagement: false,
		cliPermissions: { mode: 'custom', ...initialCli },
		effectiveCliPermissions: { ...initialCli, allowsManagement: false },
	};
	expect(parseExecutorScriptPolicySnapshot(remote)).toEqual(remote);
	expect(parseExecutorScriptPolicySnapshot({ ...remote, executorId: 'local' })).toBeNull();
	expect(parseExecutorScriptPolicySnapshot({ ...remote, cliPermissions: { mode: 'custom', rules: {} } })).toBeNull();
	for (const script of [{ ...initialScript, rules: {} }, { ...initialScript, scope: 'unknown' }]) {
		expect(parseExecutorScriptPolicySnapshot({ ...remote, script })).toBeNull();
	}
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
		{ ...snapshot, chatScriptPermissions: undefined },
		{ ...snapshot, chatScriptPermissions: { mode: 'global' } },
		{ ...snapshot, ceiling: {} },
		{ ...snapshot, ceiling: { ...snapshot.ceiling, read_chat: { value: 'allow', constraint: 'turn-profile' } } },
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
