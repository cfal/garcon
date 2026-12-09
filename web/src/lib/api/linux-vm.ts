import { apiDelete, apiPost } from './client.js';
import { appPath } from '$lib/deployment/paths';
import {
	parseLinuxVmSession,
	type CreateLinuxVmSessionRequest,
	type LinuxVmDistroAsset,
	type LinuxVmSession,
} from '$shared/linux-vm';

const SESSIONS_PATH = '/api/v1/linux-vm/sessions';

export async function createLinuxVmSession(
	executorId: string,
	signal?: AbortSignal,
): Promise<LinuxVmSession> {
	const request: CreateLinuxVmSessionRequest = { executorId };
	const session = parseLinuxVmSession(await apiPost<unknown>(SESSIONS_PATH, request, { signal }));
	if (!session) throw new Error('Invalid Linux VM session response');
	return session;
}

export async function deleteLinuxVmSession(sessionId: string): Promise<void> {
	await apiDelete<unknown>(`${SESSIONS_PATH}/${encodeURIComponent(sessionId)}`);
}

/**
 * Absolute URLs for a session's capability paths. The kernel worker has a
 * blob: base and the guest's disk reader and Wisp client send no credentials,
 * so both receive full URLs that carry the session capability.
 */
export interface LinuxVmSessionUrls {
	readonly kernel: string;
	readonly distro: string;
	readonly network: string;
}

export function linuxVmSessionUrls(
	session: LinuxVmSession,
	distro: LinuxVmDistroAsset,
	location: Pick<Location, 'href' | 'protocol' | 'host'> = window.location,
): LinuxVmSessionUrls {
	const asset = (file: string) =>
		new URL(appPath(`${session.assetsPath}${file}`), location.href).href;
	const protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
	return {
		kernel: asset(session.release.kernel.file),
		distro: asset(distro.file),
		network: `${protocol}//${location.host}${appPath(session.networkPath)}`,
	};
}
