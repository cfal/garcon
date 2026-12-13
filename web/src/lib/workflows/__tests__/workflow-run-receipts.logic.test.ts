import { describe, expect, it } from 'vitest';
import { stableJsonStringify } from '$shared/json';
import {
	memoryRunReceiptStorage,
	WorkflowRunReceipts,
	workflowIntentDigest,
	workflowStopRequestId,
} from '../runs/workflow-run-receipts.js';

describe('workflow run receipts', () => {
	it('keys each record by its request id so settlement removes only its own record', () => {
		const storage = memoryRunReceiptStorage();
		const receipts = new WorkflowRunReceipts(storage, () => 'owner-a');
		const intentPrefix = `run-1/${workflowIntentDigest('intent')}/`;
		const first = receipts.claim('run-1', 'intent');
		if (first.refusal) throw new Error('claim refused');
		expect(storage.keys()).toEqual([`${intentPrefix}${first.requestId}`]);

		storage.write(`${intentPrefix}request-b`, JSON.stringify({ owner: 'owner-a', requestId: 'request-b' }));
		receipts.release('run-1', 'intent', first);
		expect(storage.keys()).toEqual([`${intentPrefix}request-b`]);
		expect(receipts.claim('run-1', 'intent')).toEqual({ owner: 'owner-a', requestId: 'request-b' });

		receipts.release('run-1', 'intent', first);
		expect(storage.keys()).toEqual([`${intentPrefix}request-b`]);
	});

	it('ignores another owner and mismatched records when reusing a receipt', () => {
		const storage = memoryRunReceiptStorage();
		const receipts = new WorkflowRunReceipts(storage, () => 'owner-b');
		const intentPrefix = `run-1/${workflowIntentDigest('intent')}/`;
		storage.write(`${intentPrefix}request-a`, JSON.stringify({ owner: 'owner-a', requestId: 'request-a' }));
		storage.write(`${intentPrefix}request-x`, JSON.stringify({ owner: 'owner-b', requestId: 'request-y' }));
		const claim = receipts.claim('run-1', 'intent');
		expect(claim.requestId).not.toBe('request-a');
		expect(claim.requestId).not.toBe('request-y');
		expect(storage.keys()).toHaveLength(3);
	});

	it('releases an archived run only for the given owner', () => {
		const storage = memoryRunReceiptStorage();
		storage.write('run-1/a/request-a', JSON.stringify({ owner: 'owner-a', requestId: 'request-a' }));
		storage.write('run-1/b/request-b', JSON.stringify({ owner: 'owner-b', requestId: 'request-b' }));
		storage.write('run-2/a/request-c', JSON.stringify({ owner: 'owner-a', requestId: 'request-c' }));
		new WorkflowRunReceipts(storage, () => 'owner-b').releaseRun('run-1', 'owner-a');
		expect([...storage.keys()].sort()).toEqual(['run-1/b/request-b', 'run-2/a/request-c']);
	});

	it('derives one stable bounded Stop request id per run', () => {
		expect(workflowStopRequestId('run-1')).toBe(workflowStopRequestId('run-1'));
		expect(workflowStopRequestId('run-1')).not.toBe(workflowStopRequestId('run-2'));
		expect(workflowStopRequestId('r'.repeat(10_000))).toHaveLength(workflowStopRequestId('run-1').length);
	});

	it('scopes a bounded single-use identity to the owner, run and complete canonical decision', () => {
		const storage = memoryRunReceiptStorage();
		let owner: string | null = 'owner-a';
		const receipts = new WorkflowRunReceipts(storage, () => owner);
		const intent = stableJsonStringify(['decide', 'op-1', 'yes', { a: 1, b: { reply: 'x'.repeat(10_000) } }]);
		const identity = receipts.singleUseIdentity('run-1', intent);
		expect(identity).toMatchObject({ owner: 'owner-a', requestId: /^run-once-[a-f0-9]{28}$/ });
		const reopened = new WorkflowRunReceipts(storage, () => owner);
		expect(reopened.singleUseIdentity('run-1', stableJsonStringify([
			'decide', 'op-1', 'yes', { b: { reply: 'x'.repeat(10_000) }, a: 1 },
		]))).toEqual(identity);
		expect(receipts.singleUseIdentity('run-2', intent).requestId).not.toBe(identity.requestId);
		for (const other of [
			['decide', 'op-2', 'yes', { a: 1, b: { reply: 'x'.repeat(10_000) } }],
			['decide', 'op-1', 'no', { a: 1, b: { reply: 'x'.repeat(10_000) } }],
			['decide', 'op-1', 'yes', { a: 1, b: { reply: 'x'.repeat(9_999) + 'y' } }],
			['archive'],
		]) {
			expect(receipts.singleUseIdentity('run-1', stableJsonStringify(other)).requestId).not.toBe(identity.requestId);
		}
		owner = 'owner-b';
		expect(reopened.singleUseIdentity('run-1', intent).requestId).not.toBe(identity.requestId);
		owner = null;
		expect(reopened.singleUseIdentity('run-1', intent)).toEqual({ refusal: 'receipt-unrecorded' });
		expect(storage.keys()).toEqual([]);
	});

	it('keeps a persisted archive ID but never reuses or deletes the same key for a different owner', () => {
		const storage = memoryRunReceiptStorage();
		const ownerA = new WorkflowRunReceipts(storage, () => 'owner-a');
		const intent = stableJsonStringify(['archive']);
		const original = ownerA.claim('run-1', intent);
		if (original.refusal) throw new Error('claim refused');
		expect(ownerA.singleUseIdentity('run-1', intent)).toEqual(original);
		const [key] = storage.keys();
		const replacement = JSON.stringify({ owner: 'owner-b', requestId: original.requestId });
		storage.write(key, replacement);
		expect(ownerA.singleUseIdentity('run-1', intent).requestId).not.toBe(original.requestId);
		ownerA.release('run-1', intent, original);
		expect(storage.read(key)).toBe(replacement);
	});
});
