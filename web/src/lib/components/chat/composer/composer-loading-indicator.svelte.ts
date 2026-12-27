const SPINNER_DELAY_MS = 350;
const NOTICE_DELAY_MS = 4_000;

export class ComposerLoadingIndicator {
	showSpinner = $state(false);
	showNotice = $state(false);
	#spinner: ReturnType<typeof setTimeout> | undefined;
	#notice: ReturnType<typeof setTimeout> | undefined;

	sync(active: boolean): void {
		if (!active) {
			this.destroy();
			return;
		}
		if (this.#spinner !== undefined) return;
		this.#spinner = setTimeout(() => {
			this.showSpinner = true;
		}, SPINNER_DELAY_MS);
		this.#notice = setTimeout(() => {
			this.showNotice = true;
		}, NOTICE_DELAY_MS);
	}

	destroy(): void {
		clearTimeout(this.#spinner);
		clearTimeout(this.#notice);
		this.#spinner = undefined;
		this.#notice = undefined;
		this.showSpinner = false;
		this.showNotice = false;
	}
}
