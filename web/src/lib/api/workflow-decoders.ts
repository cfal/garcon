import {
	PERMISSION_MODE_VALUES,
	THINKING_MODE_VALUES,
	type PermissionMode,
	type ThinkingMode,
} from '$shared/chat-modes';
import type { JsonObject, JsonValue } from '$shared/json';
import { CHAT_SEARCH_RESULT_MODES, parseChatSearchResponse } from '$shared/chat-search';
import { parseChatMessage } from '$shared/chat-types';
import { parseTicketMutationReceipt } from '$shared/garcon-ticket-result';
import { isMinuteAlignedIso } from '$shared/scheduled-prompts';
import { parseTicketDetail, parseTicketHistoryPage, parseTicketPage } from '$shared/ticket-responses';
import type { PullRequestTriggerConfig, PullRequestTriggerPreviewResponse, PullRequestTriggerResponse, PullRequestWorkflowPostResponse } from '$shared/pull-request-trigger';
import type { GhActorIdentity } from '$shared/gh';
import { SCRIPT_PERMISSION_KEYS, type ScriptPermissions } from '$shared/script-permissions';
import { isWorkflowSemanticsVersion } from '$lib/workflows/source/workflow-semantics.js';
import { isSimulatedWorkflowChatId } from '$lib/workflows/simulation/workflow-simulated-chat-address.js';
import { liveWorkflowChatId } from '$lib/workflows/trace/workflow-live-chat-id.js';
import type {
	WorkflowCaptureResponse,
	WorkflowCapturedFile,
} from '$shared/workflow-capture';
import type {
	WorkflowAction,
	WorkflowActionKind,
	WorkflowBundle,
	WorkflowBundleResponse,
	WorkflowCause,
	WorkflowChoice,
	WorkflowDefinition,
	WorkflowDefinitionResponse,
	WorkflowDefinitionsResponse,
	WorkflowDiagnostic,
	WorkflowFieldType,
	WorkflowObservationKind,
	WorkflowOperationKind,
	WorkflowRunOrigin,
	WorkflowRunOriginKind,
	WorkflowOperationStatus,
	WorkflowPendingFixture,
	WorkflowPreviewAction,
	WorkflowPreviewResponse,
	WorkflowProgram,
	WorkflowRun,
	WorkflowRunAdditions,
	WorkflowRunOutstanding,
	WorkflowRunDetail,
	WorkflowRunResponse,
	WorkflowRunStatus,
	WorkflowRunsResponse,
	WorkflowSchema,
	WorkflowSettings,
	WorkflowSimulateResponse,
	WorkflowSourceRef,
	WorkflowTraceOperation,
	WorkflowValidateResponse,
	WorkflowWorkspaceResult,
} from '$shared/workflow-types';

export class WorkflowDecodeError extends Error {
	constructor(path: string) {
		super(`Invalid workflow response at ${path}`);
		this.name = 'WorkflowDecodeError';
	}
}

type Decoder<T> = (value: unknown, path: string) => T;

function record(value: unknown, path: string): Record<string, unknown> {
	if (typeof value !== 'object' || value === null || Array.isArray(value)) {
		throw new WorkflowDecodeError(path);
	}
	return value as Record<string, unknown>;
}

function text(value: unknown, path: string): string {
	if (typeof value !== 'string') throw new WorkflowDecodeError(path);
	return value;
}

function integer(value: unknown, path: string): number {
	if (typeof value !== 'number' || !Number.isSafeInteger(value)) throw new WorkflowDecodeError(path);
	return value;
}

function flag(value: unknown, path: string): boolean {
	if (typeof value !== 'boolean') throw new WorkflowDecodeError(path);
	return value;
}

function list<T>(value: unknown, path: string, item: Decoder<T>): T[] {
	if (!Array.isArray(value)) throw new WorkflowDecodeError(path);
	return value.map((entry, index) => item(entry, `${path}[${index}]`));
}

function optional<T>(value: unknown, path: string, decode: Decoder<T>): T | undefined {
	return value === undefined || value === null ? undefined : decode(value, path);
}

function oneOf<T extends string>(values: readonly T[]): Decoder<T> {
	return (value, path) => {
		if (typeof value !== 'string' || !values.includes(value as T)) {
			throw new WorkflowDecodeError(path);
		}
		return value as T;
	};
}

function jsonValue(value: unknown, path: string): JsonValue {
	if (value === null || typeof value === 'string' || typeof value === 'boolean') return value;
	if (typeof value === 'number') {
		if (!Number.isFinite(value)) throw new WorkflowDecodeError(path);
		return value;
	}
	if (Array.isArray(value)) return value.map((entry, index) => jsonValue(entry, `${path}[${index}]`));
	return jsonObject(value, path);
}

function jsonObject(value: unknown, path: string): JsonObject {
	const source = record(value, path);
	const result: Record<string, JsonValue> = {};
	for (const [key, entry] of Object.entries(source)) {
		result[key] = jsonValue(entry, `${path}.${key}`);
	}
	return result;
}

