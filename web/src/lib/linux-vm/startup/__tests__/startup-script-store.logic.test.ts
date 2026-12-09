import { describe, expect, it } from 'vitest';
import { readStartupScripts, saveStartupScripts } from '../startup-script-store.js';
import { STARTUP_SCRIPT_MAX_LENGTH } from '../startup-script.js';
import {
	readLinuxVmPreferences,
	saveLinuxVmPreferences,
} from '$lib/linux-vm/session/linux-vm-preferences.js';

function memory(initial: string | null = null) {
	let value = initial;
	return {
		read: () => value,
		write: (next: string) => {
			value = next;
		},
	};
}

describe('startup script storage', () => {
	it('keeps one script per distribution', () => {
		const persistence = memory();
		saveStartupScripts(
			{ alpine: 'RUN apk add htop', debian: 'RUN apt-get install -y foot' },
			persistence,
		);
		expect(readStartupScripts(persistence)).toEqual({
			alpine: 'RUN apk add htop',
			debian: 'RUN apt-get install -y foot',
		});
	});

	it.each([
		null,
		'{',
		'[]',
		'{"alpine":3}',
		`{"alpine":"${'x'.repeat(STARTUP_SCRIPT_MAX_LENGTH + 1)}"}`,
	])('reads damaged storage as empty scripts: %#', (stored) => {
		expect(readStartupScripts(memory(stored))).toEqual({ alpine: '', debian: '' });
	});
});

describe('Linux VM preferences', () => {
	it('round-trips the distribution and defaults to Alpine', () => {
		const persistence = memory();
		expect(readLinuxVmPreferences(persistence)).toEqual({ distro: 'alpine' });
		saveLinuxVmPreferences({ distro: 'debian' }, persistence);
		expect(readLinuxVmPreferences(persistence)).toEqual({ distro: 'debian' });
		expect(readLinuxVmPreferences(memory('{"distro":"arch"}'))).toEqual({ distro: 'alpine' });
	});
});
