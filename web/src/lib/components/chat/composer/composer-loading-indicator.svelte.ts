export class ComposerLoadingIndicator {
	showSpinner = $state(false);
	showNotice = $state(false);
	readonly #destroy: () => void;

	constructor(source: () => unknown) {
		this.#destroy = $effect.root(() => {
			$effect(() => {
				if (!source()) return;
				const spinner = setTimeout(() => { this.showSpinner = true; }, 350);
				const notice = setTimeout(() => { this.showNotice = true; }, 4_000);
				return () => {
					clearTimeout(spinner);
					clearTimeout(notice);
					this.showSpinner = false;
					this.showNotice = false;
				};
			});
		});
	}

	destroy(): void {
		this.#destroy();
	}
}
