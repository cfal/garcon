import type { ChatSessionRecord } from '../src/lib/chat/sessions/chat-session-types.js';
import {
	buildSidebarChatOrderMap,
	buildSidebarChatListProjection,
	buildSidebarRowModel,
} from '../src/lib/sidebar/display/sidebar-row-model.js';
import { matchesChatFilter, parseChatSearch } from '../../contract/chat-filter-query.js';
import type {
	WorkflowRunOrigin,
	WorkflowSidebarResponse,
	WorkflowSidebarRun,
} from '../../contract/workflow-types.js';
import { type SidebarVirtualWorkflowRunRow } from '../src/lib/sidebar/display/sidebar-virtual-chat-list.js';
import {
	buildSidebarWorkflowRows,
	sidebarEntries,
} from '../src/lib/sidebar/display/sidebar-workflow-rows.js';

const SIZES = [200, 500, 2_000];
const SAMPLES = Number(process.env.GARCON_PROFILE_SAMPLES ?? 7);
const FIXTURE_SEED = Number(process.env.GARCON_PROFILE_SEED ?? 7_312_026);
const CURRENT_TIME = new Date('2026-09-06T12:00:00.000Z');
const ACTIVE_SEARCH = parseChatSearch('agent:claude tag:perf');
const WORKFLOW_CHAT_COUNT = 2_000;
const WORKFLOW_LIVE_RUNS = 256;
const WORKFLOW_TERMINAL_RUNS = 50;
const WORKFLOW_LINKS = 1_024;
const WORKFLOW_SCHEDULE_GROUPS = 3;
const WORKFLOW_SCHEDULE_GROUP_SIZE = 4;
const WORKFLOW_RECURRING_GROUPS = 2;
const WORKFLOW_RECURRING_GROUP_SIZE = 3;
const WORKFLOW_ROUTINE_RUNS =
	WORKFLOW_SCHEDULE_GROUPS * WORKFLOW_SCHEDULE_GROUP_SIZE +
	WORKFLOW_RECURRING_GROUPS * WORKFLOW_RECURRING_GROUP_SIZE;
const WORKFLOW_GROUPING_FIELDS = ['executor', 'project', 'activity', 'status'] as const;
let resultGuard = 0;

interface Metric {
	p50Ms: number;
	p95Ms: number;
	samplesMs: number[];
}

function percentile(values: readonly number[], ratio: number): number {
	const sorted = [...values].sort((left, right) => left - right);
	return sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * ratio))] ?? 0;
}

function randomGenerator(seed: number): () => number {
	let value = seed >>> 0;
	return () => {
		value += 0x6d2b79f5;
		let mixed = value;
		mixed = Math.imul(mixed ^ (mixed >>> 15), mixed | 1);
		mixed ^= mixed + Math.imul(mixed ^ (mixed >>> 7), mixed | 61);
		return ((mixed ^ (mixed >>> 14)) >>> 0) / 4_294_967_296;
	};
}

function fixture(size: number, nestedProjects: boolean): ChatSessionRecord[] {
	const random = randomGenerator(FIXTURE_SEED + size + Number(nestedProjects));
	const projectCount = Math.max(4, Math.floor(size / 10));
	return Array.from({ length: size }, (_, index) => {
		const project = index % projectCount;
		const projectVisit = Math.floor(index / projectCount);
		const projectPath = nestedProjects
			? project % 2 === 0
				? `/workspace/project-${Math.floor(project / 2)}`
				: `/workspace/project-${Math.floor(project / 2)}/package-${project}`
			: `/workspace/project-${project}`;
		const activityOffsetMinutes = Math.floor(random() * 60 * 24 * 30);
		const lastActivityAt = new Date(
			CURRENT_TIME.getTime() - activityOffsetMinutes * 60_000,
		).toISOString();
		const isPinned = index % 13 === 0;
		const isArchived = !isPinned && index % 11 === 0;
		return {
			id: `chat-${index}`,
			parentChatId: null,
			lineage: null,
			projectPath,
			effectiveProjectKey: projectPath,
			projectIdentityState: 'available',
			orderGroup: isPinned ? 'pinned' : isArchived ? 'archived' : 'normal',
			title: `Chat ${index} performance fixture`,
			agentId: projectVisit % 5 === 0 ? 'codex' : 'claude',
			model: projectVisit % 5 === 0 ? 'gpt-5' : 'sonnet',
			permissionMode: 'default',
			thinkingMode: 'low',
			agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
			createdAt: lastActivityAt,
			lastActivityAt,
			lastReadAt: index % 7 === 0 ? null : lastActivityAt,
			isPinned,
			isArchived,
			isProcessing: index % 17 === 0,
			processingPhase: index % 17 === 0 ? 'running' : null,
			activityStatus: null,
			canReloadFromNativeHistory: false,
			isUnread: index % 7 === 0,
			status: 'running',
			agentOwnershipEpoch: null,
			lastMessage: `Deterministic message ${index}`,
			tags: projectVisit % 3 === 0 ? ['perf'] : ['general'],
		};
	});
}

