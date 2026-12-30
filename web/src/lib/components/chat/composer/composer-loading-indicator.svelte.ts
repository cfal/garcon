export class ComposerLoadingIndicator {
	showSpinner = $state(false);
	readonly #destroy: () => void;

	constructor(source: () => unknown) {
		this.#destroy = $effect.root(() => {
			$effect(() => {
				if (!source()) return;
				const spinner = setTimeout(() => { this.showSpinner = true; }, 350);
				return () => {
					clearTimeout(spinner);
					this.showSpinner = false;
				};
			});
		});
	}

	destroy(): void {
		this.#destroy();
	}
}
