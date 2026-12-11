import * as m from '$lib/paraglide/messages.js';
import type { BrowserCloseReason, BrowserTab } from '$shared/browser';

export function browserTabLabel(tab: Pick<BrowserTab, 'title' | 'url'>): string {
	const title = tab.title.trim();
	if (title) return title;
	try {
		const url = new URL(tab.url);
		if (url.host) return url.host;
	} catch {
	}
	return m.browser_new_tab_title();
}

export function browserCloseReasonLabel(reason: BrowserCloseReason | null): string {
	switch (reason) {
		case 'closed':
			return m.browser_closed_reason_closed();
		case 'crashed':
			return m.browser_closed_reason_crashed();
		case 'idle':
			return m.browser_closed_reason_idle();
		case 'browser-exited':
			return m.browser_closed_reason_browser_exited();
		case null:
			return m.browser_closed_reason_unknown();
	}
}