function stringRecord(value: unknown, path: string): Record<string, string> {
	const source = record(value, path);
	const result: Record<string, string> = {};
	for (const [key, entry] of Object.entries(source)) result[key] = text(entry, `${path}.${key}`);
	return result;
}

const fieldType = oneOf<WorkflowFieldType>(['text', 'number', 'boolean', 'json']);
const permissionMode = oneOf<PermissionMode>(PERMISSION_MODE_VALUES);
const thinkingMode = oneOf<ThinkingMode>(THINKING_MODE_VALUES);
const actionKind = oneOf<WorkflowActionKind>(['agent', 'shell', 'user_decision']);
const operationKind = oneOf<WorkflowOperationKind>(['agent', 'shell', 'user_decision', 'fork', 'start-agent', 'timer', 'workspace']);
const operationStatus = oneOf<WorkflowOperationStatus>([
	'pending',
	'running',
	'completed',
	'failed',
	'unknown',
	'stopped',
	'budget-limited',
]);
const runStatus = oneOf<WorkflowRunStatus>([
	'running',
	'awaiting-decision',
	'needs-attention',
	'completed',
	'failed',
	'stopped',
	'abandoned',
]);
const simulationStatus = oneOf<WorkflowSimulateResponse['status']>([
	'awaiting-fixture',
	'completed',
	'failed',
	'unknown',
	'budget-limited',
	'invalid',
	'error',
	'cancelled',
	'stopped',
]);
const observationKind = oneOf<WorkflowObservationKind>([
	'agent',
	'agent-started',
	'shell',
	'decision',
	'signal',
	'close',
	'timer-fired',
	'workspace',
	'failure',
	'unknown',
	'stopped',
]);

function schema(value: unknown, path: string): WorkflowSchema {
	const source = record(value, path);
	const result: WorkflowSchema = {};
	for (const [key, entry] of Object.entries(source)) result[key] = fieldType(entry, `${path}.${key}`);
	return result;
}

function choice(value: unknown, path: string): WorkflowChoice {
	const source = record(value, path);
	return { id: text(source.id, `${path}.id`), fields: schema(source.fields ?? {}, `${path}.fields`) };
}

function sourceRef(value: unknown, path: string): WorkflowSourceRef {
	const source = record(value, path);
	const range = optional(source.range, `${path}.range`, (raw, rangePath) => {
		const bounds = record(raw, rangePath);
		return {
			start: integer(bounds.start, `${rangePath}.start`),
			end: integer(bounds.end, `${rangePath}.end`),
		};
	});
	return {
		bundleDigest: text(source.bundleDigest, `${path}.bundleDigest`),
		relativeFile: text(source.relativeFile, `${path}.relativeFile`),
		line: integer(source.line, `${path}.line`),
		...(range ? { range } : {}),
	};
}

function diagnostic(value: unknown, path: string): WorkflowDiagnostic {
	const source = record(value, path);
	const ref = optional(source.source, `${path}.source`, sourceRef);
	return {
		severity: oneOf<WorkflowDiagnostic['severity']>(['error', 'warning'])(
			source.severity,
			`${path}.severity`,
		),
		code: text(source.code, `${path}.code`),
		message: text(source.message, `${path}.message`),
		...(ref ? { source: ref } : {}),
	};
}

const SETTINGS_TEXT_KEYS = [
	'executorId',
	'projectPath',
	'agentId',
	'model',
	'apiProviderId',
	'modelEndpointId',
] as const;

function settings(value: unknown, path: string): WorkflowSettings {
	const source = record(value ?? {}, path);
	const result: WorkflowSettings = {};
	for (const key of SETTINGS_TEXT_KEYS) {
		const entry = optional(source[key], `${path}.${key}`, text);
		if (entry !== undefined) result[key] = entry;
	}
	const permission = optional(source.permissionMode, `${path}.permissionMode`, permissionMode);
	if (permission !== undefined) result.permissionMode = permission;
	const thinking = optional(source.thinkingMode, `${path}.thinkingMode`, thinkingMode);
	if (thinking !== undefined) result.thinkingMode = thinking;
	const permissions = optional(source.scriptPermissions, `${path}.scriptPermissions`, scriptPermissions);
	if (permissions !== undefined) result.scriptPermissions = permissions;
	return result;
}

function scriptPermissions(value: unknown, path: string): ScriptPermissions {
	const source = record(value, path);
	const mode = oneOf(['global', 'off', 'bypass', 'custom'] as const)(source.mode, `${path}.mode`);
	if (mode !== 'custom') {
		if (source.rules !== undefined) throw new WorkflowDecodeError(`${path}.rules`);
		return { mode };
	}
	if (source.rules === undefined) return { mode };
	const rules = Object.fromEntries(Object.entries(record(source.rules, `${path}.rules`)).map(([key, value]) => {
		const rulePath = `${path}.rules.${key}`;
		return [oneOf(SCRIPT_PERMISSION_KEYS)(key, rulePath), oneOf(['global', 'allow', 'ask', 'deny'] as const)(value, rulePath)];
	}));
	return { mode, rules };
}

