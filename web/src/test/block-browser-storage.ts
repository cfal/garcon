import { BROWSER_LOGOUT_CLEANUP_KEY } from '$lib/utils/browser-data-lifetime';

export function blockBrowserStorage(): void {
	localStorage.setItem(
		BROWSER_LOGOUT_CLEANUP_KEY,
		JSON.stringify({ epoch: 'blocked', deadline: Date.now() + 5_000 }),
	);
}
