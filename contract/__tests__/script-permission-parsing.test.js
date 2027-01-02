import presets from './script-presets.json';
import { expect, test } from 'bun:test';
import {
	parseChatScriptPolicySnapshot,
	parseExecutorScriptPolicySnapshot,
	parseScriptLimit,
	parseWorkspaceScriptPolicySnapshot,
} from '../script-permission-parsing.ts';
import {
	CLI_PRESETS, SCRIPT_PERMISSION_KEYS, SCRIPT_PRESETS,
	scriptPreset, cliPreset,
} from '../script-permissions.ts';

const policy = (enabled, value) => ({
	enabled,
	rules: Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, value(key)])),
});
const denied = { value: 'deny' };

test('presets are complete, Privileged asks before answering requests and Standard keeps all Read-only grants', () => {
	expect(scriptPreset('read-only')).toEqual(presets.readOnly);
	expect(scriptPreset('standard')).toEqual(presets.standard);
	expect(scriptPreset('privileged')).toEqual(presets.privileged);
	expect(SCRIPT_PERMISSION_KEYS).toHaveLength(17);
	expect(Object.keys(scriptPreset('privileged'))).toEqual([...SCRIPT_PERMISSION_KEYS]);
	expect(Object.values(scriptPreset('off')).every((choice) => choice === 'deny')).toBe(true);
	expect(scriptPreset('privileged').answer_requests).toBe('ask');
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

const parseScriptPermissions = chatScriptPermissions =>
	parseChatScriptPolicySnapshot({ ...snapshot, chatScriptPermissions })?.chatScriptPermissions ?? null;
const parseScriptRules = rules => parseScriptLimit({ rules })?.rules ?? null;

test('a limit is a preset name or rules where a missing rule is denied', () => {
	for (const preset of SCRIPT_PRESETS) {
		expect(parseScriptLimit(preset)).toBe(preset);
		expect(parseScriptPermissions(preset)).toBe(preset);
	}
	expect(parseScriptPermissions('executor')).toBe('executor');
	const rules = { run_child_chats: 'allow', send_message: 'ask' };
	expect(parseScriptLimit({ rules })).toEqual({ rules });
	expect(parseScriptLimit({ rules: {} })).toEqual({ rules: {} });
	expect(parseScriptRules({})).toEqual({});
	for (const invalid of [
		'admin', 'global', 'executor', '', null, 1, [], {},
		{ mode: 'custom', rules }, { mode: 'executor' }, { mode: 'off' },
		{ rules, scope: 'direct' }, { rules: null },
		{ rules: { read_chat: 'allow' } }, { rules: { run_child_chats: 'bypass' } },
		{ rules: { run_child_chats: null } }, { rules: { run_child_chats: 'allow', retired: 'deny' } },
	]) {
		expect(parseScriptLimit(invalid)).toBeNull();
	}
	expect(parseScriptPermissions('global')).toBeNull();
	expect(parseScriptPermissions({ mode: 'executor' })).toBeNull();
});

test('every rule takes Allow, Ask and Deny', () => {
	for (const choice of ['allow', 'ask', 'deny']) {
		expect(parseScriptRules(Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, choice]))))
			.toEqual(Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, choice])));
	}
});

const operation = { summary: 'Start a child', details: ['Executor: Synthetic host', 'Project: /fixture'] };
const snapshot = {
	chatId: '1700000000000001',
	transcriptViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174',
	agentOwnershipEpoch: 'epoch-1',
	policyRevision: 'revision-1',
	chatScriptPermissions: 'executor',
	ceiling: policy(true, () => ({ value: 'allow' })),
	effective: policy(true, (key) => ({ value: presets.standard[key] })),
	approval: {
		approvalId: 'approval-one',
		allowsSession: false,
		automaticTurn: false,
		requestedAt: '2026-12-12T17:00:00.000Z',
		operation,
	},
	sessionGrants: [{ grantId: 'grant-one', operation }],
	activities: [],
};

