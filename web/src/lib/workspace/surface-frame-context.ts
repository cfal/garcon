import { createContext } from 'svelte';
import { FRAME_REGISTRATION_TIMEOUT_MS } from './surface-frame-registry.js';

export interface RetainedRendererProvider {
	attach(): void | Promise<void>;
	detach(): void;
	focusPrimary(): void;
}

interface PendingActivation {
	generation: number;
	settled: boolean;
	timer: ReturnType<typeof setTimeout> | null;
	resolve: () => void;
	reject: (error: unknown) => void;
}

interface PendingFocusIntent {
	generation: number;
	shouldApply: () => boolean;
}

export class SurfaceRendererActivationError extends Error {
	constructor() {
		super('Timed out while activating the surface renderer');
		this.name = 'SurfaceRendererActivationError';
	}
}

export class SurfaceFrameBridge {
	#provider: { token: symbol; value: RetainedRendererProvider } | null = null;
	#active = false;
	#activationGeneration = 0;
	#attached: { generation: number; token: symbol } | null = null;
	#readyRenderer: { generation: number; token: symbol } | null = null;
	#activation: PendingActivation | null = null;
	#focusIntent: PendingFocusIntent | null = null;

	get active(): boolean {
		return this.#active;
	}

	provideRenderer(provider: RetainedRendererProvider): () => void {
		const entry = { token: Symbol('surface-renderer'), value: provider };
		if (this.#provider && this.#attached?.token === this.#provider.token) {
			this.#provider.value.detach();
		}
		this.#provider = entry;
		this.#attached = null;
		this.#readyRenderer = null;
		if (this.#active) this.#attachCurrent(entry);
		return () => {
			if (this.#provider?.token !== entry.token) return;
			if (this.#attached?.token === entry.token) entry.value.detach();
			this.#provider = null;
			this.#attached = null;
			this.#readyRenderer = null;
		};
	}

	async activate(waitForProvider = true): Promise<void> {
		this.#cancelPendingActivation();
		this.#active = true;
		const generation = ++this.#activationGeneration;
		this.#readyRenderer = null;
		this.#focusIntent = null;
		let resolve!: () => void;
		let reject!: (error: unknown) => void;
		const promise = new Promise<void>((resolvePromise, rejectPromise) => {
			resolve = resolvePromise;
			reject = rejectPromise;
		});
		const activation: PendingActivation = {
			generation,
			settled: false,
			timer: null,
			resolve,
			reject,
		};
		this.#activation = activation;
		if (!waitForProvider) {
			this.#resolveActivation(activation);
		} else {
			activation.timer = setTimeout(() => {
				if (this.#activation !== activation || activation.settled) return;
				this.#active = false;
				this.#attached = null;
				this.#readyRenderer = null;
				this.#focusIntent = null;
				activation.settled = true;
				activation.timer = null;
				activation.reject(new SurfaceRendererActivationError());
			}, FRAME_REGISTRATION_TIMEOUT_MS);
		}
		const provider = this.#provider;
		if (provider) this.#attachCurrent(provider);
		return promise;
	}

	deactivate(): void {
		if (!this.#active && !this.#attached && !this.#activation) return;
		this.#active = false;
		this.#activationGeneration += 1;
		this.#cancelPendingActivation();
		const attached = this.#attached;
		this.#attached = null;
		this.#readyRenderer = null;
		this.#focusIntent = null;
		if (this.#provider && attached?.token === this.#provider.token) {
			this.#provider.value.detach();
		}
	}

	focusPrimary(shouldApplyDeferredFocus: () => boolean = () => true): boolean {
		const provider = this.#provider;
		if (
			provider &&
			this.#readyRenderer?.generation === this.#activationGeneration &&
			this.#readyRenderer.token === provider.token
		) {
			this.#focusIntent = null;
			provider.value.focusPrimary();
			return true;
		}
		if (this.#active) {
			this.#focusIntent = {
				generation: this.#activationGeneration,
				shouldApply: shouldApplyDeferredFocus,
			};
		}
		return false;
	}

	#attachCurrent(provider: { token: symbol; value: RetainedRendererProvider }): void {
		const activation = this.#activation;
		if (!this.#active || !activation || activation.settled) {
			void this.#reattachCurrent(provider);
			return;
		}
		if (
			this.#attached?.generation === activation.generation &&
			this.#attached.token === provider.token
		) {
			return;
		}
		this.#attached = { generation: activation.generation, token: provider.token };
		void Promise.resolve()
			.then(() => provider.value.attach())
			.then(
				() => {
					if (!this.#isCurrent(activation, provider.token)) {
						if (!this.#attachedLater(provider.token, activation.generation)) {
							this.#detachQuietly(provider.value);
						}
						return;
					}
					this.#readyRenderer = {
						generation: activation.generation,
						token: provider.token,
					};
					this.#resolveActivation(activation);
					this.#applyPendingFocus(provider, activation.generation);
				},
				(error) => {
					if (!this.#isCurrent(activation, provider.token)) return;
					this.#attached = null;
					this.#readyRenderer = null;
					this.#focusIntent = null;
					if (activation.timer) clearTimeout(activation.timer);
					activation.settled = true;
					activation.timer = null;
					activation.reject(error);
				},
			)
			.catch(() => undefined);
	}

	async #reattachCurrent(provider: {
		token: symbol;
		value: RetainedRendererProvider;
	}): Promise<void> {
		if (!this.#active || this.#provider?.token !== provider.token) return;
		const generation = this.#activationGeneration;
		this.#attached = { generation, token: provider.token };
		try {
			await provider.value.attach();
			if (
				!this.#active ||
				this.#provider?.token !== provider.token ||
				this.#activationGeneration !== generation
			) {
				if (!this.#attachedLater(provider.token, generation)) this.#detachQuietly(provider.value);
				return;
			}
			this.#readyRenderer = { generation, token: provider.token };
			this.#applyPendingFocus(provider, generation);
		} catch {
			if (this.#attached?.generation === generation && this.#attached.token === provider.token) {
				this.#attached = null;
				this.#readyRenderer = null;
				this.#focusIntent = null;
			}
		}
	}

	#applyPendingFocus(
		provider: { token: symbol; value: RetainedRendererProvider },
		generation: number,
	): void {
		const intent = this.#focusIntent;
		if (!intent || intent.generation !== generation) return;
		this.#focusIntent = null;
		if (
			!this.#active ||
			this.#provider?.token !== provider.token ||
			this.#readyRenderer?.generation !== generation ||
			this.#readyRenderer.token !== provider.token ||
			!intent.shouldApply()
		) {
			return;
		}
		provider.value.focusPrimary();
	}

	#isCurrent(activation: PendingActivation, providerToken: symbol): boolean {
		return (
			this.#active &&
			this.#activation === activation &&
			this.#activationGeneration === activation.generation &&
			this.#provider?.token === providerToken &&
			this.#attached?.generation === activation.generation &&
			this.#attached.token === providerToken
		);
	}

	#attachedLater(token: symbol, generation: number): boolean {
		return (
			this.#active &&
			this.#provider?.token === token &&
			this.#attached?.token === token &&
			this.#attached.generation > generation
		);
	}

	#detachQuietly(provider: RetainedRendererProvider): void {
		try {
			provider.detach();
		} catch {
		}
	}

	#cancelPendingActivation(): void {
		const activation = this.#activation;
		if (!activation || activation.settled) return;
		if (activation.timer) clearTimeout(activation.timer);
		activation.settled = true;
		activation.timer = null;
		activation.reject(new DOMException('Surface renderer activation was superseded', 'AbortError'));
	}

	#resolveActivation(activation: PendingActivation): void {
		if (activation.timer) clearTimeout(activation.timer);
		activation.settled = true;
		activation.timer = null;
		activation.resolve();
	}
}

const [getSurfaceFrameBridgeFactory, setSurfaceFrameBridgeFactory] =
	createContext<() => SurfaceFrameBridge>();

export function getSurfaceFrameBridge(): SurfaceFrameBridge {
	return getSurfaceFrameBridgeFactory()();
}

export function setSurfaceFrameBridge(factory: () => SurfaceFrameBridge): void {
	setSurfaceFrameBridgeFactory(factory);
}
