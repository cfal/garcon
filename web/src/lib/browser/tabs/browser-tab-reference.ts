export interface BrowserTabRef {
	readonly executorId: string;
	readonly runtimeId: string;
	readonly tabId: string;
}

export function browserTabKey(ref: BrowserTabRef): string {
	return [ref.executorId, ref.runtimeId, ref.tabId].map(encodeURIComponent).join('/');
}

export function sameBrowserTab(left: BrowserTabRef, right: BrowserTabRef): boolean {
	return (
		left.executorId === right.executorId &&
		left.runtimeId === right.runtimeId &&
		left.tabId === right.tabId
	);
}

export function browserTabRef(source: BrowserTabRef): BrowserTabRef {
	return { executorId: source.executorId, runtimeId: source.runtimeId, tabId: source.tabId };
}