function action(value: unknown, path: string): WorkflowAction {
	const source = record(value, path);
	const signals: Record<string, WorkflowSchema> = {};
	for (const [key, entry] of Object.entries(record(source.signals ?? {}, `${path}.signals`))) {
		signals[key] = schema(entry, `${path}.signals.${key}`);
	}
	const prompt = optional(source.prompt, `${path}.prompt`, text);
	const script = optional(source.script, `${path}.script`, text);
	const ref = optional(source.source, `${path}.source`, sourceRef);
	return {
		id: text(source.id, `${path}.id`),
		kind: actionKind(source.kind, `${path}.kind`),
		...(prompt !== undefined ? { prompt } : {}),
		...(script !== undefined ? { script } : {}),
		settings: settings(source.settings, `${path}.settings`),
		choices: list(source.choices ?? [], `${path}.choices`, choice),
		forkSources: list(source.forkSources ?? [], `${path}.forkSources`, text),
		signals,
		...(ref ? { source: ref } : {}),
	};
}

function program(value: unknown, path: string): WorkflowProgram {
	const source = record(value, path);
	return {
		name: text(source.name, `${path}.name`),
		inputs: schema(source.inputs ?? {}, `${path}.inputs`),
		actions: list(source.actions, `${path}.actions`, action),
	};
}

function cause(value: unknown, path: string): WorkflowCause {
	const source = record(value, path);
	switch (source.kind) {
		case 'entry':
			return { kind: 'entry' };
		case 'completion':
			return { kind: 'completion', operationId: text(source.operationId, `${path}.operationId`) };
		case 'choice':
			return {
				kind: 'choice',
				operationId: text(source.operationId, `${path}.operationId`),
				choiceId: text(source.choiceId, `${path}.choiceId`),
			};
		case 'signal':
			return {
				kind: 'signal',
				operationId: text(source.operationId, `${path}.operationId`),
				occurrenceId: text(source.occurrenceId, `${path}.occurrenceId`),
				signalId: text(source.signalId, `${path}.signalId`),
				itemKey: text(source.itemKey, `${path}.itemKey`),
			};
		case 'join':
			return {
				kind: 'join',
				groupId: text(source.groupId, `${path}.groupId`),
				memberRefs: list(source.memberRefs, `${path}.memberRefs`, text),
			};
		default:
			throw new WorkflowDecodeError(`${path}.kind`);
	}
}

function traceOperation(value: unknown, path: string, chatIdDecoder: Decoder<string>): WorkflowTraceOperation {
	const source = record(value, path);
	const forkFrom = optional(source.forkFrom, `${path}.forkFrom`, text);
	const ref = optional(source.source, `${path}.source`, sourceRef);
	const result = source.result === undefined ? undefined : jsonValue(source.result, `${path}.result`);
	return {
		id: text(source.id, `${path}.id`),
		kind: operationKind(source.kind, `${path}.kind`),
		branchPath: list(source.branchPath, `${path}.branchPath`, text),
		actionId: text(source.actionId, `${path}.actionId`),
		occurrence: integer(source.occurrence, `${path}.occurrence`),
		status: operationStatus(source.status, `${path}.status`),
		data: jsonObject(source.data ?? {}, `${path}.data`),
		...(result !== undefined ? { result } : {}),
		attempts: list(source.attempts ?? [], `${path}.attempts`, (raw, attemptPath) => {
			const attempt = record(raw, attemptPath);
			const chatId = optional(attempt.chatId, `${attemptPath}.chatId`, chatIdDecoder);
			const reason = optional(attempt.reason, `${attemptPath}.reason`, text);
			const outstandingUnknown =
				attempt.outstandingUnknown === undefined
					? undefined
					: flag(attempt.outstandingUnknown, `${attemptPath}.outstandingUnknown`);
			return {
				number: integer(attempt.number, `${attemptPath}.number`),
				status: operationStatus(attempt.status, `${attemptPath}.status`),
				...(chatId ? { chatId } : {}),
				...(reason ? { reason } : {}),
				...(outstandingUnknown === undefined ? {} : { outstandingUnknown }),
			};
		}),
		causes: list(source.causes ?? [], `${path}.causes`, cause),
		...(forkFrom ? { forkFrom } : {}),
		...(ref ? { source: ref } : {}),
	};
}

function liveChatId(value: unknown, path: string): string {
	const id = liveWorkflowChatId(value);
	if (!id) throw new WorkflowDecodeError(path);
	return id;
}

function simulationChatId(value: unknown, path: string): string {
	return isSimulatedWorkflowChatId(value) ? value : liveChatId(value, path);
}

function pendingFixture(value: unknown, path: string): WorkflowPendingFixture {
	const source = record(value, path);
	return {
		operationId: text(source.operationId, `${path}.operationId`),
		branchPath: list(source.branchPath, `${path}.branchPath`, text),
		actionId: text(source.actionId, `${path}.actionId`),
		occurrence: integer(source.occurrence, `${path}.occurrence`),
		kind: operationKind(source.kind, `${path}.kind`),
		choices: list(source.choices ?? [], `${path}.choices`, choice),
		accepts: list(source.accepts ?? [], `${path}.accepts`, observationKind),
	};
}

