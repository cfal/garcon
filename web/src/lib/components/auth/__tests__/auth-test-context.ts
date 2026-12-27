import { setAuth } from '$lib/context';
import { AuthStore } from '$lib/stores/auth.svelte';

export function activeAuthStore(): AuthStore {
	const auth = new AuthStore(() => {});
	auth.authDisabled = true;
	auth.availability = 'active';
	return auth;
}

export function installSession(
	auth: AuthStore,
	credentialRevision: number,
	sessionId = 'a'.repeat(64),
): void {
	const claims = btoa(
		JSON.stringify({ sub: 'synthetic-owner', credentialRevision, sid: sessionId }),
	);
	auth.authDisabled = false;
	auth.user = { id: 'synthetic-owner', username: 'synthetic-owner' };
	auth.token = `header.${claims}.signature`;
}

export function setAuthTestContext(auth: AuthStore = activeAuthStore()): void {
	setAuth(auth);
}
