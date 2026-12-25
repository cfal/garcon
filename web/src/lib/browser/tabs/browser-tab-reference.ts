export interface BrowserTabRef {
	readonly executorId: string;
	readonly runtimeId: string;
	readonly tabId: string;
}

export function browserTabKey(ref: BrowserTabRef): string {
	return [ref.executorId, ref.runtimeId, ref.tabId].map(encodeURIComponent).join('/');
}

export function browserTabRef(source: BrowserTabRef): BrowserTabRef {
	return { executorId: source.executorId, runtimeId: source.runtimeId, tabId: source.tabId };
}