function bundle(value: unknown, path: string): WorkflowBundle {
	const source = record(value, path);
	const { semanticsVersion } = source;
	if (semanticsVersion !== undefined && !isWorkflowSemanticsVersion(semanticsVersion)) {
		throw new WorkflowDecodeError(`${path}.semanticsVersion`);
	}
	return {
		entry: text(source.entry, `${path}.entry`),
		files: stringRecord(source.files, `${path}.files`),
		...(semanticsVersion === undefined ? {} : { semanticsVersion }),
	};
}

export function decodeWorkflowWorkspaceResult(value: unknown, path = 'workspace.result'): WorkflowWorkspaceResult {
	return workspaceResult(value, path, liveChatId);
}

export function decodeWorkflowWorkspaceFixtureResult(value: unknown): WorkflowWorkspaceResult {
	return workspaceResult(value, 'workspace.result', simulationChatId);
}

function workspaceResult(value: unknown, path: string, targetChatId: Decoder<string>): WorkflowWorkspaceResult {
	const source = record(value, path);
	const kind = oneOf(['listChats', 'captureCheckpoint', 'searchTranscripts', 'readChat', 'sendMessage', 'resumeAgent', 'stopAgent', 'ticketRead', 'ticketWrite', 'schedulePrompt'] as const)(source.kind, `${path}.kind`);
	if (kind === 'schedulePrompt') {
		const chatId = targetChatId(source.chatId, `${path}.chatId`);
		const outcome = scheduleOutcome(source.outcome, `${path}.outcome`);
		return { kind, chatId, outcome };
	}
	if (kind === 'ticketWrite') {
		return { kind, receipt: ticketProjection(parseTicketMutationReceipt, source.receipt, `${path}.receipt`) };
	}
	if (kind === 'ticketRead') {
		const replyPath = `${path}.reply`;
		const reply = record(source.reply, replyPath);
		const replyKind = oneOf(['list', 'read', 'history'] as const)(reply.kind, `${replyPath}.kind`);
		const dataPath = `${replyPath}.data`;
		switch (replyKind) {
			case 'list': return { kind, reply: { kind: replyKind, data: ticketProjection(parseTicketPage, reply.data, dataPath) } };
			case 'read': return { kind, reply: { kind: replyKind, data: ticketProjection(parseTicketDetail, reply.data, dataPath) } };
			case 'history': return { kind, reply: { kind: replyKind, data: ticketProjection(parseTicketHistoryPage, reply.data, dataPath) } };
		}
	}
	if (kind === 'resumeAgent' || kind === 'stopAgent') {
		const chatId = targetChatId(source.chatId, `${path}.chatId`);
		const turnId = optional(source.turnId, `${path}.turnId`, text);
		const target = { chatId, ...(turnId === undefined ? {} : { turnId }) };
		return kind === 'resumeAgent'
			? { kind, ...target, uncertain: flag(source.uncertain, `${path}.uncertain`) }
			: { kind, ...target, outcome: oneOf(['not-current', 'already-idle', 'interrupt-requested', 'failed'] as const)(source.outcome, `${path}.outcome`) };
	}
	if (kind === 'sendMessage') {
		const status = oneOf(['delivered', 'queued', 'rejected', 'unknown'] as const);
		return { kind, recipients: list(source.recipients, `${path}.recipients`, (value, itemPath) => {
			const entry = record(value, itemPath);
			const reason = optional(entry.reason, `${itemPath}.reason`, text);
			return {
				chatId: targetChatId(entry.chatId, `${itemPath}.chatId`), status: status(entry.status, `${itemPath}.status`),
				...(reason === undefined ? {} : { reason }),
			};
		}) };
	}
	if (kind === 'captureCheckpoint') {
		return { kind, chatId: targetChatId(source.chatId, `${path}.chatId`), checkpointId: text(source.checkpointId, `${path}.checkpointId`) };
	}
	if (kind === 'searchTranscripts') {
		const body = record(source.page, `${path}.page`);
		const cursor = record(body.page, `${path}.page.page`);
		return { kind, page: parseChatSearchResponse({
			query: text(body.query, `${path}.page.query`),
			mode: oneOf(CHAT_SEARCH_RESULT_MODES)(body.mode, `${path}.page.mode`),
			snippetLimit: integer(body.snippetLimit, `${path}.page.snippetLimit`),
			offset: integer(cursor.offset, `${path}.page.page.offset`),
			limit: integer(cursor.limit, `${path}.page.page.limit`),
		}, body) };
	}
	if (kind === 'readChat') {
		const location = `${path}.window`;
		const window = record(source.window, location);
		return { kind, window: {
			chatId: targetChatId(window.chatId, `${location}.chatId`),
			transcriptViewId: text(window.transcriptViewId, `${location}.transcriptViewId`),
			messages: list(window.messages, `${location}.messages`, (value, itemPath) => {
				const entry = record(value, itemPath);
				if (!parseChatMessage(entry.message)) throw new WorkflowDecodeError(`${itemPath}.message`);
				const message = entry.message as NonNullable<ReturnType<typeof parseChatMessage>>;
				return { ordinal: integer(entry.ordinal, `${itemPath}.ordinal`), message };
			}),
			truncated: flag(window.truncated, `${location}.truncated`),
		} };
	}
	const page = record(source.page, `${path}.page`);
	const nextOffset = optional(page.nextOffset, `${path}.page.nextOffset`, integer);
	return {
		kind,
		items: list(source.items, `${path}.items`, (value, itemPath) => {
			const item = record(value, itemPath);
			const phase = optional(item.processingPhase, `${itemPath}.processingPhase`,
				oneOf(['running', 'stopping', 'reconnecting'] as const));
			return {
				chatId: liveChatId(item.chatId, `${itemPath}.chatId`),
				executorId: text(item.executorId, `${itemPath}.executorId`),
				title: text(item.title, `${itemPath}.title`),
				agentId: text(item.agentId, `${itemPath}.agentId`),
				...(phase === undefined ? {} : { processingPhase: phase }),
			};
		}),
		page: {
			offset: integer(page.offset, `${path}.page.offset`),
			limit: integer(page.limit, `${path}.page.limit`),
			total: integer(page.total, `${path}.page.total`),
			hasMore: flag(page.hasMore, `${path}.page.hasMore`),
			...(nextOffset === undefined ? {} : { nextOffset }),
		},
	};
}