test('preserves exact controller identity, rule constraints, and resolved operation presentation', () => {
	expect(parseChatScriptPolicySnapshot(snapshot)).toEqual(snapshot);
	expect(parseChatScriptPolicySnapshot({ ...snapshot, approval: null, sessionGrants: [] }))
		.toMatchObject({ approval: null, sessionGrants: [] });
	const custom = { rules: { run_child_chats: 'ask' } };
	expect(parseChatScriptPolicySnapshot({ ...snapshot, chatScriptPermissions: custom }))
		.toMatchObject({ chatScriptPermissions: custom });
	const off = {
		...snapshot,
		chatScriptPermissions: 'off',
		ceiling: policy(false, () => denied),
		effective: policy(false, () => denied),
	};
	expect(parseChatScriptPolicySnapshot(off)).toEqual(off);
});

test('snippet changes require a complete single-use approval', () => {
	const snippet = {
		kind: 'script', title: 'Review', alias: null, source: 'after', previousSource: 'before',
		automatic: 'all-projects', filtered: false, chats: 2, schedules: 1, removedGroups: ['member'],
	};
	const approval = { ...snapshot.approval, operation: { ...operation, snippet } };
	const read = (change) => parseChatScriptPolicySnapshot({ ...snapshot, approval: { ...approval, ...change } });
	expect(read({})?.approval).toEqual(approval);
	expect(read({ allowsSession: true })).toBeNull();
	const create = { ...snippet, kind: 'text', previousSource: null, defaultArguments: 'é'.repeat(32768) };
	expect(read({ operation: { ...operation, snippet: create } })).not.toBeNull();
	expect(read({ operation: { ...operation, snippet: { ...create, defaultArguments: '界'.repeat(32000) } } })).toBeNull();
	for (const invalid of [{ defaultArguments: 'unchanged' }, { chats: -1 }, { previousSource: 1 }, { source: 'é'.repeat(32769) }, { removedGroups: [1] }]) {
		expect(read({ operation: { ...operation, snippet: { ...snippet, ...invalid } } })).toBeNull();
	}
});

test('workflow plans survive a policy snapshot only as complete single-use approvals', () => {
	const step = {
		location: 'source:2', text: 'pwd', command: true, addsData: true, resume: false, outside: false,
		alternatives: [], executor: 'local', folder: '/project', mode: null, agent: null, model: null,
		scripts: null, route: null,
	};
	const workflow = { inputs: '{}', source: 'source', steps: [step] };
	const approval = { ...snapshot.approval, operation: { ...operation, workflow } };
	const read = (change) => parseChatScriptPolicySnapshot({ ...snapshot, approval: { ...approval, ...change } });
	expect(read({})?.approval).toEqual(approval);
	const version = { revision: 2, savedAt: '2026-12-01T00:00:00Z', savedByChatId: '1000000000000001' };
	const update = { ...operation, workflow: { ...workflow, steps: [], previousSource: 'before', version } };
	expect(read({ operation: { ...operation, workflow: { ...workflow, version: { ...version, savedByChatId: 'bad' } } } })).toBeNull();
	expect(read({ operation: update })?.approval.operation).toEqual(update);
	expect(read({ operation: { ...operation, workflow: { ...workflow, previousSource: 1 } } })).toBeNull();
	expect(read({ allowsSession: true })).toBeNull();
	const full = 'é'.repeat(32 * 1024);
	expect(read({ operation: { ...operation, workflow: { ...workflow, source: full } } })).not.toBeNull();
	for (const invalid of [null, { ...workflow, source: 1 }, { ...workflow, source: full + 'x' }, { ...workflow, steps: [{ ...step, mode: 'other' }] },
		{ ...workflow, steps: [{ ...step, alternatives: [2] }] }]) {
		expect(read({ operation: { ...operation, workflow: invalid } })).toBeNull();
	}
	expect(parseChatScriptPolicySnapshot({ ...snapshot, sessionGrants: [{ grantId: 'grant', operation: approval.operation }] })).toBeNull();
});

