import type { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import type { BrowserTabRef } from '$lib/browser/tabs/browser-tab-reference.js';
import * as m from '$lib/paraglide/messages.js';
import type { BrowserCloseReason, BrowserNavigation, BrowserTab } from '$shared/browser';

export type BrowserSurfaceTabs = Pick<
	BrowserTabRegistry,
	| 'tab'
	| 'closure'
	| 'inventory'
	| 'isHostReady'
	| 'executorLabel'
	| 'ensureListed'
	| 'list'
	| 'navigate'
	| 'control'
	| 'answerDialog'
	| 'tabError'
	| 'clearTabError'
>;

export type BrowserSurfaceView =
	| { readonly kind: 'open'; readonly tab: BrowserTab }
	| { readonly kind: 'loading' }
	| { readonly kind: 'executor-unavailable' }
	| { readonly kind: 'browser-unavailable'; readonly reason: string | null }
	| { readonly kind: 'list-failed'; readonly error: string | null }
	| { readonly kind: 'closed'; readonly reason: BrowserCloseReason | null };

export type BrowserSurfaceAction = 'navigate' | 'control' | 'dialog' | 'close';

export interface BrowserSurfaceStateOptions {
	readonly tabs: BrowserSurfaceTabs;
	readonly ref: BrowserTabRef;
	closeTab(): Promise<void>;
}

function errorMessage(error: unknown): string {
	return error instanceof Error && error.message ? error.message : m.browser_action_failed();
}

export class BrowserSurfaceState {
	addressDraft = $state('');
	editingAddress = $state(false);
	actionError = $state<string | null>(null);

	readonly #options: BrowserSurfaceStateOptions;
	#addressVersion = 0;
	#inflight = $state<Record<BrowserSurfaceAction, number>>({
		navigate: 0,
		control: 0,
		dialog: 0,
		close: 0,
	});

	constructor(options: BrowserSurfaceStateOptions) {
		this.#options = options;
	}

	#view = $derived.by((): BrowserSurfaceView => {
		const { tabs, ref } = this.#options;
		const tab = tabs.tab(ref);
		if (tab) return { kind: 'open', tab };
		const closure = tabs.closure(ref);
		if (closure) return { kind: 'closed', reason: closure };
		if (!tabs.isHostReady(ref.executorId)) return { kind: 'executor-unavailable' };
		const inventory = tabs.inventory(ref.executorId);
		if (!inventory || (inventory.status === 'loading' && inventory.runtimeId === null))
			return { kind: 'loading' };
		if (inventory.status === 'failed') return { kind: 'list-failed', error: inventory.error };
		if (inventory.status === 'loading') return { kind: 'loading' };
		if (!inventory.available)
			return { kind: 'browser-unavailable', reason: inventory.unavailableReason };
		return {
			kind: 'closed',
			reason: inventory.runtimeId === ref.runtimeId ? null : 'browser-exited',
		};
	});

	isPending(action: BrowserSurfaceAction): boolean {
		return this.#inflight[action] > 0;
	}

	get exclusiveBusy(): boolean {
		return this.#inflight.control + this.#inflight.dialog + this.#inflight.close > 0;
	}

	get view(): BrowserSurfaceView {
		return this.#view;
	}

	get tab(): BrowserTab | null {
		return this.#view.kind === 'open' ? this.#view.tab : null;
	}

	get executorLabel(): string {
		return this.#options.tabs.executorLabel(this.#options.ref.executorId);
	}

	get executorReady(): boolean {
		return this.#options.tabs.isHostReady(this.#options.ref.executorId);
	}

	get agentInControl(): boolean {
		return this.tab?.holder === 'agent';
	}

	get address(): string {
		return this.editingAddress ? this.addressDraft : (this.tab?.url ?? '');
	}

	get streamError(): string | null {
		const error = this.#options.tabs.tabError(this.#options.ref);
		if (error?.code === 'BROWSER_AGENT_IN_CONTROL')
			return this.agentInControl ? null : m.browser_input_busy();
		return error?.message ?? null;
	}

	ensureListed(): void {
		this.#options.tabs.ensureListed(this.#options.ref.executorId);
	}

	retryList(): void {
		void this.#options.tabs.list(this.#options.ref.executorId).catch(() => undefined);
	}

	beginAddressEdit(): void {
		if (this.editingAddress) return;
		this.addressDraft = this.tab?.url ?? '';
		this.editingAddress = true;
	}

	setAddressDraft(value: string): void {
		this.#addressVersion++;
		this.beginAddressEdit();
		this.addressDraft = value;
	}

	cancelAddressEdit(): void {
		this.#addressVersion++;
		this.editingAddress = false;
		this.addressDraft = '';
	}

	async submitAddress(): Promise<void> {
		const url = this.addressDraft.trim();
		if (!url) {
			this.cancelAddressEdit();
			return;
		}
		const version = ++this.#addressVersion;
		if ((await this.#navigate({ kind: 'url', url })) && version === this.#addressVersion)
			this.cancelAddressEdit();
	}

	goBack(): Promise<boolean> {
		return this.#navigate({ kind: 'back' });
	}

	goForward(): Promise<boolean> {
		return this.#navigate({ kind: 'forward' });
	}

	reloadOrStop(): Promise<boolean> {
		return this.#navigate({ kind: this.tab?.loading ? 'stop' : 'reload' });
	}

	takeControl(): Promise<boolean> {
		return this.#run('control', () => this.#options.tabs.control(this.#options.ref, 'take'));
	}

	letAgentContinue(): Promise<boolean> {
		return this.#run('control', () => this.#options.tabs.control(this.#options.ref, 'release'));
	}

	answerDialog(
		dialogId: string,
		accept: boolean,
		promptText: string | null = null,
	): Promise<boolean> {
		if (this.tab?.dialog?.dialogId !== dialogId) return Promise.resolve(false);
		const text = accept && this.tab?.dialog?.kind === 'prompt' ? promptText : null;
		return this.#run('dialog', () =>
			this.#options.tabs.answerDialog(this.#options.ref, dialogId, accept, text),
		);
	}

	closeTab(): Promise<boolean> {
		return this.#run('close', () => this.#options.closeTab());
	}

	dismissError(): void {
		this.actionError = null;
		this.#options.tabs.clearTabError(this.#options.ref);
	}

	#navigate(navigation: BrowserNavigation): Promise<boolean> {
		return this.#run('navigate', () => this.#options.tabs.navigate(this.#options.ref, navigation));
	}

	async #run(action: BrowserSurfaceAction, operation: () => Promise<void>): Promise<boolean> {
		if (this.exclusiveBusy) return false;
		this.#inflight[action] += 1;
		this.actionError = null;
		try {
			await operation();
			return true;
		} catch (error) {
			this.actionError = errorMessage(error);
			return false;
		} finally {
			this.#inflight[action] -= 1;
		}
	}
}