function scheduleOutcome(value: unknown, path: string): Extract<WorkflowWorkspaceResult, { kind: 'schedulePrompt' }>['outcome'] {
	const outcome = record(value, path);
	const status = oneOf(['scheduled', 'uncertain'] as const)(outcome.status, `${path}.status`);
	if (status === 'uncertain') {
		if (Object.keys(outcome).some((key) => key !== 'status' && key !== 'scheduleId')) throw new WorkflowDecodeError(path);
		return { status, scheduleId: scheduleId(outcome.scheduleId, `${path}.scheduleId`) };
	}
	if (Object.keys(outcome).some((key) => key !== 'status' && key !== 'receipt')) throw new WorkflowDecodeError(path);
	const receiptPath = `${path}.receipt`;
	const receipt = record(outcome.receipt, receiptPath);
	if (!isMinuteAlignedIso(receipt.next_run_at) || !/^\d{4}-/.test(receipt.next_run_at)) throw new WorkflowDecodeError(`${receiptPath}.next_run_at`);
	if (receipt.busy !== 'skip') throw new WorkflowDecodeError(`${receiptPath}.busy`);
	if (Object.keys(receipt).some((key) => !['schedule_id', 'next_run_at', 'busy'].includes(key))) throw new WorkflowDecodeError(receiptPath);
	return { status, receipt: {
		schedule_id: scheduleId(receipt.schedule_id, `${receiptPath}.schedule_id`), next_run_at: receipt.next_run_at, busy: receipt.busy,
	} };
}

function scheduleId(value: unknown, path: string): string {
	const id = text(value, path);
	if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id)) throw new WorkflowDecodeError(path);
	return id;
}

function ticketProjection<T>(parser: (value: unknown) => T, value: unknown, path: string): T {
	try {
		return parser(value);
	} catch {
		throw new WorkflowDecodeError(path);
	}
}

function definition(value: unknown, path: string): WorkflowDefinition {
	const source = record(value, path);
	return {
		definitionId: text(source.definitionId, `${path}.definitionId`),
		name: text(source.name, `${path}.name`),
		revision: integer(source.revision, `${path}.revision`),
		bundleDigest: text(source.bundleDigest, `${path}.bundleDigest`),
	};
}

const runOriginKind = oneOf<WorkflowRunOriginKind>(['manual', 'schedule', 'pullRequest']);

function runOrigin(value: unknown, path: string): WorkflowRunOrigin {
	const source = record(value, path);
	const kind = runOriginKind(source.kind, `${path}.kind`);
	switch (kind) {
		case 'manual':
			return { kind };
		case 'schedule':
			return {
				kind,
				scheduleId: text(source.scheduleId, `${path}.scheduleId`),
				slotUtc: text(source.slotUtc, `${path}.slotUtc`),
			};
		case 'pullRequest':
			return {
				kind,
				triggerId: text(source.triggerId, `${path}.triggerId`),
				claimId: text(source.claimId, `${path}.claimId`),
				repoId: text(source.repoId, `${path}.repoId`),
				prNumber: integer(source.prNumber, `${path}.prNumber`),
				observedHead: text(source.observedHead, `${path}.observedHead`),
			};
	}
}

