import { describe, expect, it } from 'vitest';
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
});
