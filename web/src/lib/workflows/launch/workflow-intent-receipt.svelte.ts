import { ApiError } from '$lib/api/client.js';
import { createRandomId } from '$lib/utils/random-id.js';

export interface WorkflowIntentReceiptSnapshot {
	readonly key: string;
	readonly requestId: string;
	readonly definitionId: string | null;
	readonly uncertain: boolean;
}

export function isDefiniteWorkflowRejection(error: unknown): error is ApiError {
	return (
		error instanceof ApiError &&
		error.status >= 400 &&
		error.status < 500 &&
		error.status !== 408 &&
		error.status !== 425 &&
		Boolean(error.errorCode)
	);
}

export function parseIntentReceipt(value: unknown): WorkflowIntentReceiptSnapshot | null {
	if (typeof value !== 'object' || value === null) return null;
	const source = value as Record<string, unknown>;
	if (typeof source.key !== 'string' || typeof source.requestId !== 'string' || !source.requestId) {
		return null;
	}
	return {
		key: source.key,
		requestId: source.requestId,
		definitionId: typeof source.definitionId === 'string' ? source.definitionId : null,
		uncertain: source.uncertain === true,
	};
}

export class WorkflowIntentReceipt {
	#current = $state.raw<WorkflowIntentReceiptSnapshot | null>(null);

	constructor(
		snapshot: WorkflowIntentReceiptSnapshot | null,
		private readonly onChange: () => void = () => {},
	) {
		this.#current = snapshot;
	}

	get current(): WorkflowIntentReceiptSnapshot | null {
		return this.#current;
	}

	get uncertain(): boolean {
		return this.#current?.uncertain ?? false;
	}

	uncertainFor(key: string): boolean {
		const current = this.#current;
		return current !== null && current.key === key && current.uncertain;
	}

	claim(key: string, definitionId: () => string | null = () => null): WorkflowIntentReceiptSnapshot {
		const current = this.#current;
		if (current?.key === key) return current;
		const next = { key, requestId: createRandomId(), definitionId: definitionId(), uncertain: false };
		this.#current = next;
		this.onChange();
		return next;
	}

	settle(receipt: WorkflowIntentReceiptSnapshot, error?: unknown): void {
		if (this.#current?.requestId !== receipt.requestId) return;
		this.#current =
			error === undefined || isDefiniteWorkflowRejection(error)
				? null
				: { ...this.#current, uncertain: true };
		this.onChange();
	}
}

export interface WorkflowIntentReceiptStorage {
	read(scope: string): WorkflowIntentReceiptSnapshot | null;
	write(scope: string, snapshot: WorkflowIntentReceiptSnapshot | null): void;
	removeAll(): void;
}
