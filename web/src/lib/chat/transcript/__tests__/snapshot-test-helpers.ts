export function afterMicrotasks(count: number, action: () => void): void {
	if (count <= 0) {
		action();
		return;
	}
	const advance = () => {
		if (count <= 1) {
			action();
			return;
		}
		count -= 1;
		queueMicrotask(advance);
	};
	queueMicrotask(advance);
}

export function pendingUntilAborted(options?: { signal?: AbortSignal | null }): Promise<never> {
	return new Promise((_resolve, reject) => {
		const signal = options?.signal;
		if (!signal) {
			reject(new Error('Expected an attempt signal'));
			return;
		}
		signal.addEventListener('abort', () => reject(signal.reason), { once: true });
	});
}

export function abortablePendingRead<T>(value: T) {
	let attempted = false;
	return (options?: { signal?: AbortSignal | null }): Promise<T> => {
		if (attempted) return Promise.resolve(value);
		attempted = true;
		return pendingUntilAborted(options);
	};
}