function run(value: unknown, path: string): WorkflowRun {
	const source = record(value, path);
	const published = optional(source.published, `${path}.published`, (value, location) => {
		const identity = record(value, location);
		return { definitionId: text(identity.definitionId, `${location}.definitionId`), revision: integer(identity.revision, `${location}.revision`) };
	});
	return {
		runId: text(source.runId, `${path}.runId`),
		name: text(source.name, `${path}.name`),
		status: runStatus(source.status, `${path}.status`),
		origin: runOrigin(source.origin, `${path}.origin`),
		...(published ? { published } : {}),
		archived: flag(source.archived, `${path}.archived`),
		bundleDigest: text(source.bundleDigest, `${path}.bundleDigest`),
		journalVersion: integer(source.journalVersion, `${path}.journalVersion`),
		isDraftTest: flag(source.isDraftTest, `${path}.isDraftTest`),
		createdAt: text(source.createdAt, `${path}.createdAt`),
		updatedAt: text(source.updatedAt, `${path}.updatedAt`),
	};
}

function previewAction(value: unknown, path: string): WorkflowPreviewAction {
	const source = record(value, path);
	const script = optional(source.script, `${path}.script`, text);
	const nativePointFork = optional(source.nativePointFork, `${path}.nativePointFork`, flag);
	return {
		...settings(source, path),
		actionId: text(source.actionId, `${path}.actionId`),
		kind: actionKind(source.kind, `${path}.kind`),
		inherited: list(source.inherited ?? [], `${path}.inherited`, text),
		...(script !== undefined ? { script } : {}),
		maxActivations: integer(source.maxActivations, `${path}.maxActivations`),
		...(nativePointFork === undefined ? {} : { nativePointFork }),
	};
}

export function decodeValidateResponse(value: unknown): WorkflowValidateResponse {
	const source = record(value, 'validate');
	const decoded = optional(source.program, 'validate.program', program);
	return {
		draftRevision: integer(source.draftRevision, 'validate.draftRevision'),
		bundleDigest: text(source.bundleDigest, 'validate.bundleDigest'),
		...(decoded ? { program: decoded } : {}),
		diagnostics: list(source.diagnostics ?? [], 'validate.diagnostics', diagnostic),
	};
}

export function decodeSimulateResponse(value: unknown): WorkflowSimulateResponse {
	const source = record(value, 'simulate');
	if (source.kind !== 'simulation') throw new WorkflowDecodeError('simulate.kind');
	const result = source.result === undefined ? undefined : jsonValue(source.result, 'simulate.result');
	return {
		kind: 'simulation',
		draftRevision: integer(source.draftRevision, 'simulate.draftRevision'),
		bundleDigest: text(source.bundleDigest, 'simulate.bundleDigest'),
		scenarioDigest: text(source.scenarioDigest, 'simulate.scenarioDigest'),
		status: simulationStatus(source.status, 'simulate.status'),
		pending: list(source.pending ?? [], 'simulate.pending', pendingFixture),
		trace: list(source.trace ?? [], 'simulate.trace', (value, path) => traceOperation(value, path, simulationChatId)),
		diagnostics: list(source.diagnostics ?? [], 'simulate.diagnostics', diagnostic),
		unusedFixtures: list(source.unusedFixtures ?? [], 'simulate.unusedFixtures', (raw, path) => {
			const entry = record(raw, path);
			return { index: integer(entry.index, `${path}.index`), reason: text(entry.reason, `${path}.reason`) };
		}),
		truncated: flag(source.truncated ?? false, 'simulate.truncated'),
		...(result !== undefined ? { result } : {}),
	};
}

export function decodeDefinitionsResponse(value: unknown): WorkflowDefinitionsResponse {
	const source = record(value, 'definitions');
	const nextCursor = optional(source.nextCursor, 'definitions.nextCursor', text);
	return {
		definitions: list(source.definitions, 'definitions.definitions', definition),
		...(nextCursor ? { nextCursor } : {}),
	};
}

export function decodeDefinitionResponse(value: unknown): WorkflowDefinitionResponse {
	const source = record(value, 'definitionDetail');
	const nextCursor = optional(source.nextCursor, 'definitionDetail.nextCursor', text);
	return {
		definition: definition(source.definition, 'definitionDetail.definition'),
		revisions: list(source.revisions ?? [], 'definitionDetail.revisions', definition),
		...(nextCursor ? { nextCursor } : {}),
	};
}

export function decodeDefinition(value: unknown): WorkflowDefinition {
	return definition(value, 'definition');
}

export function decodeBundleResponse(value: unknown): WorkflowBundleResponse {
	const source = record(value, 'bundle');
	return {
		bundleDigest: text(source.bundleDigest, 'bundle.bundleDigest'),
		bundle: bundle(source.bundle, 'bundle.bundle'),
	};
}

