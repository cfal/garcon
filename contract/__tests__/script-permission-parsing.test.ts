import { expect, test } from 'bun:test';
import {
	parseChatScriptPolicySnapshot,
	parseScriptPermissions,
	SCRIPT_PERMISSION_BUILT_INS,
} from '../script-permission-parsing.js';
import { SCRIPT_PERMISSION_KEYS } from '../script-permissions.js';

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
};

test('preserves exact controller identity, rule constraints, and resolved operation presentation', () => {
	expect(parseChatScriptPolicySnapshot(snapshot)).toEqual(snapshot);
	expect(parseChatScriptPolicySnapshot({ ...snapshot, approval: null, sessionGrants: [] }))
		.toMatchObject({ approval: null, sessionGrants: [] });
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
		{ ...snapshot, approval: { ...snapshot.approval, operation: { ...operation, privateSource: 'synthetic' } } },
		{ ...snapshot, sessionGrants: [...snapshot.sessionGrants, ...snapshot.sessionGrants] },
	]) {
		expect(parseChatScriptPolicySnapshot(invalid)).toBeNull();
	}
	expect(parseScriptPermissions({ mode: 'custom', rules: { imaginary: 'allow' } })).toBeNull();
	expect(parseScriptPermissions({ mode: 'custom', rules: null })).toBeNull();
});
