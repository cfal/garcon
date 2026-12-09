export interface DataDiskLock {
	/** Whether this tab may write the persistent disk. */
	readonly held: boolean;
	release(): void;
}

const UNHELD: DataDiskLock = { held: false, release: () => undefined };

/**
 * Claims the persistent disk for this tab without waiting: the SDK's persistent
 * mode requires exactly one writer, and a second tab that writes the same
 * IndexedDB store corrupts it. Web Locks exist only in secure contexts, so a
 * page without them never claims the disk and boots on a memory copy instead.
 */
export function acquireDataDiskLock(name: string): Promise<DataDiskLock> {
	const locks = globalThis.navigator?.locks;
	if (!locks?.request) return Promise.resolve(UNHELD);
	return new Promise((resolve) => {
		locks
			.request(`garcon-linux-vm-disk:${name}`, { ifAvailable: true }, (lock) => {
				if (!lock) {
					resolve(UNHELD);
					return undefined;
				}
				return new Promise<void>((release) => {
					let released = false;
					resolve({
						held: true,
						release: () => {
							if (released) return;
							released = true;
							release();
						},
					});
				});
			})
			.catch(() => resolve(UNHELD));
	});
}
