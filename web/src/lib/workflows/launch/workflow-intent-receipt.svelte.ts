import { ApiError } from '$lib/api/client.js';
import { createRandomId } from '$lib/utils/random-id.js';

export function isDefiniteWorkflowRejection(error: unknown): error is ApiError {
	return (
		error instanceof ApiError &&
		error.status >= 400 &&
		error.status < 500 &&
		error.status !== 408 &&
		error.status !== 425 &&
		Boolean(error.errorCode) &&
		error.errorCode !== 'IDEMPOTENCY_CONFLICT'
	);
}

export interface WorkflowIntentReceiptStorage {
	read(scope: string): string | null;
	write(scope: string, value: string): void;
	remove(scope: string): void;
	removeAll(): void;
}

export interface WorkflowIntentReceiptSnapshot<Intent> {
	readonly key: string;
	readonly requestId: string;
	readonly intent: Intent;
}

export type WorkflowIntentRefusal = 'unresolved' | 'unrecorded' | 'stale';

export type WorkflowIntentClaim<Intent> =
	| { readonly ok: true; readonly receipt: WorkflowIntentReceiptSnapshot<Intent> }
	| { readonly ok: false; readonly refusal: WorkflowIntentRefusal };

function parseSnapshot<Intent>(
	raw: string | null,
	parseIntent: (value: unknown) => Intent | null,
): WorkflowIntentReceiptSnapshot<Intent> | null {
	if (!raw) return null;
	try {
		const value = JSON.parse(raw) as Record<string, unknown>;
		if (typeof value?.key !== 'string' || typeof value.requestId !== 'string' || !value.requestId) {
			return null;
		}
		const intent = parseIntent(value.intent);
		return intent === null ? null : { key: value.key, requestId: value.requestId, intent };
	} catch {
		return null;
	}
}

export class WorkflowIntentReceipt<Intent> {
	#current = $state.raw<WorkflowIntentReceiptSnapshot<Intent> | null>(null);
	#inFlight = $state<string | null>(null);

	constructor(
		private readonly storage: WorkflowIntentReceiptStorage,
		private readonly scope: string,
		private readonly parseIntent: (value: unknown) => Intent | null,
	) {
		this.refresh();
	}

	get pending(): WorkflowIntentReceiptSnapshot<Intent> | null {
		const current = this.#current;
		return current && this.#inFlight !== current.requestId ? current : null;
	}

	isRecorded(requestId: string): boolean {
		return this.#current?.requestId === requestId;
	}

	matches(key: string | null): boolean {
		return key !== null && this.pending?.key === key;
	}

	refresh(): WorkflowIntentReceiptSnapshot<Intent> | null {
		const stored = parseSnapshot(this.storage.read(this.scope), this.parseIntent);
		if (stored?.requestId !== this.#current?.requestId || stored?.key !== this.#current?.key) {
			this.#current = stored;
		}
		return stored;
	}

	claim(key: string, shown: string | null, intent: () => Intent): WorkflowIntentClaim<Intent> {
		const stored = this.refresh();
		if ((stored?.requestId ?? null) !== shown) return { ok: false, refusal: 'stale' };
		if (stored) {
			if (stored.key !== key || this.#inFlight === stored.requestId) {
				return { ok: false, refusal: 'unresolved' };
			}
			this.#inFlight = stored.requestId;
			return { ok: true, receipt: stored };
		}
		const next = { key, requestId: createRandomId(), intent: intent() };
		const value = JSON.stringify(next);
		this.storage.write(this.scope, value);
		if (this.storage.read(this.scope) !== value) {
			this.refresh();
			return { ok: false, refusal: 'unrecorded' };
		}
		this.#current = next;
		this.#inFlight = next.requestId;
		return { ok: true, receipt: next };
	}

	settle(receipt: WorkflowIntentReceiptSnapshot<Intent>, error?: unknown): void {
		if (error === undefined || isDefiniteWorkflowRejection(error)) this.#forget(receipt.requestId);
		this.retainForRetry(receipt);
	}

	retainForRetry(receipt: WorkflowIntentReceiptSnapshot<Intent>): void {
		if (this.#inFlight === receipt.requestId) this.#inFlight = null;
		this.refresh();
	}

	discard(receipt: WorkflowIntentReceiptSnapshot<Intent> | null = this.pending): void {
		if (receipt && this.#inFlight !== receipt.requestId) this.#forget(receipt.requestId);
		this.refresh();
	}

	#forget(requestId: string): void {
		const stored = parseSnapshot(this.storage.read(this.scope), this.parseIntent);
		if (stored?.requestId === requestId) this.storage.remove(this.scope);
	}
}
