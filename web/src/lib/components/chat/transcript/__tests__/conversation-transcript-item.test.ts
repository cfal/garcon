import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ChatDisplayRow } from '$lib/chat/transcript/active-transcript-state.svelte.js';
import type { PendingPermissionRequest } from '$lib/types/chat';
import {
	BashToolUseMessage,
	PermissionRequestMessage,
	ToolResultMessage,
	UserMessage,
} from '$shared/chat-types';
import ConversationTranscriptItemTestHost from './ConversationTranscriptItemTestHost.svelte';

const PERMISSION_TIMESTAMP = '2026-07-22T00:00:02.000Z';
const SCRIPT_VIEW = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const OTHER_SCRIPT_VIEW = '99999999-222b-49d2-ac39-1c91f9fb1174';

function orphanScriptResultRow(id: string, requestViewId: string): ChatDisplayRow {
	return {
		kind: 'message',
		id,
		ordinal: 20,
		message: new ToolResultMessage(
			PERMISSION_TIMESTAMP,
			`garcon-script:${requestViewId}`,
			{
				type: 'garcon-script-result',
				requestViewId,
				requestOrdinal: 4,
				status: 'ok',
				returnKind: 'value',
				effectCount: 0,
			},
			false,
		),
	};
}

function permissionRow(permissionOccurrenceId: string): ChatDisplayRow {
	return {
		kind: 'message',
		id: 'generation-1:2',
		ordinal: 2,
		message: new PermissionRequestMessage(
			PERMISSION_TIMESTAMP,
			permissionOccurrenceId,
			new BashToolUseMessage(PERMISSION_TIMESTAMP, 'tool-1', 'pwd'),
		),
	};
}

function pendingPermission(
	permissionOccurrenceId: string,
	withCapability: boolean,
): PendingPermissionRequest {
	return {
		chatId: 'chat-1',
		permissionOccurrenceId,
		requestedTool: new BashToolUseMessage(PERMISSION_TIMESTAMP, 'tool-1', 'pwd'),
		...(withCapability
			? {
					control: {
						serverInstanceId: 'server-1',
						chatId: 'chat-1',
						runId: 'run-1',
						permissionOccurrenceId,
					},
					transcript: { transcriptViewId: 'generation-1', afterOrdinal: 2 },
				}
			: {}),
	};
}

describe('ConversationTranscriptItem', () => {
	beforeEach(() => {
		localStorage.clear();
	});

	afterEach(() => {
		cleanup();
	});

	it('binds durable and pending row identities to rendered message roots', () => {
		const rows: ChatDisplayRow[] = [
			{
				kind: 'message',
				id: 'generation-1:1',
				ordinal: 1,
				message: new UserMessage('2026-07-22T00:00:00.000Z', 'Durable message'),
			},
			{
				kind: 'message',
				id: 'pending:request-1',
				message: new UserMessage('2026-07-22T00:00:01.000Z', 'Pending message'),
			},
		];

		const { container } = render(ConversationTranscriptItemTestHost, { rows });

		expect(
			Array.from(
				container.querySelectorAll<HTMLElement>('[data-chat-row-id]'),
				(row) => row.dataset.chatRowId,
			),
		).toEqual(['generation-1:1', 'pending:request-1']);
		expect(
			Array.from(
				container.querySelectorAll<HTMLElement>('[data-chat-anchor-id]'),
				(row) => row.dataset.chatAnchorId,
			),
		).toEqual(['generation-1:1']);
	});

	it('keeps historical permission occurrences non-actionable without an exact transient match', () => {
		render(ConversationTranscriptItemTestHost, {
			rows: [permissionRow('historical-incarnation')],
			pendingPermissionRequests: [
				pendingPermission('historical-incarnation', false),
				pendingPermission('different-incarnation', true),
			],
			onPermissionDecision: vi.fn(),
		});

		expect(screen.queryByRole('button', { name: /allow once/i })).toBeNull();
		expect(screen.queryByRole('button', { name: /^deny$/i })).toBeNull();
	});

	it('makes a durable permission occurrence actionable only through its transient capability', async () => {
		const onPermissionDecision = vi.fn();
		render(ConversationTranscriptItemTestHost, {
			rows: [permissionRow('active-incarnation')],
			pendingPermissionRequests: [pendingPermission('active-incarnation', true)],
			onPermissionDecision,
		});

		await fireEvent.click(screen.getByRole('button', { name: /allow once/i }));
		expect(onPermissionDecision).toHaveBeenCalledWith('active-incarnation', { allow: true });
	});

	it('shows an orphan script result request as unavailable when the rendered view differs', () => {
		render(ConversationTranscriptItemTestHost, {
			rows: [orphanScriptResultRow(`${OTHER_SCRIPT_VIEW}:20`, SCRIPT_VIEW)],
		});

		expect(screen.getByText('Script source unavailable')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Load request' })).toBeNull();
	});

	it('offers Load request for an orphan script result when the rendered view matches', () => {
		render(ConversationTranscriptItemTestHost, {
			rows: [orphanScriptResultRow(`${SCRIPT_VIEW}:20`, SCRIPT_VIEW)],
		});

		expect(screen.getByRole('button', { name: 'Load request' })).toBeTruthy();
		expect(screen.queryByText('Script source unavailable')).toBeNull();
	});
});
