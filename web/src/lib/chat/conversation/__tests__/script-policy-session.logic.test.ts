import { expect, it, vi } from 'vitest';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import { SCRIPT_PERMISSION_KEYS, type ChatScriptPolicySnapshot } from '$shared/script-permissions';
import { ScriptPolicySession } from '../script-policy-session.svelte';

const target = {
	chatId: '1700000000000001',
	transcriptViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174',
	agentOwnershipEpoch: 'epoch-1',
};

function snapshot(policyRevision: string, approvalId?: string): ChatScriptPolicySnapshot {
	return {
		...target,
		policyRevision,
		effective: Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => {
			const value = SCRIPT_PERMISSION_BUILT_INS[key];
			return [key, { value }];
		})) as ChatScriptPolicySnapshot['effective'],
		approval: approvalId ? {
			approvalId,
			allowsSession: false,
			expiresAt: new Date(Date.now() + 60_000).toISOString(),
			operation: { summary: 'Start a child', details: [] },
		} : null,
		sessionGrants: [],
		activities: [],
	};
}

it('coalesces invalidations during a read and skips the obsolete response', async () => {
	const previous = Promise.withResolvers<ChatScriptPolicySnapshot>();
	const current = Promise.withResolvers<ChatScriptPolicySnapshot>();
	const read = vi.fn().mockReturnValueOnce(previous.promise).mockReturnValueOnce(current.promise);
	const session = new ScriptPolicySession(target, read, () => true);
	session.setConnected(true);
	await session.refresh();
	await session.refresh();
	expect(read).toHaveBeenCalledOnce();
	previous.resolve(snapshot('1', 'expired'));
	await previous.promise;
	expect(session.snapshot).toBeNull();
	expect(read).toHaveBeenCalledTimes(2);
	current.resolve(snapshot('2', 'current'));
	await current.promise;
	expect(session.snapshot?.approval?.approvalId).toBe('current');
	expect(session.fresh).toBe(true);
});

it('never publishes or writes after switching view and aborts on dispose', async () => {
	const loaded = Promise.withResolvers<ChatScriptPolicySnapshot>();
	const read = vi.fn((_id: string, _signal: AbortSignal) => loaded.promise);
	let sameTarget = true;
	const session = new ScriptPolicySession(target, read, () => sameTarget);
	session.setConnected(true);
	sameTarget = false;
	const write = vi.fn();
	await expect(session.mutate(write)).rejects.toThrow();
	expect(write).not.toHaveBeenCalled();
	session.dispose();
	expect(read.mock.calls[0][1].aborted).toBe(true);
	loaded.resolve(snapshot('1', 'old'));
	await loaded.promise;
	expect(session.snapshot).toBeNull();
	expect(session.fresh).toBe(false);
});

it('does not accept a changed view in an edit reply while an invalidation is pending', async () => {
	const absent = { ...snapshot('1'), transcriptViewId: null };
	const loaded = Promise.withResolvers<ChatScriptPolicySnapshot>();
	const read = vi.fn().mockResolvedValueOnce(absent).mockReturnValueOnce(loaded.promise);
	const session = new ScriptPolicySession({ ...target, transcriptViewId: null }, read, () => true);
	session.setConnected(true);
	await Promise.resolve();
	expect(session.fresh).toBe(true);
	const reply = Promise.withResolvers<ChatScriptPolicySnapshot>();
	const write = session.mutate(() => reply.promise);
	await session.refresh();
	reply.resolve(snapshot('2', 'live'));
	await expect(write).rejects.toThrow(/The chat changed/);
	expect(session.snapshot).toBeNull();
	expect(session.fresh).toBe(false);
	loaded.resolve(snapshot('2', 'live'));
	await loaded.promise;
	expect(session.snapshot).toBeNull();
	expect(session.canDecide('live')).toBe(false);
});

it('does not reuse an old approval after disconnect, write, and reconnect', async () => {
	const writeResult = Promise.withResolvers<ChatScriptPolicySnapshot>();
	const updated = Promise.withResolvers<ChatScriptPolicySnapshot>();
	const read = vi.fn().mockResolvedValueOnce(snapshot('1', 'old')).mockReturnValueOnce(updated.promise);
	const session = new ScriptPolicySession(target, read, () => true);
	session.setConnected(true);
	await Promise.resolve();
	const accept = vi.fn(() => writeResult.promise);
	const pending = session.mutate(accept);
	session.setConnected(false);
	expect(session.fresh).toBe(false);
	await expect(session.mutate(accept)).rejects.toThrow();
	session.setConnected(true);
	writeResult.resolve(snapshot('1'));
	await pending;
	expect(session.fresh).toBe(false);
	updated.resolve(snapshot('2', 'replacement'));
	await updated.promise;
	expect(session.snapshot?.approval?.approvalId).toBe('replacement');
	expect(accept).toHaveBeenCalledOnce();
});

it('sends the exact current decision once and keeps an uncertain approval blocked after refresh', async () => {
	const session = new ScriptPolicySession(target, async () => snapshot('1', 'old'), () => true);
	session.setConnected(true);
	await Promise.resolve();
	const dispatch = Promise.withResolvers<ChatScriptPolicySnapshot>();
	const send = vi.fn(() => dispatch.promise);
	await session.decide('other', 'allow-once', send);
	await session.decide('old', 'allow-session', send);
	expect(send).not.toHaveBeenCalled();
	const pending = session.decide('old', 'deny', send);
	expect(send).toHaveBeenCalledExactlyOnceWith(
		{ chatId: target.chatId, approvalId: 'old', decision: 'deny' },
		expect.any(AbortSignal),
	);
	await session.decide('old', 'allow-once', send);
	dispatch.reject(new Error('Lost reply'));
	await expect(pending).rejects.toThrow('Lost reply');
	expect(session.snapshot?.approval?.approvalId).toBe('old');
	expect(session.canDecide('old')).toBe(false);
	await session.decide('old', 'allow-once', send);
	expect(send).toHaveBeenCalledOnce();
});

it('only revokes a present grant in a fresh active view and serializes with approval writes', async () => {
	const grant = { grantId: 'synthetic-grant', operation: { summary: 'Send message', details: [] } };
	const loaded = { ...snapshot('1', 'current'), sessionGrants: [grant] };
	let active = true;
	const session = new ScriptPolicySession(
		target,
		async () => loaded,
		() => active,
	);
	const reply = Promise.withResolvers<ChatScriptPolicySnapshot>();
	const send = vi.fn(() => reply.promise);
	session.setConnected(true);
	await Promise.resolve();
	await session.revoke('absent', send);
	active = false;
	await session.revoke(grant.grantId, send);
	active = true;
	session.setConnected(false);
	await session.revoke(grant.grantId, send);
	expect(send).not.toHaveBeenCalled();
	session.setConnected(true);
	await Promise.resolve();
	const pending = session.revoke(grant.grantId, send);
	expect(session.canDecide('current')).toBe(false);
	await session.revoke(grant.grantId, send);
	expect(send).toHaveBeenCalledOnce();
	reply.resolve({ ...loaded, transcriptViewId: 'another-view' });
	await expect(pending).rejects.toThrow(/The chat changed/);
	expect(session.snapshot?.transcriptViewId).not.toBe('another-view');
});
