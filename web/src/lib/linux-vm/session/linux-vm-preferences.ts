import { isRecord } from '$shared/json';
import { LINUX_VM_DISTROS, type LinuxVmDistro } from '$shared/linux-vm';
import {
	getLocalStorageItem,
	LOCAL_STORAGE_KEYS,
	setLocalStorageItem,
} from '$lib/utils/local-persistence.js';

// The network executor is deliberately not persisted: it is an executor reference,
// and the surface starts from Local on every load.
export interface LinuxVmPreferences {
	readonly distro: LinuxVmDistro;
}

export interface LinuxVmPreferencesPersistence {
	read(): string | null;
	write(value: string): void;
}

export const DEFAULT_LINUX_VM_PREFERENCES: LinuxVmPreferences = { distro: 'alpine' };

const browserPersistence: LinuxVmPreferencesPersistence = {
	read: () => getLocalStorageItem(LOCAL_STORAGE_KEYS.linuxVmPreferences),
	write: (value) => setLocalStorageItem(LOCAL_STORAGE_KEYS.linuxVmPreferences, value),
};

export function isLinuxVmDistro(value: unknown): value is LinuxVmDistro {
	return LINUX_VM_DISTROS.includes(value as LinuxVmDistro);
}

export function readLinuxVmPreferences(
	persistence: LinuxVmPreferencesPersistence = browserPersistence,
): LinuxVmPreferences {
	let value: unknown;
	try {
		value = JSON.parse(persistence.read() ?? 'null');
	} catch {
		return DEFAULT_LINUX_VM_PREFERENCES;
	}
	if (!isRecord(value) || !isLinuxVmDistro(value.distro)) return DEFAULT_LINUX_VM_PREFERENCES;
	return { distro: value.distro };
}

export function saveLinuxVmPreferences(
	preferences: LinuxVmPreferences,
	persistence: LinuxVmPreferencesPersistence = browserPersistence,
): void {
	persistence.write(JSON.stringify(preferences));
}
