import { selectPreambleGroup } from './selection-projection.js';
import { effectiveExecutorId } from '$shared/executors';
import { ApiError } from '$lib/api/client.js';
import {
	getChatPreambleSelection,
	updateChatPreambleSelection,
	type ChatPreambleSelectionTargetResponse,
	type UpdateChatPreambleSelectionOutcome,
} from '$lib/api/chat-preambles.js';
import type {
	ChatPreambleSelectionInvalidationHub,
	ChatPreambleSelectionHubEvent,
} from '$lib/preambles/chat-selection-invalidation-hub.js';
import type {
	ChatPreambleSelection,
	PreambleId,
	PreambleSelectionProjection,
} from '$shared/preambles';

export interface ChatPreambleSelectionTarget {
	readonly chatId: string;
	readonly transcriptViewId: string;
}

export type ChatPreambleSelectionEditorStatus =
	| 'idle'
	| 'loading'
	| 'ready'
	| 'saving'
	| 'refresh-required'
	| 'error';

export interface ChatPreambleSelectionSavePartialWarning {
	readonly committed: true | 'unknown';
	readonly message: string;
}

export interface ChatPreambleSelectionConflict {
	readonly revision: number;
}

interface PendingSave {
	readonly clientRequestId: string;
	readonly clientMessageId: string;
	readonly expectedRevision: number;
	readonly orderedPreambleIds: readonly PreambleId[];
}

export interface ChatPreambleSelectionControllerDeps {
	readonly hub: ChatPreambleSelectionInvalidationHub;
	readonly newRequestId?: () => string;
	readonly load?: typeof getChatPreambleSelection;
	readonly save?: typeof updateChatPreambleSelection;
}

export class ChatPreambleSelectionController {
	status = $state<ChatPreambleSelectionEditorStatus>('idle');
	error = $state<string | null>(null);
	projectionError = $state<string | null>(null);
	projection = $state<PreambleSelectionProjection | null>(null);
	baseRevision = $state(0);
	baseTranscriptViewId = $state('');
	canonicalProjectPath = $state('');
	executorId = $state(effectiveExecutorId());
	draftIds = $state<PreambleId[]>([]);
	partialWarning = $state<ChatPreambleSelectionSavePartialWarning | null>(null);
	conflict = $state<ChatPreambleSelectionConflict | null>(null);
	#target: ChatPreambleSelectionTarget | null = null;
	#unsubscribe: (() => void) | null = null;
	#loadVersion = 0;
	#saveVersion = 0;
	#attemptedCatalogRevision: number | null = null;
	#baseIds: PreambleId[] = [];
	#pendingSave: PendingSave | null = null;
	#deferredInvalidation: number | null = null;
	#deferredReconnect = false;

	readonly #deps: ChatPreambleSelectionControllerDeps;

	constructor(deps: ChatPreambleSelectionControllerDeps) {
		this.#deps = deps;
	}

	get target(): ChatPreambleSelectionTarget | null {
		return this.#target;
	}

	get chatId(): string | null {
		return this.#target?.chatId ?? null;
	}