function profile(operation: () => number, iterations: number): Metric {
	operation();
	const samples = Array.from({ length: SAMPLES }, () => {
		Bun.gc(true);
		const startedAt = performance.now();
		for (let iteration = 0; iteration < iterations; iteration += 1) {
			resultGuard += operation();
		}
		return (performance.now() - startedAt) / iterations;
	});
	return {
		p50Ms: percentile(samples, 0.5),
		p95Ms: percentile(samples, 0.95),
		samplesMs: samples,
	};
}

function scenario(
	size: number,
	nestedProjects: boolean,
	activeSearch: boolean,
	shape: 'flat' | 'forest' | 'chain',
) {
	const chats = fixture(size, nestedProjects);
	const displayedChats = activeSearch
		? chats.filter((chat) => matchesChatFilter(chat, ACTIVE_SEARCH))
		: chats;

	if (shape !== 'flat') {
		chats.forEach((chat, index) => {
			if (index > 0 && (shape === 'chain' || index % 8 !== 0)) {
				chat.parentChatId = chats[shape === 'chain' ? index - 1 : index - (index % 8)].id;
			}
		});
	}
	const iterations = Math.max(3, Math.floor(10_000 / size));
	const projectionInput = {
		allChats: chats,
		matchingChatIds: activeSearch ? new Set(displayedChats.map((chat) => chat.id)) : undefined,
		groupingFields: (['executor', 'project', 'activity', 'status'] as const).map((field) => ({
			field,
			enabled: true,
		})),
		nestDelegatedChats: shape !== 'flat',
		currentTime: CURRENT_TIME,
		inactivityDuration: '3-days' as const,
		sortMode: 'recent' as const,
		pinnedInsertPosition: 'top' as const,
		groupNestedProjectPaths: nestedProjects,
	};
	const rowInput = { ...projectionInput, orders: buildSidebarChatOrderMap(chats) };
	const shared = buildSidebarChatListProjection(projectionInput);
	if (new Set(shared.rowModel.visibleChatIds).size !== shared.rowModel.visibleChatIds.length) {
		throw new Error('Projection duplicated a chat.');
	}

	return {
		size,
		nestedProjects,
		activeSearch,
		matchedChats: displayedChats.length,
		shape,
		rows: shared.rowModel.rows.length,
		iterations,
		filter: profile(
			() =>
				(activeSearch ? chats.filter((chat) => matchesChatFilter(chat, ACTIVE_SEARCH)) : chats)
					.length,
			iterations,
		),
		sharedProjection: profile(
			() => buildSidebarChatListProjection(projectionInput).rowModel.rows.length,
			iterations,
		),
		collapsedProjection: profile(
			() =>
				buildSidebarChatListProjection({
					...projectionInput,
					collapsedProjectKeys: new Set(
						chats.filter((chat) => !chat.parentChatId).map((chat) => 'delegation:' + chat.id),
					),
				}).rowModel.rows.length,
			iterations,
		),
		rowModel: profile(() => buildSidebarRowModel(rowInput).rows.length, iterations),
	};
}

type WorkflowFixtureKind = 'delegated-branch' | 'many-runs';

interface WorkflowFixture {
	readonly chats: ChatSessionRecord[];
	readonly snapshot: WorkflowSidebarResponse;
}

interface WorkflowLayoutMetrics {
	chatOnlyRows: number;
	collapsedRows: number;
	expandedRows: number;
	runRows: number;
	collapsibleRunRows: number;
	chatOnly: Metric;
	collapsed: Metric;
	expanded: Metric;
}

function workflowTimestamp(offsetMinutes: number): string {
	return new Date(CURRENT_TIME.getTime() - offsetMinutes * 60_000).toISOString();
}

function zeroWorkflowAttention() {
	return { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 };
}

function workflowChats(kind: WorkflowFixtureKind): ChatSessionRecord[] {
	const chats = fixture(WORKFLOW_CHAT_COUNT, false);
	if (kind === 'delegated-branch') {
		for (let index = 2; index < 768; index += 1) {
			chats[index].parentChatId = chats[1 + Math.floor((index - 2) / 3)].id;
		}
	} else {
		for (let index = 1; index < chats.length; index += 1) {
			if (index % 4 === 1) chats[index].parentChatId = chats[index - 1].id;
		}
	}
	return chats;
}

