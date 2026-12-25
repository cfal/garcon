import { afterEach, describe, expect, it, vi } from 'vitest';
import { parsePrimaryWsServerMessage } from '$shared/ws-protocol';
import { isTerminalMessage } from '../normalize';

describe('isTerminalMessage', () => {
	afterEach(() => {
		vi.restoreAllMocks();
	});

	it('identifies terminal messages without reporting them as unknown', () => {
		const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);

		expect(isTerminalMessage({
			type: 'terminal-terminated',
			terminalId: 'terminal-1',
		})).toBe(true);
		expect(consoleError).not.toHaveBeenCalled();
	});

	it('rejects malformed terminal messages at the socket boundary', () => {
		const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);

		expect(parsePrimaryWsServerMessage({ type: 'terminal-terminated' })).toBeNull();
		expect(consoleError).not.toHaveBeenCalled();
	});
});
