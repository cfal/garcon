import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { LinuxVmSession } from '$shared/linux-vm';
import { createLinuxVmSession, deleteLinuxVmSession, linuxVmSessionUrls } from '../linux-vm.js';

const SESSION_ID = 'a'.repeat(64);
const session: LinuxVmSession = {
	sessionId: SESSION_ID,
	executorId: 'local',
	assetsPath: `/api/v1/linux-vm/sessions/${SESSION_ID}/assets/`,
	networkPath: `/api/v1/linux-vm/sessions/${SESSION_ID}/network/`,
	release: {
		version: '0.3.0-synthetic',
		kernel: { file: 'unkernel.wasm', size: 1024 },
		distros: [
			{ name: 'alpine', file: 'alpine.erofs', size: 2048 },
			{ name: 'debian', file: 'debian.erofs', size: 4096 },
		],
	},
};
const fetchMock = vi.fn<typeof fetch>();

beforeEach(() => {
	fetchMock.mockReset();
	vi.stubGlobal('fetch', fetchMock);
});
afterEach(() => vi.unstubAllGlobals());

it('mints a session for the selected executor and validates its shape', async () => {
	fetchMock.mockResolvedValue(Response.json(session));
	await expect(createLinuxVmSession('local')).resolves.toEqual(session);
	expect(fetchMock).toHaveBeenCalledExactlyOnceWith(
		'/api/v1/linux-vm/sessions',
		expect.objectContaining({ method: 'POST', body: JSON.stringify({ executorId: 'local' }) }),
	);
});

it.each([
	{ ...session, sessionId: 'short' },
	{ ...session, assetsPath: '/no-trailing-slash' },
	{
		...session,
		release: { ...session.release, distros: [{ name: 'arch', file: 'arch.erofs', size: 1 }] },
	},
	{ ...session, release: { ...session.release, kernel: { file: '../kernel', size: 1 } } },
])('rejects an invalid session: %#', async (reply) => {
	fetchMock.mockResolvedValue(Response.json(reply));
	await expect(createLinuxVmSession('local')).rejects.toThrow('Invalid Linux VM session response');
});

it('surfaces the controller error', async () => {
	fetchMock.mockResolvedValue(
		Response.json(
			{ error: 'Executor offline', errorCode: 'EXECUTOR_UNAVAILABLE' },
			{ status: 503 },
		),
	);
	await expect(createLinuxVmSession('worker')).rejects.toThrow('Executor offline');
});

it('deletes a session by id', async () => {
	fetchMock.mockResolvedValue(Response.json({ success: true }));
	await deleteLinuxVmSession(SESSION_ID);
	expect(fetchMock).toHaveBeenCalledExactlyOnceWith(
		`/api/v1/linux-vm/sessions/${SESSION_ID}`,
		expect.objectContaining({ method: 'DELETE' }),
	);
});

it('builds absolute capability URLs, with the WebSocket scheme following the page', () => {
	const distro = session.release.distros[1]!;
	expect(
		linuxVmSessionUrls(session, distro, {
			href: 'https://garcon.example/workspace',
			protocol: 'https:',
			host: 'garcon.example',
		}),
	).toEqual({
		kernel: `https://garcon.example/api/v1/linux-vm/sessions/${SESSION_ID}/assets/unkernel.wasm`,
		distro: `https://garcon.example/api/v1/linux-vm/sessions/${SESSION_ID}/assets/debian.erofs`,
		network: `wss://garcon.example/api/v1/linux-vm/sessions/${SESSION_ID}/network/`,
	});
	expect(
		linuxVmSessionUrls(session, distro, {
			href: 'http://127.0.0.1:3001/',
			protocol: 'http:',
			host: '127.0.0.1:3001',
		}).network,
	).toBe(`ws://127.0.0.1:3001/api/v1/linux-vm/sessions/${SESSION_ID}/network/`);
});