function liveWorkflowOrigin(index: number): WorkflowRunOrigin {
	switch (index % 4) {
		case 1:
			return {
				kind: 'schedule',
				scheduleId: `schedule-live-${index % 6}`,
				slotUtc: workflowTimestamp(120 + index),
			};
		default:
			return { kind: 'manual' };
	}
}

function liveWorkflowRun(index: number): WorkflowSidebarRun {
	const status: WorkflowSidebarRun['status'] = (
		['running', 'awaiting-decision', 'needs-attention'] as const
	)[index % 3];
	const attention = zeroWorkflowAttention();
	if (status === 'running') {
		attention.running = 1 + (index % 4);
		if (index % 7 === 0) attention.awaitingDecision = 1 + (index % 2);
		if (index % 11 === 0) attention.budgetLimited = 1;
		if (index % 13 === 0) attention.unknown = 1;
	} else if (status === 'awaiting-decision') {
		attention.running = 1;
		attention.awaitingDecision = 1 + (index % 3);
		if (index % 9 === 0) attention.failed = 1;
	} else if (index % 2 === 0) {
		attention.failed = 1 + (index % 2);
		if (index % 5 === 0) attention.budgetLimited = 1;
	} else {
		attention.unknown = 1;
		if (index % 5 === 0) attention.budgetLimited = 1;
	}
	return {
		projectPath: '/workspace/project-0',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isPinned: false,
		isArchived: false,
		runId: `run-live-${index}`,
		name: `Live workflow ${index}`,
		status,
		origin: liveWorkflowOrigin(index),
		...(index % 9 === 0 ? {} : { definitionId: `definition-${index % 12}` }),
		updatedAt: workflowTimestamp(Math.floor(index / 2) * 47),
		journalVersion: 1 + (index % 17),
		attention,
		hasUnresolvedAttempts: index % 6 === 0,
		links: [],
		linksTruncated: index % 23 === 0,
	};
}

function terminalWorkflowRun(index: number): WorkflowSidebarRun {
	const scheduleGroupRuns = WORKFLOW_SCHEDULE_GROUPS * WORKFLOW_SCHEDULE_GROUP_SIZE;
	if (index < scheduleGroupRuns) {
		const group = Math.floor(index / WORKFLOW_SCHEDULE_GROUP_SIZE);
		const member = index % WORKFLOW_SCHEDULE_GROUP_SIZE;
		return {
			projectPath: '/workspace/project-0',
			executorId: 'local',
			childChatIds: [],
			ownedChatIds: [],
			isPinned: false,
			isArchived: false,
			runId: `run-routine-schedule-${group}-${member}`,
			name: `Routine checks ${group}`,
			status: 'completed',
			origin: {
				kind: 'schedule',
				scheduleId: `schedule-routine-${group}`,
				slotUtc: workflowTimestamp(20_000 + index * 240),
			},
			definitionId: `definition-routine-${group}`,
			updatedAt: workflowTimestamp(20_000 + index * 73),
			journalVersion: 1 + (index % 11),
			attention: zeroWorkflowAttention(),
			hasUnresolvedAttempts: false,
			links: [],
			linksTruncated: false,
		};
	}
	const recurringRuns = WORKFLOW_RECURRING_GROUPS * WORKFLOW_RECURRING_GROUP_SIZE;
	if (index < scheduleGroupRuns + recurringRuns) {
		const local = index - scheduleGroupRuns;
		const group = Math.floor(local / WORKFLOW_RECURRING_GROUP_SIZE);
		const member = local % WORKFLOW_RECURRING_GROUP_SIZE;
		return {
			projectPath: '/workspace/project-0',
			executorId: 'local',
			childChatIds: [],
			ownedChatIds: [],
			isPinned: false,
			isArchived: false,
			runId: `run-routine-recurring-${group}-${member}`,
			name: `Recurring checks ${group}`,
			status: 'completed',
			origin: {
				kind: 'schedule',
				scheduleId: `schedule-recurring-${group}`,
				slotUtc: workflowTimestamp(24_000 + index * 240),
			},
			definitionId: `definition-recurring-${group}`,
			updatedAt: workflowTimestamp(24_000 + index * 73),
			journalVersion: 1 + (index % 11),
			attention: zeroWorkflowAttention(),
			hasUnresolvedAttempts: false,
			links: [],
			linksTruncated: false,
		};
	}
	const individualIndex = index - WORKFLOW_ROUTINE_RUNS;
	const variant = individualIndex % 8;
	const attention = zeroWorkflowAttention();
	let status: WorkflowSidebarRun['status'] = 'completed';
	let hasUnresolvedAttempts = false;
	let linksTruncated = false;
	switch (variant) {
		case 0:
			attention.failed = 1;
			break;
		case 1:
			status = 'failed';
			attention.failed = 1;
			hasUnresolvedAttempts = true;
			break;
		case 2:
			status = 'stopped';
			attention.unknown = 1;
			hasUnresolvedAttempts = true;
			break;
		case 3:
			status = 'abandoned';
			attention.budgetLimited = 1;
			break;
		case 4:
			hasUnresolvedAttempts = true;
			break;
		case 5:
			linksTruncated = true;
			break;
		default:
			break;
	}
	const origin: WorkflowRunOrigin =
		variant === 7
			? { kind: 'manual' }
			: {
					kind: 'schedule',
					scheduleId: `schedule-individual-${individualIndex}`,
					slotUtc: workflowTimestamp(30_000 + index * 60),
				};
	return {
		projectPath: '/workspace/project-0',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isPinned: false,
		isArchived: false,
		runId: `run-terminal-${individualIndex}`,
		name: `Terminal workflow ${individualIndex}`,
		status,
		origin,
		definitionId:
			variant === 6 ? 'definition-routine-0' : `definition-individual-${individualIndex}`,
		updatedAt: workflowTimestamp(28_000 + index * 73),
		journalVersion: 1 + (index % 11),
		attention,
		hasUnresolvedAttempts,
		links: [],
		linksTruncated,
	};
}

