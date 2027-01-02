import { expect, it } from 'vitest';
import type { ScriptEffect } from '$shared/chat-types';
import { effectLines, target } from '../script-effects.js';

const operations = [
	'archive_child_chat', 'archive_chat', 'unarchive_chat', 'rename_chat', 'fork_chat', 'pin_chat', 'unpin_chat',
	'set_chat_tags', 'answer_permission', 'answer_question', 'add_row', 'add_chat_row', 'reply_parent',
	'export_chat', 'export_handoff', 'set_preamble_data', 'delete_preamble_data',
	'create_text_snippet', 'create_script_snippet', 'update_snippet', 'create_schedule', 'update_schedule',
	'enable_schedule', 'disable_schedule', 'delete_schedule', 'create_saved_workflow', 'update_saved_workflow',
	'delete_saved_workflow', 'start_child_workflow', 'retry_child_workflow', 'stop_child_workflow', 'answer_child_workflow',
];

it('names every action for accepted, refused and uncertain receipts', () => {
	const chatId = '1785792000000000';
	for (const status of ['accepted', 'rejected', 'unknown', 'preamble-rejected'] as const) {
		const base = { status, callIndex: 0 };
		const actions: ScriptEffect[] = operations.map(operation => ({ ...base, kind: 'workspace', operation }));
		for (const kind of ['start_chat', 'start_child_chat', 'resume_chat', 'resume_child_chat',
			'stop_chat', 'stop_child_chat', 'delete_child_chat'] as const) {
			actions.push({ ...base, kind, chatId });
		}
		for (const name of ['create', 'update', 'claim', 'release', 'close', 'reopen', 'comment',
			'edit_comment', 'delete_comment', 'link', 'unlink']) {
			actions.push({ ...base, kind: 'ticket_write', operation: `tickets.${name}` });
		}
		for (const action of actions) {
			const [line] = effectLines(action);
			expect(line.text).not.toMatch(/_|tickets\.|Completed/);
			expect(Boolean(line.outcome)).toBe(status !== 'accepted');
		}
	}
	for (const status of ['delivered', 'queued', 'rejected', 'unknown'] as const) {
		const [line] = effectLines({ kind: 'send_message', status: 'partial', callIndex: 0, recipients: [{ status, chatId }] });
		expect(line.text).toContain(target);
		expect(line.text).not.toContain('send_message');
	}
});

it('resolves script data to snippets', () => {
	const base = { kind: 'workspace', status: 'accepted', targetId: 'id', callIndex: 0 } as const;
	for (const operation of ['set_preamble_data', 'delete_preamble_data']) {
		expect(effectLines({ ...base, operation })[0]).toMatchObject({ kind: 'snippet', id: 'id' });
	}
});

it('reports the outcome of an unfamiliar operation', () => {
	const base = { kind: 'workspace', operation: 'future_action', callIndex: 0 } as const;
	expect(effectLines({ ...base, status: 'unknown' })[0].text).toBe('Outcome unknown');
	expect(effectLines({ ...base, status: 'rejected' })[0].text).toBe('Rejected');
});

it('uses ticket status from the receipt and names requests without a receipt', () => {
	const base = { kind: 'ticket_write', operation: 'tickets.reopen', callIndex: 0 } as const;
	const receipt = { storeId: 'store', ticketId: 'G-12', status: 'in-progress', revision: 3, collectionRevision: 4 } as const;
	const [line] = effectLines({ ...base, status: 'accepted', receipt });
	expect(line.text.replace(target, line.id!)).toBe('Asked to reopen ticket G-12');
	expect(line.status).toBe('In progress');
	expect(effectLines({ ...base, status: 'rejected' })[0].text).toBe('Asked to reopen ticket');
	expect(effectLines({ ...base, operation: 'tickets.close', status: 'unknown' })[0].text).toBe('Set ticket to closed');
});

it('keeps the target of an unconfirmed deletion', () => {
	for (const [operation, kind] of [['delete_schedule', 'schedule'], ['delete_saved_workflow', 'workflow']]) {
		const base = { kind: 'workspace', operation, callIndex: 0, targetId: 'id' } as const;
		for (const status of ['unknown', 'rejected'] as const) {
			expect(effectLines({ ...base, status })[0]).toMatchObject({ kind, id: 'id' });
		}
		expect(effectLines({ ...base, status: 'accepted' })[0].kind).toBeUndefined();
	}
});
