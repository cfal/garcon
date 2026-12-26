import type { ChatQueueState, QueueEntry, QueueEntryAttachment } from '$shared/queue-state';
import { effectiveExecutorId } from '$shared/executors';
import type { QueueEntryOwner } from '$shared/queue-state';
import type { ConversationExecutionProjection } from './conversation-execution-selection.js';

export type QueuedInputEditPhase =
	| 'closed'
	| 'editable'
	| 'conflict'
	| 'steering'
	| 'sent'
	| 'removed';

export type QueuedInputMutation = 'idle' | 'saving' | 'queueing-draft';

interface QueuedInputEditorOptions {
	get queue(): ChatQueueState | null;
}

export class QueuedInputEditorState {
	entryId = $state<string | null>(null);
	owner = $state.raw<QueueEntryOwner | null>(null);
	draft = $state('');
	attachments = $state<readonly QueueEntryAttachment[]>([]);
	baseRevision = $state<number | null>(null);
	mutation = $state<QueuedInputMutation>('idle');
	error = $state<string | null>(null);
	queueDraftOutcomeUnknown = $state(false);
	sessionRevision = $state(0);

	liveEntry = $derived.by(() => {
		if (!this.entryId) return null;
		return this.options.queue?.entries.find((entry) => entry.id === this.entryId) ?? null;
	});

	dispatchedEntry = $derived.by(() => {
		if (!this.entryId) return null;
		return (
			this.options.queue?.recentlyDispatched.find((entry) => entry.entryId === this.entryId) ?? null
		);
	});
	steerOutcome = $derived(this.dispatchedEntry?.steerOutcome);

	phase = $derived.by<QueuedInputEditPhase>(() => {
		if (!this.entryId) return 'closed';
		if (this.options.queue?.steeringEntryId === this.entryId) return 'steering';
		if (this.liveEntry) {
			return this.liveEntry.revision === this.baseRevision ? 'editable' : 'conflict';
		}
		if (this.dispatchedEntry) return 'sent';
		return 'removed';
	});
	mutationBlocked = $derived.by(() => this.options.queue?.steeringEntryId != null);
	hasReplacementContent = $derived(
		this.draft.trim().length > 0 || (this.liveEntry?.attachments.length ?? 0) > 0,
	);

	canSave = $derived(
		this.phase === 'editable' &&
			!this.mutationBlocked &&
			this.mutation === 'idle' &&
			this.hasReplacementContent,
	);

	constructor(private readonly options: QueuedInputEditorOptions) {}

	begin(entry: QueueEntry, chat?: ConversationExecutionProjection): void {
		this.owner = entry.owner ?? (chat ? {
			agentId: chat.agentId,
			executorId: effectiveExecutorId(chat.executorId),
			projectPath: chat.projectPath,
			model: chat.model ?? '',
			apiProviderId: chat.apiProviderId ?? null,
			modelEndpointId: chat.modelEndpointId ?? null,
			modelProtocol: chat.modelProtocol ?? null,
			permissionMode: chat.permissionMode,
			thinkingMode: chat.thinkingMode,
			agentSettings: chat.agentSettings,
		} : null);
		this.sessionRevision += 1;
		this.entryId = entry.id;
		this.draft = entry.content;
		this.attachments = entry.attachments;
		this.baseRevision = entry.revision;
		this.mutation = 'idle';
		this.error = null;
		this.queueDraftOutcomeUnknown = false;
	}

	matchesSession(entryId: string, sessionRevision: number): boolean {
		return this.entryId === entryId && this.sessionRevision === sessionRevision;
	}

	reloadLatest(): void {
		if (!this.liveEntry) return;
		this.draft = this.liveEntry.content;
		this.baseRevision = this.liveEntry.revision;
		this.error = null;
	}

	rebaseOnLatest(): void {
		if (!this.liveEntry) return;
		this.baseRevision = this.liveEntry.revision;
		this.error = null;
	}

	markQueueDraftOutcomeUnknown(message: string): void {
		this.queueDraftOutcomeUnknown = true;
		this.error = message;
	}

	close(): void {
		this.sessionRevision += 1;
		this.entryId = null;
		this.owner = null;
		this.draft = '';
		this.attachments = [];
		this.baseRevision = null;
		this.mutation = 'idle';
		this.error = null;
		this.queueDraftOutcomeUnknown = false;
	}
}
