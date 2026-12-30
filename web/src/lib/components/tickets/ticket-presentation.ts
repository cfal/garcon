import type { TicketActivity, TicketField, TicketPriority, TicketStatus } from '$shared/tickets';
import type { TicketDraftKind } from '$lib/tickets/drafts/ticket-draft-recovery.js';
import * as m from '$lib/paraglide/messages.js';
import { ticketHref } from '$lib/tickets/catalog/ticket-deep-link.js';
import { appPath } from '$lib/deployment/paths';

export function ticketStatusLabel(status: TicketStatus): string {
	return {
		open: m.tickets_open,
		'in-progress': m.tickets_in_progress,
		'in-review': m.tickets_in_review,
		closed: m.tickets_closed,
	}[status]();
}
export function ticketPriorityLabel(priority: TicketPriority): string {
	return [m.tickets_urgent, m.tickets_high, m.tickets_normal, m.tickets_low][priority]!();
}
export function ticketFieldLabel(field: TicketField): string {
	return {
		title: m.tickets_title_field,
		description: m.tickets_description,
		project: m.tickets_project,
		status: m.tickets_status,
		resolution: m.tickets_resolution,
		priority: m.tickets_priority,
		labels: m.tickets_labels,
		assignee: m.tickets_assignee,
		parentId: m.tickets_parent,
	}[field]();
}
export function ticketDraftKindLabel(kind: TicketDraftKind): string {
	return {
		create: m.tickets_new,
		fields: m.tickets_draft_kind_fields,
		comment: m.tickets_draft_kind_comment,
		'comment-edit': m.tickets_draft_kind_comment_edit,
		close: m.tickets_close,
		mutation: m.tickets_draft_kind_mutation,
	}[kind]();
}
export function ticketActivityLabel(action: TicketActivity['action']): string {
	return {
		created: m.tickets_actor_created,
		updated: m.tickets_actor_updated,
		claimed: m.tickets_actor_claimed,
		released: m.tickets_actor_released,
		closed: m.tickets_actor_closed,
		reopened: m.tickets_actor_reopened,
		'comment-added': m.tickets_actor_comment_added,
		'comment-edited': m.tickets_actor_comment_edited,
		'comment-removed': m.tickets_actor_comment_removed,
		linked: m.tickets_actor_linked,
		unlinked: m.tickets_actor_unlinked,
	}[action]();
}
export interface TicketChatSummary {
	readonly id: string;
	readonly title: string | null;
}

export function isTicketProjectPath(project: string): boolean {
	return /^(?:[/\\]|[a-zA-Z]:[/\\])/.test(project);
}

export function ticketDeepLink(ticketId: string): string {
	return new URL(appPath(ticketHref(ticketId)), window.location.origin).href;
}