test('decodes independent scopes and rejects unreadable Script policies', () => {
	const policyRevision = '1';
	const localScript = { scope: 'direct', limit: 'standard' };
	const initialScript = { scope: 'this-executor', limit: 'read-only' };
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
	for (const script of [
		{ scope: 'direct', limit: { rules: { read_chats: 'allow' } } },
		{ scope: 'direct', limit: 'off' },
	]) {
		expect(parseExecutorScriptPolicySnapshot({ ...remote, script })?.script).toEqual(script);
	}
	for (const script of [
		{ ...initialScript, limit: 'admin' },
		{ ...initialScript, limit: { mode: 'custom', rules: { read_chats: 'allow' } } },
		{ ...initialScript, limit: { rules: { read_chats: 'allow', change_target: 'deny' } } },
		{ ...initialScript, limit: { rules: { read_chats: 'bypass' } } },
		{ ...initialScript, limit: null },
		{ ...initialScript, scope: 'unknown' },
		{ scope: 'this-executor', rules: { read_chats: 'allow' } },
		{ scope: 'this-executor', limit: 'off', rules: {} },
	]) {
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
		{ ...snapshot, chatScriptPermissions: 'global' },
		{ ...snapshot, chatScriptPermissions: { mode: 'executor' } },
		{ ...snapshot, ceiling: {} },
		{ ...snapshot, ceiling: { rules: snapshot.ceiling.rules } },
		{ ...snapshot, ceiling: { enabled: 'yes', rules: snapshot.ceiling.rules } },
		{ ...snapshot, ceiling: { enabled: false, rules: snapshot.ceiling.rules } },
		{ ...snapshot, ceiling: { enabled: true, rules: { ...snapshot.ceiling.rules, read_chat: denied } } },
		{ ...snapshot, scriptPermissions: { mode: 'bypass', rules: {} } },
		{ ...snapshot, effective: {} },
		{ ...snapshot, effective: { enabled: true } },
		{ ...snapshot, effective: { enabled: true, rules: { ...snapshot.effective.rules, read_chats: { value: 'allow', constraint: 'executor-limit' } } } },
		{ ...snapshot, approval: undefined },
		{ ...snapshot, approval: { ...snapshot.approval, allowsSession: 'yes' } },
		{ ...snapshot, approval: { ...snapshot.approval, requestedAt: 'later' } },
		{ ...snapshot, approval: { ...snapshot.approval, requestedAt: '1' } },
		{ ...snapshot, approval: { ...snapshot.approval, operation: { ...operation, privateSource: 'synthetic' } } },
		{ ...snapshot, approval: { ...snapshot.approval, operation: { ...operation, details: ['x'.repeat(6 * 72 * 1024)] } } },
		{ ...snapshot, approval: { ...snapshot.approval, operation: { ...operation, details: Array(33).fill('fixture') } } },
		{ ...snapshot, sessionGrants: [...snapshot.sessionGrants, ...snapshot.sessionGrants] },
		{ ...snapshot, sessionGrants: Array.from({ length: 17 }, (_, index) => ({ grantId: `grant-${index}`, operation })) },
	]) {
		expect(parseChatScriptPolicySnapshot(invalid), JSON.stringify(invalid)).toBeNull();
	}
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

test('approval cards accept the full message and recipient budget', () => {
	const details = ['x'.repeat(60 * 1024), 'y'.repeat(12 * 1024 - operation.summary.length)];
	const approval = { ...snapshot.approval, operation: { ...operation, details } };
	expect(parseChatScriptPolicySnapshot({ ...snapshot, approval })?.approval).toEqual(approval);
});

test('one-shot approval cards fit two fully escaped preamble values', () => {
	const escaped = '\\u007F'.repeat(32766);
	const details = ['Key: "field"', 'Old value: "' + escaped + '"', 'New value: "' + escaped + '"'];
	const approval = { ...snapshot.approval, operation: { summary: 'Change data', details } };
	expect(parseChatScriptPolicySnapshot({ ...snapshot, approval })?.approval).toEqual(approval);
	expect(parseChatScriptPolicySnapshot({ ...snapshot, approval: { ...approval, allowsSession: true } })).toBeNull();
});
