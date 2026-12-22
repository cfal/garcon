import { describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import {
	WorkflowIntentReceipt,
	isDefiniteWorkflowRejection,
} from '../launch/workflow-intent-receipt.svelte.js';
import { MemoryIntentReceiptStorage } from './workflow-receipt-storage.js';

const SCOPE = '["owner-a","draft","draft-synthetic","start"]';

function parseLabel(value: unknown): string | null {
	return typeof value === 'string' ? value : null;
}

function view(storage: MemoryIntentReceiptStorage) {
	return new WorkflowIntentReceipt(storage, SCOPE, parseLabel);
}

function claimed(receipt: WorkflowIntentReceipt<string>, key: string) {
	const claim = receipt.claim(key, receipt.pending?.requestId ?? null, () => key);
	if (!claim.ok) throw new Error(`unexpected refusal ${claim.refusal}`);
	return claim.receipt;
}

function storedRequestId(storage: MemoryIntentReceiptStorage): string | null {
	const raw = storage.read(SCOPE);
	return raw ? (JSON.parse(raw) as { requestId: string }).requestId : null;
}

function previewChanged() {
	return new ApiError(409, 'The launch settings changed since they were previewed. Review the new preview.', 'WORKFLOW_PREVIEW_CHANGED');
}

describe('workflow intent receipts', () => {
	it('classifies an idempotency conflict as an unknown outcome', () => {
		expect(isDefiniteWorkflowRejection(new ApiError(409, 'Conflict', 'IDEMPOTENCY_CONFLICT'))).toBe(false);
		expect(isDefiniteWorkflowRejection(previewChanged())).toBe(true);
		expect(isDefiniteWorkflowRejection(new ApiError(503, 'Unavailable', 'WORKFLOW_STORE_UNAVAILABLE'))).toBe(false);
	});

	it('refuses to claim when the record cannot be read back, without deleting what storage holds', () => {
		const storage = new MemoryIntentReceiptStorage();
		const replacement = { key: 'intent-other', requestId: 'request-other', intent: 'intent-other' };
		const receipt = view(storage);
		storage.write = (scope) => void storage.entries.set(scope, JSON.stringify(replacement));
		expect(receipt.claim('intent-a', null, () => 'intent-a')).toEqual({ ok: false, refusal: 'unrecorded' });
		expect(storedRequestId(storage)).toBe('request-other');
		expect(receipt.pending?.requestId).toBe('request-other');
	});

	it('refuses to claim when browser storage rejects the write', () => {
		const storage = new MemoryIntentReceiptStorage();
		storage.refuseWrites = true;
		const receipt = view(storage);
		expect(receipt.claim('intent-a', null, () => 'intent-a')).toEqual({ ok: false, refusal: 'unrecorded' });
		expect(receipt.pending).toBeNull();
	});

	it('treats a record claimed before a reload as unresolved and refuses a different intent', () => {
		const storage = new MemoryIntentReceiptStorage();
		const original = claimed(view(storage), 'intent-a');
		const reloaded = view(storage);
		expect(reloaded.pending).toEqual(original);
		expect(reloaded.claim('intent-b', original.requestId, () => 'intent-b')).toEqual({
			ok: false,
			refusal: 'unresolved',
		});
		expect(claimed(reloaded, 'intent-a').requestId).toBe(original.requestId);
	});

	it('keeps the record after an idempotency conflict', () => {
		const storage = new MemoryIntentReceiptStorage();
		const receipt = view(storage);
		const original = claimed(receipt, 'intent-a');
		receipt.settle(original, new ApiError(409, 'Conflict', 'IDEMPOTENCY_CONFLICT'));
		expect(receipt.pending?.requestId).toBe(original.requestId);
		expect(storedRequestId(storage)).toBe(original.requestId);
	});

	it('does not let a late settle from an older view erase a newer record', () => {
		const storage = new MemoryIntentReceiptStorage();
		const first = view(storage);
		const older = claimed(first, 'intent-a');
		const second = view(storage);
		second.discard();
		const newer = claimed(second, 'intent-b');
		first.settle(older);
		expect(storedRequestId(storage)).toBe(newer.requestId);
		expect(first.pending?.requestId).toBe(newer.requestId);
		first.settle(older, previewChanged());
		expect(storedRequestId(storage)).toBe(newer.requestId);
	});

	it('does not let a stale view discard a replacement it never showed', () => {
		const storage = new MemoryIntentReceiptStorage();
		const first = view(storage);
		const shown = claimed(first, 'intent-a');
		first.settle(shown, new TypeError('Failed to fetch'));
		const second = view(storage);
		second.discard();
		const replacement = claimed(second, 'intent-b');
		expect(first.pending?.requestId).toBe(shown.requestId);
		first.discard();
		expect(storedRequestId(storage)).toBe(replacement.requestId);
		expect(first.pending?.requestId).toBe(replacement.requestId);
	});

	it('reuses the stored request when another view recorded the same intent', () => {
		const storage = new MemoryIntentReceiptStorage();
		const first = view(storage);
		const original = claimed(first, 'intent-a');
		first.settle(original, new TypeError('Failed to fetch'));
		const second = view(storage);
		expect(claimed(second, 'intent-a').requestId).toBe(original.requestId);
	});

	it('refuses a stale retry after another view resolved the original, then allows an explicit fresh claim', () => {
		const storage = new MemoryIntentReceiptStorage();
		const first = view(storage);
		const original = claimed(first, 'intent-a');
		first.settle(original, new TypeError('Failed to fetch'));
		const second = view(storage);
		expect(second.pending?.requestId).toBe(original.requestId);
		first.settle(claimed(first, 'intent-a'));
		expect(storage.entries.size).toBe(0);
		expect(second.claim('intent-a', original.requestId, () => 'intent-a')).toEqual({ ok: false, refusal: 'stale' });
		expect(second.pending).toBeNull();
		expect(storage.entries.size).toBe(0);
		expect(claimed(second, 'intent-a').requestId).not.toBe(original.requestId);
	});

	it('refuses a stale retry when a replacement with the same intent was recorded elsewhere', () => {
		const storage = new MemoryIntentReceiptStorage();
		const first = view(storage);
		const original = claimed(first, 'intent-a');
		first.settle(original, new TypeError('Failed to fetch'));
		const second = view(storage);
		first.discard();
		const replacement = claimed(first, 'intent-a');
		first.settle(replacement, new TypeError('Failed to fetch'));
		expect(second.claim('intent-a', original.requestId, () => 'intent-a')).toEqual({ ok: false, refusal: 'stale' });
		expect(second.pending?.requestId).toBe(replacement.requestId);
		expect(claimed(second, 'intent-a').requestId).toBe(replacement.requestId);
	});

	it('refuses a fresh claim when another view recorded an unresolved intent meanwhile', () => {
		const storage = new MemoryIntentReceiptStorage();
		const first = view(storage);
		const second = view(storage);
		const recorded = claimed(first, 'intent-a');
		first.settle(recorded, new TypeError('Failed to fetch'));
		expect(second.claim('intent-a', null, () => 'intent-a')).toEqual({ ok: false, refusal: 'stale' });
		expect(second.pending?.requestId).toBe(recorded.requestId);
	});
});
