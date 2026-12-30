import { isBrowserDataCurrent } from './browser-data-lifetime';

export function attachExitGuard(
	hasUnsavedWork: () => boolean,
	preserve: () => void = () => {},
): () => void {
	if (typeof window === 'undefined') return () => {};
	const pageHide = () => {
		if (isBrowserDataCurrent()) preserve();
	};
	const beforeUnload = (event: BeforeUnloadEvent) => {
		if (!isBrowserDataCurrent() || !hasUnsavedWork()) return;
		preserve();
		event.preventDefault();
		event.returnValue = '';
	};
	window.addEventListener('pagehide', pageHide);
	window.addEventListener('beforeunload', beforeUnload);
	return () => {
		window.removeEventListener('pagehide', pageHide);
		window.removeEventListener('beforeunload', beforeUnload);
	};
}
