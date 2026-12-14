import type { WorkflowIntentReceiptStorage } from '../launch/workflow-intent-receipt.svelte.js';

export class MemoryIntentReceiptStorage implements WorkflowIntentReceiptStorage {
	readonly entries = new Map<string, string>();
	refuseWrites = false;

	read(scope: string): string | null {
		return this.entries.get(scope) ?? null;
	}

	write(scope: string, value: string): void {
		if (!this.refuseWrites) this.entries.set(scope, value);
	}

	remove(scope: string): void {
		this.entries.delete(scope);
	}

	removeAll(): void {
		this.entries.clear();
	}
}
