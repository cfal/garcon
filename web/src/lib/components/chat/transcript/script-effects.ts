import type { ScriptEffect } from '$shared/chat-types';
import { ticketStatusLabel } from '$lib/components/tickets/ticket-presentation.js';
import { getLocale } from '$lib/paraglide/runtime.js';
import * as m from '$lib/paraglide/messages.js';

export const target = '\uFFFC';

type Destination = 'chat' | 'schedule' | 'snippet' | 'workflow' | 'run' | 'ticket';
type Action = [(input: { target: string }) => string, Destination?];

const operations: Record<string, Action | undefined> = {
	start_chat: [m.script_tool_start, 'chat'],
	start_child_chat: [m.script_tool_start, 'chat'],
	resume_chat: [m.script_tool_resume, 'chat'],
	resume_child_chat: [m.script_tool_resume, 'chat'],
	stop_chat: [m.script_tool_stop, 'chat'],
	stop_child_chat: [m.script_tool_stop, 'chat'],
	delete_child_chat: [m.script_tool_delete, 'chat'],
	archive_child_chat: [m.script_tool_archive_chat, 'chat'],
	archive_chat: [m.script_tool_archive_chat, 'chat'],
	unarchive_chat: [m.script_tool_unarchive_chat, 'chat'],
	fork_chat: [m.script_tool_fork, 'chat'],
	rename_chat: [m.script_tool_rename, 'chat'],
	pin_chat: [m.script_tool_pin, 'chat'],
	unpin_chat: [m.script_tool_unpin, 'chat'],
	set_chat_tags: [m.script_tool_tags, 'chat'],
	add_row: [() => m.script_tool_note()],
	add_chat_row: [m.script_tool_added_row, 'chat'],
	export_chat: [() => m.script_tool_export_chat()],
	export_handoff: [() => m.script_tool_export_chat()],
	reply_parent: [() => m.script_tool_reply()],
	answer_question: [m.script_tool_answer_chat, 'chat'],
	answer_permission: [m.script_tool_answer_chat, 'chat'],
	create_schedule: [m.script_tool_create_schedule, 'schedule'],
	update_schedule: [m.script_tool_update_schedule, 'schedule'],
	enable_schedule: [m.script_tool_enable_schedule, 'schedule'],
	disable_schedule: [m.script_tool_disable_schedule, 'schedule'],
	delete_schedule: [m.script_tool_delete_schedule, 'schedule'],
	create_text_snippet: [m.script_tool_create_snippet, 'snippet'],
	create_script_snippet: [m.script_tool_create_snippet, 'snippet'],
	update_snippet: [m.script_tool_snippet, 'snippet'],
	set_preamble_data: [m.script_tool_change_data, 'snippet'],
	delete_preamble_data: [m.script_tool_delete_data, 'snippet'],
	create_saved_workflow: [m.script_tool_create_workflow, 'workflow'],
	update_saved_workflow: [m.script_tool_update_workflow, 'workflow'],
	delete_saved_workflow: [m.script_tool_delete_workflow, 'workflow'],
	start_child_workflow: [m.script_tool_start_workflow, 'run'],
	stop_child_workflow: [m.script_tool_stop_workflow, 'run'],
	retry_child_workflow: [m.script_tool_retry_workflow, 'run'],
	answer_child_workflow: [m.script_tool_answer_workflow, 'run'],
	'tickets.create': [m.script_tool_create_ticket, 'ticket'],
	'tickets.close': [m.script_tool_close_ticket, 'ticket'],
	'tickets.reopen': [m.script_tool_reopen_ticket, 'ticket'],
	'tickets.comment': [m.script_tool_comment_ticket, 'ticket'],
};

export interface EffectLine {
	text: string;
	kind?: Destination;
	id?: string;
	outcome?: string;
	status?: string;
}

function outcomeLabel(status: ScriptEffect['status'] | 'delivered' | 'queued') {
	switch (status) {
		case 'rejected': return m.script_tool_rejected();
		case 'unknown': return m.script_tool_outcome_unknown();
		case 'preamble-rejected': return m.script_tool_preamble();
	}
}

export function effectLines(effect: ScriptEffect): EffectLine[] {
	if (effect.kind === 'send_message') {
		return effect.recipients.map(({ status, chatId }) => ({
			text: (status === 'queued' ? m.script_tool_queued_message : m.script_tool_message)({ target }), kind: 'chat', id: chatId, outcome: outcomeLabel(status),
		}));
	}
	const key = 'operation' in effect ? effect.operation : effect.kind;
	const action: Action | undefined = (key && Object.hasOwn(operations, key) ? operations[key] : undefined)
		?? (effect.kind === 'ticket_write' ? [m.script_tool_ticket, 'ticket'] : undefined);
	const outcome = outcomeLabel(effect.status);
	if (!action) return [{ text: outcome ?? m.script_tool_completed() }];
	const [label, kind] = action;
	const id = effect.kind === 'workspace' ? effect.runId ?? effect.targetId
		: effect.kind === 'ticket_write' ? effect.receipt?.ticketId : effect.chatId;
	const deleted = effect.status === 'accepted' && (key === 'delete_schedule' || key === 'delete_saved_workflow');
	const status = effect.kind === 'ticket_write' && effect.receipt && key === 'tickets.reopen'
		? ticketStatusLabel(effect.receipt.status) : undefined;
	const text = id ? label({ target }) : label({ target: '' }).replaceAll('  ', getLocale().startsWith('zh') ? '' : ' ').trim();
	return [{ text, kind: deleted ? undefined : kind, id, outcome, status }];
}
