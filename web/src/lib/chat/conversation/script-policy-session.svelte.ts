import type {
	ChatScriptPolicySnapshot,
	DecideScriptApprovalRequest,
	RevokeScriptGrantRequest,
	ScriptApprovalDecision,
} from '$shared/script-permissions';
import * as m from '$lib/paraglide/messages.js';
import {
	trackScriptPolicyWrite,
	waitForScriptPolicyChanges,
} from './script-policy-write-barrier.js';

export type ScriptPolicyTarget = Pick<
	ChatScriptPolicySnapshot,
	'chatId' | 'transcriptViewId' | 'agentOwnershipEpoch'
>;
export type LiveScriptPolicyTarget = ScriptPolicyTarget & { transcriptViewId: string };

type ReadPolicy = (chatId: string, signal: AbortSignal) => Promise<ChatScriptPolicySnapshot>;
type WritePolicy = (
	snapshot: ChatScriptPolicySnapshot,
	signal: AbortSignal,
) => Promise<ChatScriptPolicySnapshot>;

export class ScriptPolicySession {
	snapshot = $state.raw<ChatScriptPolicySnapshot | null>(null);
	fresh = $state(false);
	loading = $state(false);
	writing = $state(false);
	error = $state<string | null>(null);
	#read: AbortController | null = null;
	#write: AbortController | null = null;
	#refreshPending = $state(false);
	#disposed = false;
	#connected = $state(false);
	#decidedApproval = $state<string>();

	constructor(
		readonly target: ScriptPolicyTarget,
		private readonly readPolicy: ReadPolicy,
		private readonly isCurrent: () => boolean,
	) {}

	get connected(): boolean {
		return this.#connected;
	}

	get refreshing(): boolean {
		return this.#isActive() && (this.loading || this.#refreshPending);
	}

	canDecide(approvalId: string): boolean {
		return this.target.transcriptViewId !== null &&
			this.#isActive() && this.fresh && !this.writing && this.#decidedApproval !== approvalId &&
			this.snapshot?.approval?.approvalId === approvalId;
	}

	async decide(
		approvalId: string,
		decision: ScriptApprovalDecision,
		send: (request: DecideScriptApprovalRequest, signal: AbortSignal) => Promise<ChatScriptPolicySnapshot>,
	): Promise<void> {
		const approval = this.snapshot?.approval;
		if (!approval || !this.canDecide(approvalId) || Date.parse(approval.expiresAt) <= Date.now() ||
			(decision === 'allow-session' && !approval.allowsSession)) return;
		this.#decidedApproval = approvalId;
		await this.mutate((snapshot, signal) =>
			send({ chatId: snapshot.chatId, approvalId, decision }, signal),
		);
	}

	get canRevoke(): boolean {
		return this.target.transcriptViewId !== null && this.#isActive() && this.fresh &&
			!this.writing && !!this.snapshot?.sessionGrants.length;
	}

	async revoke(
		grantId: string,
		send: (request: RevokeScriptGrantRequest, signal: AbortSignal) => Promise<ChatScriptPolicySnapshot>,
	): Promise<void> {
		if (!this.canRevoke || !this.snapshot?.sessionGrants.some((grant) => grant.grantId === grantId)) return;
		await this.mutate((snapshot, signal) => send({ chatId: snapshot.chatId, grantId }, signal));
	}

	setConnected(connected: boolean): void {
		this.#connected = connected;
		if (connected) {
			void this.refresh();
		} else {
			this.#cancelRead();
			this.fresh = false;
		}
	}

	async refresh(): Promise<void> {
		if (!this.#isActive()) return;
		this.fresh = false;
		if (this.#read || this.#write) {
			this.#refreshPending = true;
			return;
		}
		this.#refreshPending = false;
		const request = new AbortController();
		this.#read = request;
		this.loading = true;
		try {
			const snapshot = await this.readPolicy(this.target.chatId, request.signal);
			if (this.#read === request && this.#isActive() && !this.#refreshPending) this.#publish(snapshot);
		} catch (error) {
			if (this.#read === request) this.#recordFailure(error);
		} finally {
			if (this.#read === request) {
				this.#read = null;
				this.loading = false;
				this.#flushRefresh();
			}
		}
	}

	waitForSettlement(): Promise<boolean> {
		return waitForScriptPolicyChanges(this.target.chatId);
	}

	async mutate(write: WritePolicy, signal?: AbortSignal): Promise<void> {
		const current = this.snapshot;
		if (!this.#isActive() || this.#write || !this.fresh || !current) {
			throw new Error(m.script_permissions_policy_unavailable());
		}
		const operation = new AbortController();
		const abort = signal ? AbortSignal.any([signal, operation.signal]) : operation.signal;
		abort.throwIfAborted();
		this.#cancelRead();
		this.#write = operation;
		this.writing = true;
		this.error = null;
		const mutation = (async () => {
			let failed = false;
			try {
				const snapshot = await write(current, abort);
				abort.throwIfAborted();
				this.#publish(snapshot);
			} catch (error) {
				failed = true;
				if (!this.#disposed) this.#recordFailure(error);
				throw error;
			} finally {
				if (this.#write === operation) {
					this.#write = null;
					this.writing = false;
					if (failed) this.#refreshPending = true;
					this.#flushRefresh();
				}
			}
		})();
		trackScriptPolicyWrite(this.target.chatId, mutation);
		await mutation;
	}

	dispose(): void {
		this.#disposed = true;
		this.#cancelRead();
		this.#write?.abort();
		this.#write = null;
		this.snapshot = null;
		this.fresh = false;
		this.#connected = false;
		this.writing = false;
		this.error = null;
	}

	#cancelRead(): void {
		this.#read?.abort();
		this.#read = null;
		this.loading = false;
	}

	#flushRefresh(): void {
		if (this.#refreshPending) void this.refresh();
	}

	#isActive(): boolean {
		return !this.#disposed && this.#connected && this.isCurrent();
	}

	#publish(snapshot: ChatScriptPolicySnapshot): void {
		if (
			snapshot.chatId !== this.target.chatId ||
			snapshot.transcriptViewId !== this.target.transcriptViewId ||
			snapshot.agentOwnershipEpoch !== this.target.agentOwnershipEpoch
		) {
			this.snapshot = null;
			throw new Error(m.script_permissions_target_changed());
		}
		if (!this.#isActive() || this.#refreshPending) {
			this.fresh = false;
			return;
		}
		this.snapshot = snapshot;
		this.fresh = true;
		this.error = null;
	}

	#recordFailure(error: unknown): void {
		this.fresh = false;
		this.error = error instanceof Error ? error.message : m.script_permissions_policy_unavailable();
	}
}
