import type { RetainedRendererProvider } from './surface-frame-context.js';

export interface CompositeRendererChild extends RetainedRendererProvider {
	readonly primary?: boolean;
}

export class CompositeRendererProvider implements RetainedRendererProvider {
	readonly #children: CompositeRendererChild[] = [];
	#attached = false;
	#pendingFocus = false;

	get attached(): boolean {
		return this.#attached;
	}

	register(child: CompositeRendererChild): () => void {
		this.#children.push(child);
		if (this.#attached) {
			void Promise.resolve()
				.then(() => child.attach())
				.then(() => {
					if (!this.#attached || !this.#children.includes(child)) return;
					if (this.#pendingFocus && child.primary) {
						this.#pendingFocus = false;
						child.focusPrimary();
					}
				})
				.catch(() => undefined);
		}
		return () => {
			const index = this.#children.indexOf(child);
			if (index < 0) return;
			this.#children.splice(index, 1);
			if (this.#attached) child.detach();
		};
	}

	async attach(): Promise<void> {
		this.#attached = true;
		await Promise.all(this.#children.map((child) => child.attach()));
	}

	detach(): void {
		this.#attached = false;
		this.#pendingFocus = false;
		for (const child of [...this.#children]) child.detach();
	}

	focusPrimary(): void {
		const target = this.#children.find((child) => child.primary) ?? this.#children[0];
		if (!target || !target.primary) {
			this.#pendingFocus = true;
			target?.focusPrimary();
			return;
		}
		this.#pendingFocus = false;
		target.focusPrimary();
	}
}