	get dirty(): boolean {
		if (!this.#target) return false;
		return !idsEqual(this.#baseIds, this.draftIds);
	}

	get saving(): boolean {
		return this.status === 'saving';
	}

	get canSave(): boolean {
		return this.status === 'ready' && this.dirty;
	}

	async open(target: ChatPreambleSelectionTarget): Promise<void> {
		this.#teardown();
		this.#target = target;
		this.status = 'loading';
		this.error = null;
		this.partialWarning = null;
		this.conflict = null;
		this.draftIds = [];
		this.#baseIds = [];
		this.baseRevision = 0;
		this.baseTranscriptViewId = target.transcriptViewId;
		this.projection = null;
		this.#pendingSave = null;
		this.#subscribe(target.chatId);
		await this.#load(target);
	}

	async refreshCatalogProjection(revision: number): Promise<void> {
		const target = this.#target;
		if (!target || this.status !== 'ready') return;
		if (this.#attemptedCatalogRevision === revision) return;
		this.#attemptedCatalogRevision = revision;
		const version = ++this.#loadVersion;
		const saveVersion = this.#saveVersion;
		try {
			const snapshot = await this.#loadNow(target);
			if (version !== this.#loadVersion || saveVersion !== this.#saveVersion) return;
			if (snapshot.selection.revision !== this.baseRevision) {
				if (this.dirty) {
					this.projectionError = null;
					this.conflict = { revision: snapshot.selection.revision };
					return;
				}
				this.#adopt(snapshot);
				return;
			}
			this.#applyProjection(snapshot);
		} catch (error) {
			if (version !== this.#loadVersion || saveVersion !== this.#saveVersion) return;
			this.projectionError = errorMessage(error);
		}
	}

	async refreshBase(): Promise<boolean> {
		return this.#refreshBase(false);
	}

	async #refreshBase(markDirtyConflict: boolean): Promise<boolean> {
		const target = this.#target;
		if (!target) return false;
		const version = ++this.#loadVersion;
		const previousStatus = this.status;
		this.status = 'loading';
		this.#deferredReconnect = false;
		try {
			const wasDirty = this.dirty;
			const snapshot = await this.#loadNow(target);
			if (this.#loadVersion !== version) return false;
			this.#adopt(snapshot, true);
			this.partialWarning = null;
			this.conflict = markDirtyConflict && wasDirty && this.dirty
				? { revision: snapshot.selection.revision }
				: null;
			this.#pendingSave = null;
			this.status = 'ready';
			this.#reconcileDeferredInvalidation();
			return true;
		} catch (error) {
			if (this.#loadVersion !== version) return false;
			this.status = previousStatus;
			this.error = errorMessage(error);
			return false;
		}
	}

	close(): void {
		this.#teardown();
		this.#target = null;
		this.status = 'idle';
		this.error = null;
		this.partialWarning = null;
		this.conflict = null;
		this.projection = null;
		this.draftIds = [];
		this.#baseIds = [];
		this.#pendingSave = null;
		this.#deferredInvalidation = null;
		this.#deferredReconnect = false;
	}

	#teardown(): void {
		this.projectionError = null;
		this.#unsubscribe?.();
		this.#unsubscribe = null;
		this.#loadVersion += 1;
		this.#saveVersion += 1;
		this.#attemptedCatalogRevision = null;
	}

	#subscribe(chatId: string): void {
		this.#unsubscribe = this.#deps.hub.subscribe((event) => this.#onInvalidated(event, chatId));
	}

	#onInvalidated(event: ChatPreambleSelectionHubEvent, chatId: string): void {
		if (event.kind === 'reconnect') {
			this.#refreshAfterReconnect();
			return;
		}
		if (event.chatId !== chatId || !this.#target) return;
		if (event.revision <= this.baseRevision) return;
		if (this.saving) {
			this.#deferredInvalidation = Math.max(
				this.#deferredInvalidation ?? 0,
				event.revision,
			);
			return;
		}
		if (this.status === 'loading' || this.status === 'refresh-required') return;
		if (this.dirty) {
			this.conflict = { revision: event.revision };
			return;
		}
		void this.open(this.#target);
	}

	#refreshAfterReconnect(): void {
		if (!this.#target) return;
		if (this.saving || this.status === 'loading') {
			this.#deferredReconnect = true;
			return;
		}
		if (this.status !== 'ready' && this.status !== 'refresh-required' && this.status !== 'error') {
			return;
		}
		void this.#refreshBase(true);
	}

	#reconcileDeferredInvalidation(): void {
		const reconnect = this.#deferredReconnect;
		this.#deferredReconnect = false;
		const deferred = this.#deferredInvalidation;
		this.#deferredInvalidation = null;
		if (!this.#target) return;
		if (reconnect) {
			void this.#refreshBase(true);
			return;
		}
		if (deferred === null) return;
		if (deferred <= this.baseRevision) return;
		if (this.dirty) {
			this.conflict = { revision: deferred };
			return;
		}
		void this.refreshBase();
	}

	async #load(target: ChatPreambleSelectionTarget): Promise<void> {
		const version = this.#loadVersion;
		try {
			const snapshot = await this.#loadNow(target);
			if (this.#loadVersion !== version) return;
			this.#adopt(snapshot);
			this.status = 'ready';
			this.#reconcileDeferredInvalidation();
		} catch (error) {
			if (this.#loadVersion !== version) return;
			this.status = 'error';
			this.error = errorMessage(error);
		}
	}

	async #loadNow(target: ChatPreambleSelectionTarget) {
		const load = this.#deps.load ?? getChatPreambleSelection;
		const response = await load(target.chatId, target.transcriptViewId);
		if (
			response.chatId !== target.chatId
			|| response.transcriptViewId !== target.transcriptViewId
		) throw new Error('Chat transcript changed while loading preambles');
		return response;
	}

	#applyProjection(snapshot: ChatPreambleSelectionTargetResponse): void {
		this.canonicalProjectPath = snapshot.canonicalProjectPath;
		this.executorId = effectiveExecutorId(snapshot.executorId);
		this.projection = snapshot.projection;
		this.projectionError = null;
	}

	#adopt(snapshot: ChatPreambleSelectionTargetResponse, preserveDraft = false): void {
		const { selection, transcriptViewId } = snapshot;
		this.#applyProjection(snapshot);
		const preserveCurrentDraft = preserveDraft && this.dirty;
		this.baseTranscriptViewId = transcriptViewId;
		this.baseRevision = selection.revision;
		this.#baseIds = [...selection.orderedPreambleIds];
		if (!preserveCurrentDraft) {
			this.draftIds = [...selection.orderedPreambleIds];
		}
		this.error = null;
		this.conflict = null;
	}

	move(id: PreambleId, direction: 'up' | 'down'): void {
		const index = this.draftIds.indexOf(id);
		const target = direction === 'up' ? index - 1 : index + 1;
		if (index < 0 || target < 0 || target >= this.draftIds.length) return;
		const next = [...this.draftIds];
		[next[index], next[target]] = [next[target], next[index]];
		this.draftIds = next;
	}

	remove(id: PreambleId): void {
		this.draftIds = this.draftIds.filter((entry) => entry !== id);
	}

	add(id: PreambleId): void {
		if (this.draftIds.includes(id)) return;
		this.draftIds = selectPreambleGroup(this.draftIds, id);
	}

	#pendingSaveForCurrentDraft(): PendingSave {
		if (
			this.#pendingSave
			&& this.#pendingSave.expectedRevision === this.baseRevision
			&& idsEqual(this.#pendingSave.orderedPreambleIds, this.draftIds)
		) {
			return this.#pendingSave;
		}
		this.#pendingSave = {
			clientRequestId: this.#newRequestId(),
			clientMessageId: this.#newRequestId(),
			expectedRevision: this.baseRevision,
			orderedPreambleIds: [...this.draftIds],
		};
		return this.#pendingSave;
	}

	#newRequestId(): string {
		return this.#deps.newRequestId?.() ?? crypto.randomUUID();
	}

