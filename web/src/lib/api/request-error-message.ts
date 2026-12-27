import * as m from '$lib/paraglide/messages.js';

export function formatRequestErrorMessage(error: unknown, fallback?: string): string {
	if (error instanceof DOMException) {
		if (error.name === 'TimeoutError') return m.common_request_timed_out();
		if (error.name === 'NetworkError') return m.common_connection_interrupted();
	}
	if (error instanceof Error && error.message) return error.message;
	return fallback ?? String(error);
}
