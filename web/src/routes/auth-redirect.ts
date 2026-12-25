import type { AuthStore } from '$lib/stores/auth.svelte.js';

type RedirectAuth = Pick<
	AuthStore,
	| 'logoutPending'
	| 'isLoading'
	| 'authDisabled'
	| 'isUnavailable'
	| 'presentationOwner'
	| 'needsSetup'
	| 'isAuthenticated'
>;

export function isAuthPath(pathname: string) {
	return pathname === '/login' || pathname === '/setup';
}

export function authRedirect(
	auth: RedirectAuth,
	routeId: string | null,
	pathname: string,
	url: Pick<URL, 'search' | 'hash'>,
): string | undefined {
	if (auth.isLoading || auth.isUnavailable || routeId === '/shared/[token]') return;
	if (isAuthPath(pathname) && (auth.authDisabled || (auth.isAuthenticated && !auth.needsSetup))) {
		return '/';
	}
	if (auth.logoutPending || auth.authDisabled || auth.presentationOwner) return;
	if (routeId === '/setup' && !auth.needsSetup && !auth.isAuthenticated) return '/login';
	if (isAuthPath(pathname)) return;
	if (auth.needsSetup) return '/setup';
	if (auth.isAuthenticated) return;
	const returnTo = pathname + url.search + url.hash;
	return returnTo === '/' ? '/login' : `/login?returnTo=${encodeURIComponent(returnTo)}`;
}
