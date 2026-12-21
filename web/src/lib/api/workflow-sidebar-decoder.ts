import type {
	SidebarAttemptLink,
	WorkflowSidebarAttention,
	WorkflowSidebarResponse,
	WorkflowSidebarRun,
} from '$shared/workflow-types';
import { WorkflowDecodeError } from './workflow-decode-error.js';
import {
	canonicalTimestamp,
	flag,
	list,
	liveChatId,
	nonNegativeInteger,
	positiveU32,
	record,
	rejectUnknownKeys,
	runOrigin,
	runStatus,
	text,
	u32,
} from './workflow-decode-fields.js';

const SIDEBAR_MAX_LINKS_PER_RUN = 32;
const SIDEBAR_MAX_LINKS = 1024;
const SIDEBAR_RESPONSE_KEYS = ['revision', 'runs', 'runIds', 'orders', 'hasMoreTerminal'] as const;
const SIDEBAR_RUN_KEYS = [
	'projectPath',
	'executorId',
	'isArchived',
	'isPinned',
	'childChatIds',
	'ownedChatIds',
	'runId',
	'name',
	'status',
	'origin',
	'definitionId',
	'updatedAt',
	'journalVersion',
	'attention',
	'hasUnresolvedAttempts',
	'links',
	'linksTruncated',
] as const;
const SIDEBAR_ATTENTION_KEYS = [
	'running',
	'awaitingDecision',
	'failed',
	'unknown',
	'budgetLimited',
] as const;
const SIDEBAR_LINK_KEYS = ['operationId', 'attempt', 'chatId', 'attemptCount', 'active'] as const;

function sidebarLink(value: unknown, path: string): SidebarAttemptLink {
	const source = record(value, path);
	rejectUnknownKeys(source, path, SIDEBAR_LINK_KEYS);
	return {
		...(source.active === undefined ? {} : { active: flag(source.active, `${path}.active`) }),
		operationId: text(source.operationId, `${path}.operationId`),
		attempt: positiveU32(source.attempt, `${path}.attempt`),
		chatId: liveChatId(source.chatId, `${path}.chatId`),
		attemptCount: positiveU32(source.attemptCount, `${path}.attemptCount`),
	};
}

function sidebarAttention(value: unknown, path: string): WorkflowSidebarAttention {
	const source = record(value, path);
	rejectUnknownKeys(source, path, SIDEBAR_ATTENTION_KEYS);
	return {
		running: u32(source.running, `${path}.running`),
		awaitingDecision: u32(source.awaitingDecision, `${path}.awaitingDecision`),
		failed: u32(source.failed, `${path}.failed`),
		unknown: u32(source.unknown, `${path}.unknown`),
		budgetLimited: u32(source.budgetLimited, `${path}.budgetLimited`),
	};
}

function uniqueIds(value: unknown, path: string): string[] {
	const ids = list(value, path, liveChatId);
	if (new Set(ids).size !== ids.length) throw new WorkflowDecodeError(path);
	return ids;
}

function sidebarRun(value: unknown, path: string): WorkflowSidebarRun {
	const source = record(value, path);
	rejectUnknownKeys(source, path, SIDEBAR_RUN_KEYS);
	if (Array.isArray(source.links) && source.links.length > SIDEBAR_MAX_LINKS_PER_RUN) {
		throw new WorkflowDecodeError(`${path}.links`);
	}
	const links = list(source.links, `${path}.links`, sidebarLink);
	const chatIds = new Set<string>();
	const attempts = new Map<string, Set<number>>();
	links.forEach((link, index) => {
		const linkPath = `${path}.links[${index}]`;
		if (chatIds.has(link.chatId)) throw new WorkflowDecodeError(`${linkPath}.chatId`);
		chatIds.add(link.chatId);
		const operationAttempts = attempts.get(link.operationId) ?? new Set<number>();
		if (operationAttempts.has(link.attempt)) throw new WorkflowDecodeError(`${linkPath}.attempt`);
		operationAttempts.add(link.attempt);
		attempts.set(link.operationId, operationAttempts);
	});
	const childChatIds = uniqueIds(source.childChatIds, `${path}.childChatIds`);
	const ownedChatIds = uniqueIds(source.ownedChatIds, `${path}.ownedChatIds`);
	const owned = new Set(ownedChatIds);
	if (childChatIds.some((id) => !owned.has(id))) {
		throw new WorkflowDecodeError(`${path}.ownedChatIds`);
	}
	const definitionId =
		source.definitionId === undefined
			? undefined
			: text(source.definitionId, `${path}.definitionId`);
	return {
		projectPath: text(source.projectPath, `${path}.projectPath`),
		executorId: text(source.executorId, `${path}.executorId`),
		isArchived: flag(source.isArchived, `${path}.isArchived`),
		isPinned: flag(source.isPinned, `${path}.isPinned`),
		childChatIds,
		ownedChatIds,
		runId: text(source.runId, `${path}.runId`),
		name: text(source.name, `${path}.name`),
		status: runStatus(source.status, `${path}.status`),
		origin: runOrigin(source.origin, `${path}.origin`),
		...(definitionId === undefined ? {} : { definitionId }),
		updatedAt: canonicalTimestamp(source.updatedAt, `${path}.updatedAt`),
		journalVersion: nonNegativeInteger(source.journalVersion, `${path}.journalVersion`),
		attention: sidebarAttention(source.attention, `${path}.attention`),
		hasUnresolvedAttempts: flag(source.hasUnresolvedAttempts, `${path}.hasUnresolvedAttempts`),
		links,
		linksTruncated: flag(source.linksTruncated, `${path}.linksTruncated`),
	};
}

export function decodeSidebarResponse(value: unknown): WorkflowSidebarResponse {
	const source = record(value, 'sidebar');
	rejectUnknownKeys(source, 'sidebar', SIDEBAR_RESPONSE_KEYS);
	const runIds = new Set<string>();
	let linkCount = 0;
	const runs = list(source.runs, 'sidebar.runs', (raw, path) => {
		const decoded = sidebarRun(raw, path);
		if (runIds.has(decoded.runId)) throw new WorkflowDecodeError(`${path}.runId`);
		runIds.add(decoded.runId);
		linkCount += decoded.links.length;
		if (linkCount > SIDEBAR_MAX_LINKS) throw new WorkflowDecodeError(`${path}.links`);
		return decoded;
	});
	const orders = record(source.orders, 'sidebar.orders');
	rejectUnknownKeys(orders, 'sidebar.orders', ['pinned', 'normal', 'archived']);
	return {
		orders: {
			pinned: list(orders.pinned, 'sidebar.orders.pinned', liveChatId),
			normal: list(orders.normal, 'sidebar.orders.normal', liveChatId),
			archived: list(orders.archived, 'sidebar.orders.archived', liveChatId),
		},
		revision: nonNegativeInteger(source.revision, 'sidebar.revision'),
		runs,
		...(source.runIds === undefined ? {} : { runIds: uniqueIds(source.runIds, 'sidebar.runIds') }),
		hasMoreTerminal: flag(source.hasMoreTerminal, 'sidebar.hasMoreTerminal'),
	};
}