	async save(onCommitted?: (warning?: string) => void): Promise<boolean> {
		const target = this.#target;
		if (!target || !this.canSave) return false;
		const version = ++this.#saveVersion;
		this.#attemptedCatalogRevision = null;
		this.status = 'saving';
		this.error = null;
		this.conflict = null;
		const pending = this.#pendingSaveForCurrentDraft();
		this.#deferredInvalidation = null;
		this.#deferredReconnect = false;
		let outcome: UpdateChatPreambleSelectionOutcome;
		try {
			const save = this.#deps.save ?? updateChatPreambleSelection;
			outcome = await save({
				chatId: target.chatId,
				transcriptViewId: this.baseTranscriptViewId,
				clientRequestId: pending.clientRequestId,
				clientMessageId: pending.clientMessageId,
				expectedRevision: pending.expectedRevision,
				orderedPreambleIds: [...pending.orderedPreambleIds],
			});
		} catch (error) {
			if (this.#saveVersion !== version) return false;
			this.status = 'ready';
			this.#reconcileDeferredInvalidation();
			if (error instanceof ApiError
				&& (error.errorCode === 'PREAMBLE_SELECTION_REVISION_CONFLICT'
					|| error.errorCode === 'IDEMPOTENCY_CONFLICT')) {
				this.conflict = { revision: this.baseRevision };
			} else {
				this.error = errorMessage(error);
			}
			return false;
		}
		if (outcome.kind === 'committed') onCommitted?.();
		else if (outcome.partial.selectionCommitted === true) onCommitted?.(outcome.partial.message);
		if (this.#saveVersion !== version) return false;
		if (outcome.kind === 'partial') {
			if (outcome.partial.selectionCommitted === true) {
				this.status = 'ready';
				if (outcome.partial.selection) {
					this.#adoptBaseOnly(outcome.partial.selection);
				}
			} else {
				this.status = 'refresh-required';
			}
			this.partialWarning = {
				committed: outcome.partial.selectionCommitted,
				message: outcome.partial.message,
			};
			if (outcome.partial.selectionCommitted === true) {
				this.#reconcileDeferredInvalidation();
			}
			return false;
		}
		const response = outcome.response;
		this.status = 'ready';
		this.partialWarning = null;
		this.#pendingSave = null;
		this.#adoptBaseOnly(response.selection);
		this.projection = response.projection;
		this.projectionError = null;
		this.#reconcileDeferredInvalidation();
		return true;
	}

	#adoptBaseOnly(selection: ChatPreambleSelection): void {
		this.baseRevision = selection.revision;
		this.#baseIds = [...selection.orderedPreambleIds];
		this.draftIds = [...selection.orderedPreambleIds];
		this.error = null;
		this.conflict = null;
	}
}

function idsEqual(left: readonly PreambleId[], right: readonly PreambleId[]): boolean {
	return left.length === right.length && left.every((id, index) => id === right[index]);
}

function errorMessage(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}
