import { afterEach, describe, expect, it, vi } from 'vitest';
import { parsePrimaryWsServerMessage } from '$shared/ws-protocol';
import { normalizeEvent } from '../normalize';

describe('normalizeEvent', () => {
	afterEach(() => {
		vi.restoreAllMocks();
	});

	it('declines terminal messages without reporting them as unknown', () => {
		const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);

		expect(normalizeEvent({
			type: 'terminal-terminated',
			terminalId: 'terminal-1',
		})).toBeNull();
		expect(consoleError).not.toHaveBeenCalled();
	});

	it('rejects malformed terminal messages at the socket boundary', () => {
		const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);

		expect(parsePrimaryWsServerMessage({ type: 'terminal-terminated' })).toBeNull();
		expect(consoleError).not.toHaveBeenCalled();
	});
});