function pullRequestTriggerConfig(value: unknown, path: string): PullRequestTriggerConfig {
	const source = record(value, path);
	const target = record(source.target, `${path}.target`);
	const budget = record(source.budget, `${path}.budget`);
	const filters = record(source.filters, `${path}.filters`);
	const fields = record(source.eventInputs, `${path}.eventInputs`);
	const eventType = oneOf(['repository', 'number', 'observedHead'] as const);
	const postToGithub = optional(source.postToGithub, `${path}.postToGithub`, flag);
	return {
		connectionId: text(source.connectionId, `${path}.connectionId`),
		definitionId: text(source.definitionId, `${path}.definitionId`),
		revision: integer(source.revision, `${path}.revision`),
		target: {
			executorId: text(target.executorId, `${path}.target.executorId`),
			projectPath: text(target.projectPath, `${path}.target.projectPath`),
			agentId: text(target.agentId, `${path}.target.agentId`),
		},
		budget: { maxLaunches: integer(budget.maxLaunches, `${path}.budget.maxLaunches`) },
		fixedInputs: jsonObject(source.fixedInputs, `${path}.fixedInputs`),
		eventInputs: Object.fromEntries(Object.entries(fields).map(([key, raw]) => [key, eventType(raw, `${path}.eventInputs.${key}`)])),
		filters: {
			skipDrafts: flag(filters.skipDrafts, `${path}.filters.skipDrafts`),
			trustedAuthorsOnly: flag(filters.trustedAuthorsOnly, `${path}.filters.trustedAuthorsOnly`),
			onlyWhenReviewRequested: flag(filters.onlyWhenReviewRequested, `${path}.filters.onlyWhenReviewRequested`),
		},
		debounceMinutes: integer(source.debounceMinutes, `${path}.debounceMinutes`),
		dailyLimit: integer(source.dailyLimit, `${path}.dailyLimit`),
		maxFirings: integer(source.maxFirings, `${path}.maxFirings`),
		...(postToGithub === undefined ? {} : { postToGithub }),
	};
}

function githubActor(value: unknown, path: string): GhActorIdentity {
	const actor = record(value, path);
	return { id: text(actor.id, `${path}.id`), login: text(actor.login, `${path}.login`) };
}

export function decodePullRequestTriggerPreview(value: unknown): PullRequestTriggerPreviewResponse {
	const path = 'pullRequestTriggerPreview';
	const source = record(value, path);
	const exclusion = oneOf(['draft', 'fork', 'untrustedAuthor', 'reviewNotRequested', 'invalidEvent'] as const);
	return {
		configDigest: text(source.configDigest, `${path}.configDigest`),
		preview: decodePreviewResponse(source.preview),
		postingActor: source.postingActor === null ? null : githubActor(source.postingActor, `${path}.postingActor`),
		pulls: list(source.pulls, `${path}.pulls`, (raw, itemPath) => {
			const item = record(raw, itemPath);
			return {
				number: integer(item.number, `${itemPath}.number`),
				observedHead: text(item.observedHead, `${itemPath}.observedHead`),
				exclusion: item.exclusion === null ? null : exclusion(item.exclusion, `${itemPath}.exclusion`),
			};
		}),
	};
}

export function decodePullRequestWorkflowPost(value: unknown): PullRequestWorkflowPostResponse {
	const source = record(value, 'pullRequestWorkflowPost');
	if (source.post === null) return { post: null };
	const path = 'pullRequestWorkflowPost.post';
	const post = record(source.post, path);
	const status = oneOf(['none', 'posted', 'too-long', 'stale', 'failed', 'unknown', 'abandoned'] as const)(post.status, `${path}.status`);
	const abandonedAt = optional(post.abandonedAt, `${path}.abandonedAt`, text);
	if (status === 'abandoned' && (abandonedAt === undefined || !Number.isFinite(Date.parse(abandonedAt)))) {
		throw new WorkflowDecodeError(`${path}.abandonedAt`);
	}
	return { post: {
		actor: post.actor === null ? null : githubActor(post.actor, `${path}.actor`),
		status,
		commentUrl: post.commentUrl === null ? null : text(post.commentUrl, `${path}.commentUrl`),
		postedAt: post.postedAt === null ? null : text(post.postedAt, `${path}.postedAt`),
		message: post.message === null ? null : text(post.message, `${path}.message`),
		...(abandonedAt === undefined ? {} : { abandonedAt }),
	} };
}

export function decodePullRequestTriggerResponse(value: unknown): PullRequestTriggerResponse {
	const source = record(value, 'pullRequestTrigger');
	if (source.trigger === null) return { trigger: null };
	const path = 'pullRequestTrigger.trigger';
	const trigger = record(source.trigger, path);
	return { trigger: {
		id: text(trigger.id, `${path}.id`),
		config: pullRequestTriggerConfig(trigger.config, `${path}.config`),
		generation: integer(trigger.generation, `${path}.generation`),
		enabled: flag(trigger.enabled, `${path}.enabled`),
		baselineEstablished: flag(trigger.baselineEstablished, `${path}.baselineEstablished`),
		pendingClaim: flag(trigger.pendingClaim, `${path}.pendingClaim`),
		remainingFirings: integer(trigger.remainingFirings, `${path}.remainingFirings`),
	} };
}