function buildWorkflowRuns(): WorkflowSidebarRun[] {
	const runs: WorkflowSidebarRun[] = [];
	for (let index = 0; index < WORKFLOW_LIVE_RUNS; index += 1) runs.push(liveWorkflowRun(index));
	for (let index = 0; index < WORKFLOW_TERMINAL_RUNS; index += 1) {
		runs.push(terminalWorkflowRun(index));
	}
	return runs;
}

function clearBranchAttention(
	chats: readonly ChatSessionRecord[],
	rootId: string,
	childrenByParent: ReadonlyMap<string, readonly string[]>,
): void {
	const byId = new Map(chats.map((chat) => [chat.id, chat]));
	const stack = [rootId];
	while (stack.length > 0) {
		const id = stack.pop();
		if (id === undefined) continue;
		const chat = byId.get(id);
		if (chat) {
			chat.isUnread = false;
			chat.isProcessing = false;
		}
		const children = childrenByParent.get(id);
		if (children) stack.push(...children);
	}
}

function attachWorkflowLinks(runs: WorkflowSidebarRun[], chats: ChatSessionRecord[]): void {
	const childrenByParent = new Map<string, string[]>();
	for (const chat of chats) {
		if (!chat.parentChatId) continue;
		const children = childrenByParent.get(chat.parentChatId);
		if (children) children.push(chat.id);
		else childrenByParent.set(chat.parentChatId, [chat.id]);
	}
	const normalRoots = chats.filter(
		(chat) =>
			chat.parentChatId === null &&
			chat.orderGroup === 'normal' &&
			!chat.isPinned &&
			!chat.isArchived &&
			chat.status !== 'draft',
	);
	const routineTargets = normalRoots.slice(-WORKFLOW_ROUTINE_RUNS);
	if (routineTargets.length < WORKFLOW_ROUTINE_RUNS) {
		throw new Error('Workflow fixture lacks routine link targets.');
	}
	for (const target of routineTargets) clearBranchAttention(chats, target.id, childrenByParent);
	const routineRunStart = WORKFLOW_LIVE_RUNS;
	const routineRunEnd = routineRunStart + WORKFLOW_ROUTINE_RUNS;
	for (let offset = 0; offset < WORKFLOW_ROUTINE_RUNS; offset += 1) {
		const run = runs[routineRunStart + offset];
		const target = routineTargets[offset];
		run.links.push({
			operationId: `op-${run.runId}-0`,
			attempt: 1,
			chatId: target.id,
			attemptCount: 1,
		});
	}
	const remainingTargets = normalRoots.slice(0, normalRoots.length - WORKFLOW_ROUTINE_RUNS);
	const linkCount = WORKFLOW_LINKS - WORKFLOW_ROUTINE_RUNS;
	if (remainingTargets.length < linkCount) {
		throw new Error('Workflow fixture lacks link targets.');
	}
	const remainingRuns = runs.filter(
		(_, index) => index < routineRunStart || index >= routineRunEnd,
	);
	let cursor = 0;
	for (let round = 0; round < 4 && cursor < linkCount; round += 1) {
		for (const run of remainingRuns) {
			if (cursor >= linkCount) break;
			const target = remainingTargets[cursor];
			const slot = run.links.length;
			run.links.push({
				operationId: `op-${run.runId}-${slot}`,
				attempt: 1 + (slot % 2),
				chatId: target.id,
				attemptCount: 1 + (slot % 3),
			});
			cursor += 1;
		}
	}
}

