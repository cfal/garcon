import { describe, expect, it } from 'vitest';
import { parseSharedMessages, projectSharedMessages } from '../shared-message-projection.js';

const VIEW = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const TOOL_ID = `garcon-script:${VIEW}`;

describe('shared message projection', () => {
	it('redacts executable script source, strips executor context and keeps script evidence unpaired', () => {
		const entries = parseSharedMessages([
			{
				type: 'garcon-script-tool-use',
				timestamp: '2025-01-02T03:04:59.000Z',
				toolId: TOOL_ID,
				source: { code: 'private()' },
				kind: 'ordinary',
			},
			{
				type: 'tool-result',
				timestamp: '2025-01-02T03:05:00.000Z',
				toolId: TOOL_ID,
				isError: true,
				content: {
					type: 'garcon-script-result',
					requestViewId: VIEW,
					requestOrdinal: 2,
					status: 'error',
					returnKind: 'silent',
					effectCount: 1,
					code: 'SYNTAX',
					executorId: 'remote-secret',
				},
			},
			{
				type: 'garcon-script-update',
				timestamp: '2025-01-02T03:05:01.000Z',
				toolId: TOOL_ID,
				updateId: 'update-1',
				kind: 'watch',
				status: 'unknown',
				count: 1,
				requestViewId: VIEW,
				requestOrdinal: 2,
			},
		], 0);

		const rendered = projectSharedMessages(entries, 0);

		expect(rendered.map(entry => entry.kind)).toEqual(['message', 'script-result', 'script-update']);
		expect(rendered[0]).toMatchObject({
			kind: 'message',
			message: { type: 'garcon-script-tool-use', source: { unavailable: 'redacted' } },
		});
		expect(rendered[1]).toMatchObject({
			kind: 'script-result',
			result: {
				type: 'garcon-script-result',
				requestViewId: VIEW,
				requestOrdinal: 2,
				status: 'error',
				returnKind: 'silent',
				effectCount: 1,
				code: 'SYNTAX',
			},
		});
		expect(rendered[0]).not.toHaveProperty('pairedTool');
		expect(rendered[1]).not.toHaveProperty('pairedTool');
		expect(JSON.stringify(rendered)).not.toContain('private()');
		expect(JSON.stringify(rendered)).not.toContain('remote-secret');
	});

	it('keeps safe source placeholders and safe result fields intact', () => {
		const entries = parseSharedMessages([
			{
				type: 'garcon-script-tool-use',
				timestamp: '2025-01-02T03:04:59.000Z',
				toolId: TOOL_ID,
				source: { unavailable: 'unavailable' },
				kind: 'ordinary',
			},
			{
				type: 'tool-result',
				timestamp: '2025-01-02T03:05:00.000Z',
				toolId: TOOL_ID,
				isError: false,
				content: {
					type: 'garcon-script-result',
					requestViewId: VIEW,
					requestOrdinal: 2,
					status: 'ok',
					returnKind: 'historical',
					effectCount: 0,
				},
			},
		], 0);

		const rendered = projectSharedMessages(entries, 0);

		expect(rendered[0]).toMatchObject({
			kind: 'message',
			message: { type: 'garcon-script-tool-use', source: { unavailable: 'unavailable' } },
		});
		expect(rendered[1]).toMatchObject({
			kind: 'script-result',
			result: { status: 'ok', returnKind: 'historical', effectCount: 0 },
		});
	});
});
