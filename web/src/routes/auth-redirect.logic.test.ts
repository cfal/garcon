import { expect, it } from 'vitest';
import { authRedirect } from './auth-redirect';

const signedOut = {
	logoutPending: false,
	isLoading: false,
	authDisabled: false,
	isUnavailable: false,
	presentationOwner: null,
	needsSetup: false,
	isAuthenticated: false,
} satisfies Parameters<typeof authRedirect>[0];
const owner = { mode: 'authenticated', key: 'user' } as const;
const signedIn = { isAuthenticated: true, presentationOwner: owner };
const setup = { needsSetup: true };
const disabled = { authDisabled: true };
const shared = '/shared/[token]';

it.each([
	['/', {}, '/login'],
	['/?a=1', {}, '/login?returnTo=%2F%3Fa%3D1'],
	['/chat/a?x=1&y=2#post', {}, '/login?returnTo=%2Fchat%2Fa%3Fx%3D1%26y%3D2%23post'],
	['/', setup, '/setup'],
	['/', { isLoading: true }, undefined],
	['/', { isUnavailable: true }, undefined],
	['/', { logoutPending: true }, undefined],
	['/', { presentationOwner: owner }, undefined],
	['/', disabled, undefined],
	['/', { isAuthenticated: true }, undefined],
	['/setup', {}, '/login'],
	['/setup', setup, undefined],
	['/setup', signedIn, '/'],
	['/setup', disabled, '/'],
	['/login', {}, undefined],
	['/login', setup, undefined],
	['/login', signedIn, '/'],
	['/login', { ...signedIn, needsSetup: true }, undefined],
	['/login', { ...signedIn, logoutPending: true }, '/'],
	['/login', { ...disabled, isLoading: true }, undefined],
	['/login', { ...disabled, isUnavailable: true }, undefined],
	['/shared/a', setup, undefined],
	['/shared/a', {}, undefined],
	['/shared/a', signedIn, undefined],
] as const)('redirects %s with %j to %s', (path, auth, expected) => {
	const url = new URL(path, 'https://example.test');
	const routeId = url.pathname === '/shared/a' ? shared : url.pathname;
	expect(authRedirect({ ...signedOut, ...auth }, routeId, url.pathname, url)).toBe(expected);
});