function buildWorkflowFixture(kind: WorkflowFixtureKind): WorkflowFixture {
	const chats = workflowChats(kind);
	const runs = buildWorkflowRuns();
	attachWorkflowLinks(runs, chats);
	const assigned = new Set<string>();
	for (const run of runs) {
		for (const link of run.links)
			if (!assigned.has(link.chatId)) {
				assigned.add(link.chatId);
				run.childChatIds.push(link.chatId);
				run.ownedChatIds.push(link.chatId);
			}
	}
	const orders = buildSidebarChatOrderMap(chats);
	orders.normal.push(...runs.map((run) => run.runId));
	return {
		chats,
		snapshot: {
			revision: 1,
			runs,
			runIds: runs.map((run) => run.runId),
			hasMoreTerminal: false,
			orders,
		},
	};
}
function workflowScenario(kind: WorkflowFixtureKind) {
	const { chats, snapshot } = buildWorkflowFixture(kind);
	const iterations = Math.max(2, Math.floor(4000 / chats.length));
	const collapsed = new Set(snapshot.runs.map((run) => 'delegation:' + run.runId));
	const expanded = new Set<string>();
	const layouts = [
		{ name: 'recent', groupingFields: [] },
		{ name: 'grouped', groupingFields: [...WORKFLOW_GROUPING_FIELDS] },
	];
	const layoutMetrics: Record<string, WorkflowLayoutMetrics> = {};
	for (const layout of layouts) {
		const projectionInput = {
			allChats: chats,
			orders: buildSidebarChatOrderMap(chats),
			groupingFields: layout.groupingFields.map((field) => ({ field, enabled: true })),
			nestDelegatedChats: true,
			separateArchivedBranches: true,
			currentTime: CURRENT_TIME,
			inactivityDuration: '3-days' as const,
			sortMode: 'recent' as const,
			pinnedInsertPosition: 'top' as const,
			groupNestedProjectPaths: false,
		};
		const buildCombined = (collapsedProjectKeys: ReadonlySet<string>) => {
			const { allChats } = sidebarEntries(chats, snapshot, '');
			return buildSidebarWorkflowRows(
				buildSidebarRowModel({
					...projectionInput,
					allChats,
					orders: buildSidebarChatOrderMap(allChats),
					collapsedProjectKeys,
				}),
				null,
			);
		};
		const chatOnlyModel = buildSidebarRowModel(projectionInput);
		const collapsedModel = buildCombined(collapsed);
		const expandedModel = buildCombined(expanded);
		const runRows = expandedModel.rows.filter(
			(row): row is SidebarVirtualWorkflowRunRow => row.type === 'workflow-run',
		);
		layoutMetrics[layout.name] = {
			chatOnlyRows: chatOnlyModel.rows.length,
			collapsedRows: collapsedModel.rows.length,
			expandedRows: expandedModel.rows.length,
			runRows: runRows.length,
			collapsibleRunRows: runRows.filter((row) => row.collapsible).length,
			chatOnly: profile(() => buildSidebarRowModel(projectionInput).rows.length, iterations),
			collapsed: profile(() => buildCombined(collapsed).rows.length, iterations),
			expanded: profile(() => buildCombined(expanded).rows.length, iterations),
		};
	}
	return {
		name: kind,
		chats: chats.length,
		runs: snapshot.runs.length,
		liveRuns: WORKFLOW_LIVE_RUNS,
		terminalRuns: WORKFLOW_TERMINAL_RUNS,
		links: snapshot.runs.reduce((sum, run) => sum + run.links.length, 0),
		iterations,
		layouts: layoutMetrics,
	};
}

const scenarios = SIZES.flatMap((size) =>
	[false, true].flatMap((nestedProjects) =>
		[false, true].flatMap((activeSearch) =>
			(['flat', 'forest', 'chain'] as const).map((shape) =>
				scenario(size, nestedProjects, activeSearch, shape),
			),
		),
	),
);

const workflowScenarios = (['delegated-branch', 'many-runs'] as const).map((kind) =>
	workflowScenario(kind),
);

console.log(
	JSON.stringify(
		{
			seed: FIXTURE_SEED,
			samples: SAMPLES,
			scenarios,
			workflowScenarios,
			resultGuard,
		},
		null,
		2,
	),
);
