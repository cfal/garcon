declare const self: ServiceWorkerGlobalScope;

import { openNotificationChat } from '../service-worker-notifications.js';
import { dev, version } from '$app/env';
import { stripBasePath } from '../../../contract/base-path.js';
import {
	withNavigationTimeout,
	isManifestPath,
	precacheAppShell,
	preserveCachedAssets,
	shouldCacheNavigationResponse,
} from '../service-worker-helpers.js';

// Injected by runtime-shell.ts from the static shell's Vite import graph.
declare const __GARCON_PRECACHE__: {
	readonly eager: readonly string[];
	readonly immutable: readonly string[];
};

// The same build can be served at different runtime mounts.
const base = new URL(self.registration.scope).pathname.replace(/\/$/, '');
const CACHE_PREFIX = `garcon:${encodeURIComponent(base)}:`;
const CACHE_NAME = `${CACHE_PREFIX}${version}`;
const precache = dev ? { eager: [], immutable: [] } : __GARCON_PRECACHE__;

self.addEventListener('notificationclick', (event) => {
	event.notification.close();
	event.waitUntil(
		self.clients
			.matchAll({ type: 'window', includeUncontrolled: true })
			.then((windows) =>
				openNotificationChat(
					event.notification.data?.chatId,
					self.location.origin,
					windows as WindowClient[],
					(url) => self.clients.openWindow(url),
					base,
				),
			),
	);
});
// Paths that must never be cached (API, WebSocket upgrades).
const PASSTHROUGH_PREFIXES = ['/api', '/ws'];

function isPassthrough(pathname: string): boolean {
	return PASSTHROUGH_PREFIXES.some((p) => pathname === p || pathname.startsWith(`${p}/`));
}

async function cacheSuccessfulNavigation(request: Request, response: Response): Promise<void> {
	if (!shouldCacheNavigationResponse(response)) return;
	const clone = response.clone();
	const cache = await caches.open(CACHE_NAME);
	await cache.put(request, clone);
}

self.addEventListener('install', (event) => {
	event.waitUntil(
		caches
			.open(CACHE_NAME)
			.then((cache) => precacheAppShell(cache, precache.eager, base))
			.then(() => self.skipWaiting()),
	);
});

self.addEventListener('activate', (event) => {
	// Root upgrades also retire caches created before mount-specific naming.
	event.waitUntil(
		caches
			.keys()
			.then(async (keys) => {
				const current = await caches.open(CACHE_NAME);
				const immutable = new Set(precache.immutable.map(path => new URL(path, self.registration.scope).href));
				await Promise.all(
					keys
						.filter((name) => {
							const legacyRootCache = base === '' && name.startsWith('garcon-');
							return legacyRootCache || (name.startsWith(CACHE_PREFIX) && name !== CACHE_NAME);
						})
						.map(async (name) => {
							await preserveCachedAssets(current, await caches.open(name), immutable);
							await caches.delete(name);
						}),
				);
			})
			.then(() => self.clients.claim()),
	);
});

self.addEventListener('fetch', (event) => {
	const url = new URL(event.request.url);

	// Never intercept API calls, WebSocket handshakes, or cross-origin requests.
	if (url.origin !== self.location.origin) return;
	const pathname = stripBasePath(url.pathname, base);
	if (pathname === null || isPassthrough(pathname)) return;

	// Non-GET requests (form POSTs, etc.) go straight to network.
	if (event.request.method !== 'GET') return;
	if (isManifestPath(pathname) || pathname === '/_app/version.json') return;

	// Navigation requests (HTML): network-first so the latest deploy is picked up,
	// falling back to the cached app shell for offline/flaky-network scenarios.
	if (event.request.mode === 'navigate') {
		const network = fetch(event.request);
		// Registers before the timeout settles so late responses can still populate the cache.
		event.waitUntil(
			network
				.then((response) => cacheSuccessfulNavigation(event.request, response))
				.catch(() => undefined),
		);
		event.respondWith(
			withNavigationTimeout(network).catch(() =>
				caches
					.open(CACHE_NAME)
					.then((cache) => cache.match(`${base}/`))
					.then((r) => r ?? Response.error()),
			),
		);
		return;
	}

	// Static assets: cache-first (they are fingerprinted by Vite).
	const asset = caches.open(CACHE_NAME).then(async (cache) => {
		const cached = await cache.match(event.request);
		return { cache, cached, response: cached ?? (await fetch(event.request)) };
	});
	event.waitUntil(
		asset
			.then(({ cache, cached, response }) => {
				if (!cached && response.ok) return cache.put(event.request, response.clone());
			})
			.catch(() => undefined),
	);
	event.respondWith(asset.then(({ response }) => response));
});
