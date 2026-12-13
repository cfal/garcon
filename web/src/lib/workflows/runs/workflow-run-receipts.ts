import { createRandomId } from '$lib/utils/random-id.js';

export const WORKFLOW_RUN_RECEIPT_LIMIT = 64;

export interface WorkflowRunReceiptStorage {
	read(key: string): string | null;
	write(key: string, value: string): void;
	remove(key: string): void;
	keys(): readonly string[];
	removeAll(): void;
}

export type WorkflowReceiptRefusal = 'receipts-full' | 'receipt-unrecorded' | 'receipt-stale';

export interface WorkflowRunReceipt {
	readonly owner: string;
	readonly requestId: string;
	readonly refusal?: never;
}

export type WorkflowRunReceiptClaim =
	| WorkflowRunReceipt
	| { readonly owner?: never; readonly requestId?: never; readonly refusal: WorkflowReceiptRefusal };

interface StoredReceipt {
	readonly owner: string;
	readonly requestId: string;
}

function seededDigest(text: string, seed: number): string {
	let first = 0xdeadbeef ^ seed;
	let second = 0x41c6ce57 ^ seed;
	for (let index = 0; index < text.length; index += 1) {
		const unit = text.charCodeAt(index);
		first = Math.imul(first ^ unit, 2654435761);
		second = Math.imul(second ^ unit, 1597334677);
	}
	first = Math.imul(first ^ (first >>> 16), 2246822507) ^ Math.imul(second ^ (second >>> 13), 3266489909);
	second = Math.imul(second ^ (second >>> 16), 2246822507) ^ Math.imul(first ^ (first >>> 13), 3266489909);
	return (4294967296 * (2097151 & second) + (first >>> 0)).toString(16).padStart(14, '0');
}

export function workflowIntentDigest(intent: string): string {
	return `${seededDigest(intent, 1)}${seededDigest(intent, 2)}`;
}

export function workflowStopRequestId(runId: string): string {
	return `stop-${workflowIntentDigest(runId)}`;
}

function runPrefix(runId: string): string {
	return `${encodeURIComponent(runId)}/`;
}

function intentKeyPrefix(runId: string, intent: string): string {
	return `${runPrefix(runId)}${workflowIntentDigest(intent)}/`;
}

function parseReceipt(value: string | null): StoredReceipt | null {
	if (!value) return null;
	try {
		const parsed = JSON.parse(value) as Partial<StoredReceipt>;
		return typeof parsed.owner === 'string' && typeof parsed.requestId === 'string' && parsed.requestId
			? { owner: parsed.owner, requestId: parsed.requestId }
			: null;
	} catch {
		return null;
	}
}

export class WorkflowRunReceipts {
	constructor(
		private readonly storage: WorkflowRunReceiptStorage,
		private readonly owner: () => string | null,
	) {}

	get ownerKey(): string | null {
		return this.owner();
	}

	singleUseIdentity(runId: string, intent: string): WorkflowRunReceiptClaim {
		const owner = this.owner();
		if (owner === null) return { refusal: 'receipt-unrecorded' };
		return (
			this.#find(this.storage.keys(), intentKeyPrefix(runId, intent), owner) ?? {
				owner,
				requestId: `run-once-${workflowIntentDigest(JSON.stringify([owner, runId, intent]))}`,
			}
		);
	}

	claim(runId: string, intent: string): WorkflowRunReceiptClaim {
		const owner = this.owner();
		if (owner === null) return { refusal: 'receipt-unrecorded' };
		const intentPrefix = intentKeyPrefix(runId, intent);
		const keys = this.storage.keys();
		const existing = this.#find(keys, intentPrefix, owner);
		if (existing) return existing;
		if (keys.length >= WORKFLOW_RUN_RECEIPT_LIMIT) return { refusal: 'receipts-full' };
		const requestId = createRandomId();
		const key = `${intentPrefix}${requestId}`;
		const value = JSON.stringify({ owner, requestId } satisfies StoredReceipt);
		this.storage.write(key, value);
		return this.storage.read(key) === value ? { owner, requestId } : { refusal: 'receipt-unrecorded' };
	}

	ownedByCurrentOwner(receipt: WorkflowRunReceipt): boolean {
		return this.owner() === receipt.owner;
	}

	release(runId: string, intent: string, receipt: WorkflowRunReceipt): void {
		const key = `${intentKeyPrefix(runId, intent)}${receipt.requestId}`;
		const stored = parseReceipt(this.storage.read(key));
		if (stored?.owner === receipt.owner && stored.requestId === receipt.requestId) this.storage.remove(key);
	}

	releaseRun(runId: string, owner: string | null = this.owner()): void {
		const prefix = runPrefix(runId);
		for (const key of this.storage.keys()) {
			if (key.startsWith(prefix) && parseReceipt(this.storage.read(key))?.owner === owner) {
				this.storage.remove(key);
			}
		}
	}

	removeAll(): void {
		this.storage.removeAll();
	}

	#find(keys: readonly string[], intentPrefix: string, owner: string): WorkflowRunReceipt | null {
		for (const key of keys.filter((key) => key.startsWith(intentPrefix)).sort()) {
			const existing = parseReceipt(this.storage.read(key));
			if (existing?.owner === owner && key === `${intentPrefix}${existing.requestId}`) {
				return { owner, requestId: existing.requestId };
			}
		}
		return null;
	}
}

export function memoryRunReceiptStorage(): WorkflowRunReceiptStorage {
	const entries = new Map<string, string>();
	return {
		read: (key) => entries.get(key) ?? null,
		write: (key, value) => void entries.set(key, value),
		remove: (key) => void entries.delete(key),
		keys: () => [...entries.keys()],
		removeAll: () => entries.clear(),
	};
}
