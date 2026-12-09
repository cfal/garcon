import { isRecord } from '$shared/json';
import { LINUX_VM_DISTROS, type LinuxVmDistro } from '$shared/linux-vm';
import {
	getLocalStorageItem,
	LOCAL_STORAGE_KEYS,
	setLocalStorageItem,
} from '$lib/utils/local-persistence.js';
import { STARTUP_SCRIPT_MAX_LENGTH } from './startup-script.js';

export type StartupScripts = Readonly<Record<LinuxVmDistro, string>>;

export interface StartupScriptPersistence {
	read(): string | null;
	write(value: string): void;
}

const EMPTY_SCRIPTS: StartupScripts = { alpine: '', debian: '' };

const browserPersistence: StartupScriptPersistence = {
	read: () => getLocalStorageItem(LOCAL_STORAGE_KEYS.linuxVmStartupScripts),
	write: (value) => setLocalStorageItem(LOCAL_STORAGE_KEYS.linuxVmStartupScripts, value),
};

export function readStartupScripts(
	persistence: StartupScriptPersistence = browserPersistence,
): StartupScripts {
	let value: unknown;
	try {
		value = JSON.parse(persistence.read() ?? 'null');
	} catch {
		return EMPTY_SCRIPTS;
	}
	if (!isRecord(value)) return EMPTY_SCRIPTS;
	const scripts = { ...EMPTY_SCRIPTS };
	for (const distro of LINUX_VM_DISTROS) {
		const script = value[distro];
		if (typeof script === 'string' && script.length <= STARTUP_SCRIPT_MAX_LENGTH) {
			scripts[distro] = script;
		}
	}
	return scripts;
}

export function saveStartupScripts(
	scripts: StartupScripts,
	persistence: StartupScriptPersistence = browserPersistence,
): void {
	persistence.write(JSON.stringify(scripts));
}