export function decodePreviewResponse(value: unknown): WorkflowPreviewResponse {
	const source = record(value, 'preview');
	return {
		previewDigest: text(source.previewDigest, 'preview.previewDigest'),
		bundleDigest: text(source.bundleDigest, 'preview.bundleDigest'),
		inputsDigest: text(source.inputsDigest, 'preview.inputsDigest'),
		semanticsVersion: text(source.semanticsVersion, 'preview.semanticsVersion'),
		actions: list(source.actions, 'preview.actions', previewAction),
		forkPairs: list(source.forkPairs ?? [], 'preview.forkPairs', (raw, path) => {
			const entry = record(raw, path);
			const reason = optional(entry.reason, `${path}.reason`, text);
			return {
				sourceActionId: text(entry.sourceActionId, `${path}.sourceActionId`),
				targetActionId: text(entry.targetActionId, `${path}.targetActionId`),
				status: oneOf(['supported', 'unverified', 'refused'] as const)(entry.status, `${path}.status`),
				...(reason ? { reason } : {}),
			};
		}),
		requiresBypassConfirmation: flag(
			source.requiresBypassConfirmation,
			'preview.requiresBypassConfirmation',
		),
		budget: {
			maxLaunches: integer(record(source.budget, 'preview.budget').maxLaunches, 'preview.budget.maxLaunches'),
		},
		diagnostics: list(source.diagnostics ?? [], 'preview.diagnostics', diagnostic),
	};
}

export function decodeRunResponse(value: unknown): WorkflowRunResponse {
	return { run: run(record(value, 'runResponse').run, 'runResponse.run') };
}

export function decodeRunsResponse(value: unknown): WorkflowRunsResponse {
	const source = record(value, 'runs');
	const nextCursor = optional(source.nextCursor, 'runs.nextCursor', text);
	return { runs: list(source.runs, 'runs.runs', run), ...(nextCursor ? { nextCursor } : {}) };
}

function runOutstanding(value: unknown, path: string): WorkflowRunOutstanding {
	const source = record(value, path);
	return {
		claimedAttempts: integer(source.claimedAttempts, `${path}.claimedAttempts`),
		unknownAttempts: integer(source.unknownAttempts, `${path}.unknownAttempts`),
		canArchive: flag(source.canArchive, `${path}.canArchive`),
		canAbandon: flag(source.canAbandon, `${path}.canAbandon`),
	};
}

function onlyTrue(value: unknown, path: string): true {
	if (value !== true) throw new WorkflowDecodeError(path);
	return true;
}

function runAdditions(value: unknown, path: string): WorkflowRunAdditions {
	const source = record(value, path);
	const signals = record(source.openSignals, `${path}.openSignals`);
	return {
		actionIds: list(source.actionIds, `${path}.actionIds`, text),
		openSignals: Object.fromEntries(
			Object.keys(signals).map((operationId) => [
				operationId,
				list(signals[operationId], `${path}.openSignals.${operationId}`, text),
			]),
		),
	};
}

export function decodeRunDetail(value: unknown): WorkflowRunDetail {
	const source = record(value, 'runDetail');
	const nextCursor = optional(source.nextCursor, 'runDetail.nextCursor', text);
	const result = source.result === undefined ? undefined : jsonValue(source.result, 'runDetail.result');
	const runDiagnostic = optional(source.diagnostic, 'runDetail.diagnostic', diagnostic);
	const additions = optional(source.additions, 'runDetail.additions', runAdditions);
	const pendingTruncated = optional(source.pendingTruncated, 'runDetail.pendingTruncated', onlyTrue);
	return {
		run: run(source.run, 'runDetail.run'),
		...(runDiagnostic ? { diagnostic: runDiagnostic } : {}),
		inputs: jsonObject(source.inputs ?? {}, 'runDetail.inputs'),
		budget: (() => {
			const budget = record(source.budget, 'runDetail.budget');
			return {
				launchesUsed: integer(budget.launchesUsed, 'runDetail.budget.launchesUsed'),
				maxLaunches: integer(budget.maxLaunches, 'runDetail.budget.maxLaunches'),
			};
		})(),
		outstanding: runOutstanding(source.outstanding, 'runDetail.outstanding'),
		trace: list(source.trace ?? [], 'runDetail.trace', (value, path) => traceOperation(value, path, liveChatId)),
		pending: list(source.pending ?? [], 'runDetail.pending', pendingFixture),
		...(pendingTruncated ? { pendingTruncated } : {}),
		...(additions ? { additions } : {}),
		...(nextCursor ? { nextCursor } : {}),
		...(result !== undefined ? { result } : {}),
	};
}

function capturedFile(value: unknown, path: string): WorkflowCapturedFile {
	const source = record(value, path);
	return {
		path: text(source.path, `${path}.path`),
		revision: text(source.revision, `${path}.revision`),
		origin: oneOf(['file', 'buffer'] as const)(source.origin, `${path}.origin`),
	};
}

export function decodeCaptureResponse(value: unknown): WorkflowCaptureResponse {
	const source = record(value, 'capture');
	return {
		executorId: text(source.executorId, 'capture.executorId'),
		rootPath: text(source.rootPath, 'capture.rootPath'),
		bundleDigest: text(source.bundleDigest, 'capture.bundleDigest'),
		bundle: bundle(source.bundle, 'capture.bundle'),
		files: list(source.files, 'capture.files', capturedFile),
	};
}
